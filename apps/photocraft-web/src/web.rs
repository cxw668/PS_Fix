//! The browser shell: web `Services`, drag-and-drop, and the eframe web runner.

use photocraft_engine::actions_cmds::ActionsExt;
use std::cell::Cell as StdCell;
use std::collections::{HashMap, HashSet};
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, TryRecvError};
use std::sync::{Arc, Mutex, PoisonError};

use photocraft_doc::Document;
use photocraft_ui_egui::i18n;
use photocraft_ui_egui::served_fonts;
use photocraft_ui_egui::theme::AppTheme;
use photocraft_ui_egui::{FileDialogAnswer, FileDialogRequest, PhotocraftApp, Services};
use wasm_bindgen::JsCast as _;

use crate::preset_bridge::{ActionRecovery, SaveWarning};

type Inbox = Arc<Mutex<Vec<(String, Vec<u8>)>>>;
type PlaceInbox = photocraft_ui_egui::PlaceInbox;

/// Everything File › Open reads: Image Editor, Photoshop, OpenRaster, Krita and Affinity documents, flat images, and
/// Photoshop brushes (.abr), gradients (.grd), layer styles (.asl) and swatches (.aco, .act, .ase), which go to the preset libraries.
const OPEN_EXTS: &[&str] = &[
    "pcraft", "pdn", "ora", "xcf", "xcfgz", "gz", "kra", "krz", "psd", "psb", "psdt", "png", "jpg", "jpeg", "tif", "tiff", "tx", "webp", "gif", "bmp", "tga",
    "ico", "qoi", "exr", "hdr", "pbm", "pgm", "ppm", "pam", "pfm", "dds", "fits", "fit", "fts", "dpx", "cin", "dcm", "dicom", "dc3", "iff", "lbm", "ilbm",
    "heic", "heif", "hif", "dng", "cr2", "cr3", "nef", "nrw", "arw", "pef", "orf", "rw2", "raf", "abr", "grd", "asl", "svg", "svgz", "aco", "act", "ase", "af",
    "afdesign", "afphoto", "afpub",
];
const SVG_EXTS: &[&str] = &["svg", "svgz"];
/// Set once the module has trapped: the page is dead, so nothing is left to protect.
static STOPPED: AtomicBool = AtomicBool::new(false);
const CANVAS_ID: &str = "image_editor_canvas";

/// Fonts the host serves next to the page (`photocraft_ui_egui::served_fonts`): craft-fonts' manifest
/// format, each file relative to the site root. No manifest (a 404) means no served fonts.
const FONTS_MANIFEST: &str = "fonts/manifest.txt";

/// The served fonts: the manifest once read, and what the network has delivered.
#[derive(Default)]
struct ServedFonts {
    /// Font files by family, each with its Subresource Integrity value when the manifest has one.
    files: HashMap<String, Vec<(String, Option<String>)>>,
    /// Families fetched or being fetched: each one once per page load.
    fetched: HashSet<String>,
    /// Downloaded files waiting for the next frame: (family, bytes).
    arrived: Vec<(String, Vec<u8>)>,
}

type Served = Arc<Mutex<ServedFonts>>;

/// The image named by the page URL's `imageCode` field, downloading for its startup import.
struct StartupImport {
    /// The document name derived from the image code.
    name: String,
    /// The platform download's answer.
    rx: Receiver<Result<Vec<u8>, String>>,
}

pub fn start() {
    eframe::WebLogger::init(log::LevelFilter::Info).ok();
    wasm_bindgen_futures::spawn_local(async {
        let Some(document) = web_sys::window().and_then(|w| w.document()) else {
            log::error!("no document");
            return;
        };
        let Some(canvas) = document.get_element_by_id(CANVAS_ID).and_then(|e| e.dyn_into::<web_sys::HtmlCanvasElement>().ok()) else {
            log::error!("missing <canvas id=\"{CANVAS_ID}\">");
            return;
        };
        let q = query();
        let force_cpu = q.contains("cpu");
        // `?free-mb=N`: the memory gates and the low-memory warning see only N MiB (diagnostics).
        if let Some(mb) = crate::diagnostics::free_mb(&q) {
            photocraft_raster::headroom::simulate_available(Some(crate::diagnostics::free_bytes(mb)));
        }
        let mut options = eframe::WebOptions::default();
        photocraft_ui_egui::gpu_canvas::use_adapter_limits(&mut options.wgpu_options.wgpu_setup);
        if q.contains("webgl")
            && let eframe::egui_wgpu::WgpuSetup::CreateNew(create) = &mut options.wgpu_options.wgpu_setup
        {
            create.instance_descriptor.backends = eframe::wgpu::Backends::GL;
        }
        // Hydrate before constructing an interactive session: a late load must never undo a
        // user deletion/reorder. Storage denial or timeout still opens a usable session.
        let (database, presets, mut preset_warnings) = match crate::indexed_presets::load().await {
            Ok((db, bridge, warnings)) => (Some(db), bridge, warnings),
            Err(e) => {
                let bridge = crate::preset_bridge::Bridge::default();
                bridge.unavailable(e);
                (None, bridge, Vec::new())
            }
        };
        let pen_target = canvas.clone();
        // The shell places the gallery's DOM thumbnails against the canvas, in its own element.
        let shell_canvas = canvas.clone();
        let shell_document = document.clone();
        let runner = eframe::WebRunner::new();
        // After the runner's own panic handler, so the message is kept and the runner's handler
        // still runs (a panic aborts the module).
        keep_panic_message();
        // Before the app is built: a trap while building it shows the stopped message too.
        listen_for_trap();
        let result = runner
            .start(
                canvas,
                options,
                Box::new(move |cc| {
                    // The stored appearance (Soft Light for a new browser); the first frame then
                    // follows the preferences `with_context` loads. Saving a theme here would
                    // overwrite the user's choice on every page load.
                    PhotocraftApp::setup_context(&cc.egui_ctx, AppTheme::for_saved_prefs(stored_preferences().as_deref()));
                    let inbox: Inbox = Arc::default();
                    let place_inbox: PlaceInbox = Arc::default();
                    let served: Served = Arc::default();
                    load_font_manifest(served.clone(), cc.egui_ctx.clone());
                    let (session, warnings) = crate::preset_bridge::session(presets.clone());
                    let actions_revision = session.actions().list.revision();
                    preset_warnings.extend(warnings);
                    let drag = listen_drag(&pen_target);
                    let mut services = services(inbox.clone(), place_inbox.clone(), drag_pos_service(pen_target.clone(), drag));
                    let mut initial = Some(load_initial_preferences(&presets, database.is_some() && !session.actions().list.actions().is_empty()));
                    services.load_prefs = Some(Box::new(move || initial.take().unwrap_or_else(stored_preferences)));
                    let mut app = PhotocraftApp::with_context(cc.egui_ctx.clone(), session, services);
                    if !preset_warnings.is_empty() {
                        photocraft_ui_egui::notices::post(
                            &mut app,
                            i18n::t("Some brush presets could not be loaded"),
                            preset_warnings,
                            photocraft_ui_egui::notices::Tone::Bad,
                            None,
                        );
                    }
                    listen_pen(&pen_target, app.stylus.feed.clone());
                    // The appearance is the loaded preferences' (Soft Light by default); forcing
                    // `set_theme` here saved Pro (Dark) over the user's choice on every page load.
                    if let Some(rs) = cc.wgpu_render_state.clone()
                        && !force_cpu
                    {
                        log::info!("image-editor-web: wgpu backend {:?}", rs.adapter.get_info().backend);
                        app.set_wgpu(rs);
                    }
                    let startup_import = start_startup_import(&mut app);
                    let unsaved = Arc::new(AtomicBool::new(false));
                    guard_unload(unsaved.clone());
                    let overlays = match Overlays::new(&shell_document) {
                        Ok(layer) => Some(layer),
                        Err(error) => {
                            // Without the layer the gallery still lists its rows, without pictures.
                            log::warn!("image overlay layer: {error}");
                            None
                        }
                    };
                    Ok(Box::new(WebShell {
                        app,
                        inbox,
                        place_inbox,
                        startup_import,
                        unsaved,
                        served,
                        database,
                        presets,
                        ui_language: "",
                        actions_revision,
                        prefs_revision: None,
                        canvas: shell_canvas,
                        overlays,
                    }))
                }),
            )
            .await;
        if let Some(el) = document.get_element_by_id("image_editor_loading") {
            match result {
                Ok(()) => el.remove(),
                Err(e) => el.set_inner_html(&format!("<p>Image Editor failed to start: {e:?}</p><p>A browser with WebGPU or WebGL2 is required.</p>")),
            }
        }
    });
}

/// Pen pressure, tilt, twist and the eraser button from Pointer Events (eframe forwards none of them for pens) into
/// the app's stylus feed. The sample is kept through `pointerup` so the stroke's last points keep
/// their pressure; hovering, a mouse, or leaving the canvas clears it.
fn listen_pen(target: &web_sys::HtmlCanvasElement, feed: photocraft_ui_egui::stylus::StylusFeed) {
    use photocraft_ui_egui::stylus::PenSample;
    use wasm_bindgen::closure::Closure;
    for kind in ["pointerdown", "pointermove", "pointerup", "pointercancel", "pointerleave"] {
        let feed = feed.clone();
        let cb = Closure::<dyn FnMut(web_sys::PointerEvent)>::new(move |e: web_sys::PointerEvent| {
            let ty = e.type_();
            if ty == "pointerup" && e.pointer_type() == "pen" {
                return;
            }
            let pen = e.pointer_type() == "pen" && e.buttons() != 0 && ty != "pointercancel" && ty != "pointerleave";
            // W3C Pointer Events: `buttons` bit 5 (32) is the pen's eraser.
            let eraser = e.buttons() & 32 != 0;
            feed.set(pen.then(|| PenSample {
                pressure: e.pressure(),
                tilt_x: e.tilt_x() as f32,
                tilt_y: e.tilt_y() as f32,
                rotation: e.twist() as f32,
                eraser,
            }));
        });
        if target.add_event_listener_with_callback(kind, cb.as_ref().unchecked_ref()).is_ok() {
            cb.forget();
        }
    }
}

/// The pointer in a drag over the page, in CSS pixels relative to the viewport (`clientX`,
/// `clientY`): the last `dragover` or `drop` event's.
type DragPos = Rc<StdCell<Option<(f32, f32)>>>;

/// Follows files dragged over the canvas. eframe's drop events carry no pointer position and the
/// page gets no pointer events during a drag, so this is where a drop lands: on the document's
/// canvas it places the files, elsewhere it opens them (#5749).
fn listen_drag(target: &web_sys::HtmlCanvasElement) -> DragPos {
    use wasm_bindgen::closure::Closure;
    let pos = DragPos::default();
    for kind in ["dragover", "drop"] {
        let pos = pos.clone();
        // A DragEvent is a MouseEvent: only its client position is read.
        let cb = Closure::<dyn FnMut(web_sys::MouseEvent)>::new(move |e: web_sys::MouseEvent| pos.set(Some((e.client_x() as f32, e.client_y() as f32))));
        if target.add_event_listener_with_callback(kind, cb.as_ref().unchecked_ref()).is_ok() {
            cb.forget();
        }
    }
    pos
}

/// `Services::cursor_pos` for the web: the last drag position in egui points, mapped as eframe
/// maps pointer events (relative to the canvas, divided by the zoom factor).
fn drag_pos_service(canvas: web_sys::HtmlCanvasElement, pos: DragPos) -> photocraft_ui_egui::CursorPosFn {
    Box::new(move |ctx: &egui::Context| {
        let (x, y) = pos.get()?;
        let rect = canvas.get_bounding_client_rect();
        let zoom = ctx.zoom_factor();
        (zoom.is_finite() && zoom > 0.0).then(|| egui::pos2((x - rect.left() as f32) / zoom, (y - rect.top() as f32) / zoom))
    })
}

/// Closing or reloading the tab while a document has unsaved changes asks first, as closing the
/// desktop window does: the browser shows its own "Leave site?" prompt (#1380). `unsaved` is
/// refreshed every frame by [`WebShell`]. Once the module has stopped ([`STOPPED`]) the prompt is
/// skipped: the document can't be saved any more, and Reload is the only way on.
fn guard_unload(unsaved: Arc<AtomicBool>) {
    use wasm_bindgen::closure::Closure;
    let Some(window) = web_sys::window() else { return };
    let cb = Closure::<dyn FnMut(web_sys::BeforeUnloadEvent)>::new(move |e: web_sys::BeforeUnloadEvent| {
        if STOPPED.load(Ordering::Relaxed) {
            return;
        }
        if unsaved.load(Ordering::Relaxed) {
            e.prevent_default();
            // Older browsers show the prompt only when a return value is set.
            e.set_return_value("");
        }
    });
    if window.add_event_listener_with_callback("beforeunload", cb.as_ref().unchecked_ref()).is_ok() {
        cb.forget();
    }
}

/// Keeps the message of a panic, then calls the handler that was installed before (the web
/// runner's, which logs it). A panic aborts the module, so the trap that follows has no message of
/// its own; this is what lets the stopped page tell an internal error from running out of memory.
fn keep_panic_message() {
    let previous = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        crate::diagnostics::record_panic(&info.to_string());
        previous(info);
    }));
}

/// Shows the page's static `#image_editor_stopped` message when the module traps. The page learns of
/// a trap as an uncaught `WebAssembly.RuntimeError` (the `error` event) or, inside a spawned
/// future, an unhandled rejection. The module may be mid-call and its runner still borrowed, so
/// the handler touches no app state: it sets [`STOPPED`] and the element, nothing more.
fn listen_for_trap() {
    use wasm_bindgen::closure::Closure;
    let Some(window) = web_sys::window() else { return };
    let on_error = Closure::<dyn FnMut(web_sys::ErrorEvent)>::new(move |e: web_sys::ErrorEvent| {
        let error = e.error();
        let (name, message) = error_parts(&error, &e.message());
        if crate::diagnostics::is_trap(&name, &message) {
            show_stopped(&message);
        }
    });
    if window.add_event_listener_with_callback("error", on_error.as_ref().unchecked_ref()).is_ok() {
        on_error.forget();
    }
    let on_rejection = Closure::<dyn FnMut(web_sys::PromiseRejectionEvent)>::new(move |e: web_sys::PromiseRejectionEvent| {
        let (name, message) = error_parts(&e.reason(), "");
        if crate::diagnostics::is_trap(&name, &message) {
            show_stopped(&message);
        }
    });
    if window.add_event_listener_with_callback("unhandledrejection", on_rejection.as_ref().unchecked_ref()).is_ok() {
        on_rejection.forget();
    }
}

/// The name and message of a thrown value; `fallback` is the event's own message when the value
/// is not an `Error`.
fn error_parts(value: &wasm_bindgen::JsValue, fallback: &str) -> (String, String) {
    match value.dyn_ref::<js_sys::Error>() {
        Some(error) => (String::from(error.name()), String::from(error.message())),
        None => (String::new(), value.as_string().unwrap_or_else(|| fallback.to_owned())),
    }
}

/// Reveals `#image_editor_stopped` with the cause. Does as little as possible.
fn show_stopped(trap_message: &str) {
    STOPPED.store(true, Ordering::Relaxed);
    let detail = crate::diagnostics::detail(crate::diagnostics::take_panic().as_deref(), trap_message);
    let Some(document) = web_sys::window().and_then(|w| w.document()) else { return };
    if let Some(el) = document.get_element_by_id("image_editor_stopped_detail") {
        el.set_text_content(Some(&detail));
    }
    if let Some(el) = document.get_element_by_id("image_editor_stopped") {
        let _ = el.remove_attribute("hidden");
    }
    // A DOM thumbnail would otherwise sit above the message: the module is gone and nothing will
    // move it again.
    if let Some(layer) = document.get_element_by_id("image_editor_overlays").and_then(|e| e.dyn_into::<web_sys::HtmlElement>().ok()) {
        let _ = layer.style().set_property("display", "none");
    }
}

fn query() -> String {
    web_sys::window().and_then(|w| w.location().search().ok()).unwrap_or_default()
}

/// The page URL's query fields. The host platform opens the page with `env` and, when it uses
/// the URL form, `access_token`; the token falls back to the platform's storage in
/// [`access_token`].
fn query_params() -> Option<web_sys::UrlSearchParams> {
    web_sys::UrlSearchParams::new_with_str(&query()).ok()
}

/// The bearer token: the page URL's `access_token` field when present, else the host platform's
/// `localStorage` (`accessToken` / `access_token`, or its auth/user state).
fn access_token() -> Option<String> {
    if let Some(token) = query_params().and_then(|params| params.get("access_token")).and_then(|raw| crate::normalize_access_token(&raw)) {
        return Some(token);
    }
    let storage = local_storage()?;
    let count = storage.length().ok()?;
    let mut entries = Vec::new();
    for index in 0..count {
        let Ok(Some(key)) = storage.key(index) else { continue };
        let Ok(Some(raw)) = storage.get_item(&key) else { continue };
        entries.push((key, raw));
    }
    crate::access_token_from_storage(&entries)
}

/// The page URL's `imageCode` query field, if any: the web shell downloads that image with the
/// platform's `downloadImg` interface and opens it on the canvas at startup.
fn startup_image_code() -> Option<String> {
    let code = query_params()?.get("imageCode")?;
    let code = code.trim();
    (!code.is_empty()).then(|| code.to_owned())
}

/// Starts the startup import named by the page URL's `imageCode` field, if any. The download is
/// fetched through the platform API service so it carries the page's token and environment; its
/// answer is polled by [`WebShell::poll_startup_import`].
fn start_startup_import(app: &mut PhotocraftApp) -> Option<StartupImport> {
    let image_code = startup_image_code()?;
    let ctx = app.ctx().clone();
    let Some(api) = app.services.platform_api.as_mut() else {
        log::warn!("page URL has an imageCode, but no platform API is installed");
        return None;
    };
    let (reply, rx) = photocraft_ui_egui::PlatformApiReply::new(ctx);
    // The URL search params decode the code; encode it again for the download query.
    let encoded = String::from(js_sys::encode_uri_component(&image_code));
    let url = photocraft_ui_egui::davinci_import::download_url(&encoded);
    api(photocraft_ui_egui::PlatformRequest { url, body: None }, reply);
    Some(StartupImport { name: crate::startup_image_name(&image_code), rx })
}

/// One platform API call: `POST` `url` with the JSON `body`, or `GET` it with no body. `url` is
/// a path on the site's own origin: the listing's bare `/api/generated` path, or an import's
/// `/api/aidraw/downloadImg?imageCode=…`. On the site's own origin the page's `access_token`
/// (from its URL or localStorage) travels as `Authorization: Bearer …` and the `env` field as
/// `X-Platform-Env`, which the proxy forwards to the backend the header selects.
///
/// An absolute URL on the platform (a generated image on its APIM host) can still be passed: its
/// answers a fetch cannot read (it sends no CORS headers), so the web shell requests its
/// `/api/…` part (the `/medagen/<tenant>/` prefix dropped) on this site's own origin instead
/// ([`crate::media_path`]), which the reverse proxy forwards.
fn platform_call(mut request: photocraft_ui_egui::PlatformRequest, reply: photocraft_ui_egui::PlatformApiReply) {
    use wasm_bindgen_futures::JsFuture;
    if let Some(path) = crate::media_path(&request.url) {
        request.url = path;
    }
    let token = access_token();
    if token.is_none() && request.url.starts_with('/') {
        log::warn!("platform request has no access token in the page URL or localStorage; relying on cookies only");
    }
    wasm_bindgen_futures::spawn_local(async move {
        let js = |e: wasm_bindgen::JsValue| format!("{e:?}");
        let answer = async {
            let window = web_sys::window().ok_or("no window")?;
            let own_origin = request.url.starts_with('/');
            let init = web_sys::RequestInit::new();
            init.set_mode(if own_origin { web_sys::RequestMode::SameOrigin } else { web_sys::RequestMode::Cors });
            let headers = web_sys::Headers::new().map_err(js)?;
            match &request.body {
                Some(body) => {
                    init.set_method("POST");
                    init.set_body(&wasm_bindgen::JsValue::from_str(body));
                    headers.set("Content-Type", "application/json").map_err(js)?;
                }
                None => init.set_method("GET"),
            }
            if own_origin {
                if let Some(token) = token.as_deref().filter(|t| !t.is_empty()) {
                    headers.set("Authorization", &format!("Bearer {token}")).map_err(js)?;
                }
                // The reverse proxy picks the backend from this header rather than a query
                // field, so the call is a bare path the platform answers as it answers its own.
                if let Some(env) = platform_env().as_deref().filter(|e| !e.is_empty()) {
                    headers.set("X-Platform-Env", env).map_err(js)?;
                }
            }
            init.set_headers_headers(&headers);
            let request = window.fetch_with_str_and_init(&request.url, &init);
            let response: web_sys::Response = JsFuture::from(request).await.map_err(js)?.dyn_into().map_err(|_| "not a Response".to_string())?;
            let body = JsFuture::from(response.array_buffer().map_err(js)?).await.map_err(js)?;
            let bytes = js_sys::Uint8Array::new(&body).to_vec();
            if !response.ok() {
                // The platform answers a refusal with a JSON body saying why; show a readable part
                // of it beside the status.
                let text = String::from_utf8_lossy(&bytes);
                let detail: String = text.chars().take(200).collect();
                return Err(format!("HTTP {} {detail}", response.status()));
            }
            Ok(bytes)
        }
        .await;
        reply.send(answer);
    });
}

/// The platform API backend the page URL's `env` field selects.
fn platform_env() -> Option<String> {
    crate::platform_env(query_params()?.get("env").as_deref()).map(str::to_owned)
}

/// Reads the served font manifest, if the host has one, and lists its families in the font menus.
fn load_font_manifest(served: Served, ctx: egui::Context) {
    wasm_bindgen_futures::spawn_local(async move {
        // Most hosts serve no fonts: a missing manifest is the normal case, not an error.
        let Ok(bytes) = fetch_bytes(FONTS_MANIFEST, None).await else { return };
        let text = String::from_utf8_lossy(&bytes);
        // A host that answers unknown paths with its HTML page (single-page app fallback).
        if text.trim_start().starts_with('<') {
            return;
        }
        let (fonts, skipped) = served_fonts::parse_manifest(&text);
        for s in skipped {
            log::warn!("{FONTS_MANIFEST}: skipped {s}");
        }
        let mut files: HashMap<String, Vec<(String, Option<String>)>> = HashMap::new();
        for f in &fonts {
            files.entry(f.family.clone()).or_default().push((f.file.clone(), f.integrity.clone()));
        }
        log::info!("image-editor-web: {} served font families", files.len());
        served.lock().unwrap_or_else(PoisonError::into_inner).files = files;
        // The families for the font menus, and the script fallbacks (the manifest's `scripts`).
        served_fonts::add_fonts(&fonts);
        // Server-managed font packs: fetch every listed family now, so these fonts are installed
        // and usable without picking them first. On arrival each manifest family is marked
        // loaded and the catalog lists the font under its own family name.
        for font in &fonts {
            served_fonts::request_auto(&font.family);
        }
        // Fetch now the fallbacks of the scripts the browser's languages use (an Arabic reader gets
        // the Arabic font before typing); the rest is fetched when text or a font menu needs it.
        // Also the interface language's: `serve_fonts` asked for it once already, maybe before
        // this manifest arrived, when no fallback was registered yet.
        let ui_language = photocraft_ui_egui::i18n::current().code();
        served_fonts::request_for_languages(browser_languages().iter().map(String::as_str).chain([ui_language]));
        ctx.request_repaint();
    });
}

/// The browser's preferred languages (`navigator.languages`, e.g. `["ar-EG", "en"]`).
fn browser_languages() -> Vec<String> {
    web_sys::window().map(|w| w.navigator().languages().iter().filter_map(|l| l.as_string()).collect()).unwrap_or_default()
}

/// GET `url` (a relative path on the same origin) and read the whole body. With `integrity` (a
/// Subresource Integrity value), the browser rejects a body whose hash differs.
async fn fetch_bytes(url: &str, integrity: Option<&str>) -> Result<Vec<u8>, String> {
    use wasm_bindgen_futures::JsFuture;
    if !served_fonts::is_relative_path(url) {
        return Err("url must be a relative path".into());
    }
    let js = |e: wasm_bindgen::JsValue| format!("{e:?}");
    let window = web_sys::window().ok_or("no window")?;
    let init = web_sys::RequestInit::new();
    init.set_mode(web_sys::RequestMode::SameOrigin);
    if let Some(sri) = integrity {
        init.set_integrity(sri);
    }
    let request = window.fetch_with_str_and_init(url, &init);
    let resp: web_sys::Response = JsFuture::from(request).await.map_err(js)?.dyn_into().map_err(|_| "not a Response")?;
    if !resp.ok() {
        return Err(format!("HTTP {}", resp.status()));
    }
    let body = JsFuture::from(resp.array_buffer().map_err(js)?).await.map_err(js)?;
    Ok(js_sys::Uint8Array::new(&body).to_vec())
}

/// The DOM layer the From DaVinci gallery's thumbnails are drawn on: an `<img>` element over the
/// canvas at each rect the app reported in the last pass.
///
/// The platform's media host sends no CORS headers, so a fetch of an image cannot read its bytes;
/// a browser `<img>` needs none. The layer takes no pointer events, so the rows keep their own
/// selection, scrolling and keyboard focus.
fn css_rgb(rgb: [u8; 3]) -> String {
    format!("rgb({}, {}, {})", rgb[0], rgb[1], rgb[2])
}

struct Overlays {
    layer: web_sys::HtmlElement,
    /// The images shown, by URL: one element per picture, so scrolling moves it rather than
    /// loading it again.
    images: HashMap<String, Cell>,
    /// The loading indicator shown while a gallery page is being fetched, or `None`.
    loading: Option<web_sys::HtmlElement>,
    /// The full prompt card shown while a gallery item is hovered, above the image cells.
    card: Option<web_sys::HtmlElement>,
    /// The page loading indicator shown while picked images download for import.
    importing: Option<web_sys::HtmlElement>,
}

/// One picture's `<img>` and the cell that clips it to the list's visible part.
struct Cell {
    cell: web_sys::HtmlElement,
    img: web_sys::HtmlElement,
}

impl Overlays {
    /// The layer element for `document`, created when the page has none (the app's page and the
    /// packaged boot page both start without one).
    fn new(document: &web_sys::Document) -> Result<Self, String> {
        let js = |e: wasm_bindgen::JsValue| format!("{e:?}");
        if let Some(existing) = document.get_element_by_id("image_editor_overlays").and_then(|e| e.dyn_into::<web_sys::HtmlElement>().ok()) {
            return Ok(Self { layer: existing, images: HashMap::new(), loading: None, card: None, importing: None });
        }
        let element: web_sys::HtmlElement = document.create_element("div").map_err(js)?.dyn_into().map_err(|_| "not an element")?;
        element.set_id("image_editor_overlays");
        let style = element.style();
        for (property, value) in [
            ("position", "absolute"),
            ("inset", "0"),
            ("overflow", "hidden"),
            ("pointer-events", "none"),
            ("z-index", "1"),
            ("display", "none"),
        ] {
            style.set_property(property, value).map_err(js)?;
        }
        document.body().ok_or("the page has no body")?.append_child(&element).map_err(js)?;
        Ok(Self { layer: element, images: HashMap::new(), loading: None, card: None, importing: None })
    }

    /// Draws `slots` (egui points in screen coordinates) as `<img>` elements over the canvas, and
    /// removes the images no longer reported (the dialog closed, or their row out of view).
    fn sync(
        &mut self,
        ctx: &egui::Context,
        canvas: &web_sys::HtmlCanvasElement,
        slots: &[photocraft_ui_egui::davinci_import::ThumbSlot],
        loading: bool,
        card: Option<&photocraft_ui_egui::davinci_import::PromptCard>,
        importing: bool,
    ) {
        // A page on its way: show the loading indicator and clear the previous page's thumbnails.
        if loading {
            if let Some(card) = &self.card {
                card.style().set_property("display", "none").ok();
            }
            if let Some(element) = self.importing.take() {
                element.remove();
            }
            if self.loading.is_none() {
                let Some(document) = self.layer.owner_document() else { return };
                match self.loading_element(&document) {
                    Ok(element) => self.loading = Some(element),
                    Err(error) => log::warn!("overlay loading indicator: {error}"),
                }
            }
            self.layer.style().set_property("display", "block").ok();
            let stale: Vec<String> = self.images.keys().cloned().collect();
            for url in stale {
                if let Some(cell) = self.images.remove(&url) {
                    cell.cell.remove();
                }
            }
            return;
        }
        // The page has arrived (or failed): retire the loading indicator if one is showing.
        if let Some(indicator) = self.loading.take() {
            let _ = indicator.remove();
        }
        // egui points, in CSS pixels: eframe's web runner maps a pointer the same way
        // (`drag_pos_service` divides by the zoom factor).
        let zoom = ctx.zoom_factor();
        let base = canvas.get_bounding_client_rect();
        let (left, top) = (base.left() as f32, base.top() as f32);
        let mut seen = HashSet::new();
        for slot in slots {
            let rect = egui::Rect::from_min_max(egui::pos2(slot.rect[0], slot.rect[1]), egui::pos2(slot.rect[2], slot.rect[3]));
            let clip = egui::Rect::from_min_max(egui::pos2(slot.clip[0], slot.clip[1]), egui::pos2(slot.clip[2], slot.clip[3]));
            let visible = rect.intersect(clip);
            if !(visible.width() > 0.0 && visible.height() > 0.0) {
                continue;
            }
            seen.insert(slot.url.clone());
            if !self.images.contains_key(&slot.url) {
                match self.create_cell(&slot.url) {
                    Ok(cell) => {
                        self.images.insert(slot.url.clone(), cell);
                    }
                    Err(error) => {
                        log::warn!("image overlay: {error}");
                        continue;
                    }
                }
            }
            let Some(cell) = self.images.get(&slot.url) else { continue };
            let px = |points: f32| format!("{}px", points * zoom);
            let style = cell.cell.style();
            style.set_property("left", &format!("{}px", left + visible.min.x * zoom)).ok();
            style.set_property("top", &format!("{}px", top + visible.min.y * zoom)).ok();
            style.set_property("width", &px(visible.width())).ok();
            style.set_property("height", &px(visible.height())).ok();
            // Inside the cell, the picture starts where the thumbnail's rect does.
            let style = cell.img.style();
            style.set_property("left", &px(rect.min.x - visible.min.x)).ok();
            style.set_property("top", &px(rect.min.y - visible.min.y)).ok();
            style.set_property("width", &px(rect.width())).ok();
            style.set_property("height", &px(rect.height())).ok();
        }
        let stale: Vec<String> = self.images.keys().filter(|url| !seen.contains(*url)).cloned().collect();
        for url in stale {
            if let Some(cell) = self.images.remove(&url) {
                cell.cell.remove();
            }
        }
        self.sync_importing(importing);
        self.layer.style().set_property("display", "block").ok();
        let card_shown = self.sync_card(ctx, canvas, card, !seen.is_empty());
        self.layer.style().set_property("display", if seen.is_empty() && !card_shown && !importing { "none" } else { "block" }).ok();
    }

    /// Shows or removes the page loading indicator while picked images download for import.
    fn sync_importing(&mut self, importing: bool) {
        if !importing {
            if let Some(element) = self.importing.take() {
                element.remove();
            }
            return;
        }
        if self.importing.is_none() {
            let Some(document) = self.layer.owner_document() else { return };
            match self.import_loading_element(&document) {
                Ok(element) => self.importing = Some(element),
                Err(error) => {
                    log::warn!("import loading overlay: {error}");
                    return;
                }
            }
        }
        if let Some(element) = &self.importing {
            element.style().set_property("display", "flex").ok();
        }
    }

    /// Shows the hovered grid item's full prompt above the thumbnail images, kept inside the
    /// viewport. Returns whether the card is shown.
    fn sync_card(
        &mut self,
        ctx: &egui::Context,
        canvas: &web_sys::HtmlCanvasElement,
        card: Option<&photocraft_ui_egui::davinci_import::PromptCard>,
        has_slots: bool,
    ) -> bool {
        let hide = |card: &Option<web_sys::HtmlElement>| {
            if let Some(element) = card {
                element.style().set_property("display", "none").ok();
            }
        };
        let Some(card) = card.filter(|card| has_slots && !card.text.is_empty()) else {
            hide(&self.card);
            return false;
        };
        if self.card.is_none() {
            let Some(document) = self.layer.owner_document() else { return false };
            match self.create_card(&document) {
                Ok(element) => self.card = Some(element),
                Err(error) => {
                    log::warn!("prompt card: {error}");
                    return false;
                }
            }
        }
        let Some(element) = &self.card else { return false };
        element.set_text_content(Some(&card.text));
        let style = element.style();
        style.set_property("background", &css_rgb(card.background)).ok();
        style.set_property("border-color", &css_rgb(card.border)).ok();
        style.set_property("color", &css_rgb(card.color)).ok();
        style.set_property("display", "block").ok();
        let zoom = ctx.zoom_factor();
        let base = canvas.get_bounding_client_rect();
        let pointer_x = base.left() as f32 + card.pointer[0] * zoom;
        let pointer_y = base.top() as f32 + card.pointer[1] * zoom;
        let width = element.offset_width() as f32;
        let height = element.offset_height() as f32;
        let (viewport_w, viewport_h) = web_sys::window().map_or((0.0, 0.0), |window| {
            let width = window.inner_width().ok().and_then(|value| value.as_f64()).unwrap_or(0.0) as f32;
            let height = window.inner_height().ok().and_then(|value| value.as_f64()).unwrap_or(0.0) as f32;
            (width, height)
        });
        let mut left = pointer_x + 14.0;
        let mut top = pointer_y + 18.0;
        if viewport_w > 0.0 && left + width > viewport_w - 8.0 {
            left = (pointer_x - width - 14.0).max(8.0);
        }
        if viewport_h > 0.0 && top + height > viewport_h - 8.0 {
            top = (pointer_y - height - 18.0).max(8.0);
        }
        style.set_property("left", &format!("{left}px")).ok();
        style.set_property("top", &format!("{top}px")).ok();
        true
    }

    fn create_card(&self, document: &web_sys::Document) -> Result<web_sys::HtmlElement, String> {
        let js = |e: wasm_bindgen::JsValue| format!("{e:?}");
        let card: web_sys::HtmlElement = document.create_element("div").map_err(js)?.dyn_into().map_err(|_| "not an element")?;
        card.set_id("davinci_prompt_card");
        card.set_attribute("role", "tooltip").map_err(js)?;
        let style = card.style();
        for (property, value) in [
            ("position", "fixed"),
            ("z-index", "2"),
            ("display", "none"),
            ("max-width", "320px"),
            ("padding", "6px 10px"),
            ("border-radius", "6px"),
            ("border-style", "solid"),
            ("border-width", "1px"),
            ("font", "12px system-ui, sans-serif"),
            ("line-height", "1.4"),
            ("white-space", "pre-wrap"),
            ("overflow-wrap", "anywhere"),
            ("box-shadow", "0 4px 12px rgba(0, 0, 0, 0.35)"),
            ("pointer-events", "none"),
            ("user-select", "none"),
        ] {
            style.set_property(property, value).map_err(js)?;
        }
        self.layer.append_child(&card).map_err(js)?;
        Ok(card)
    }

    /// A `<img>` in the cell that clips it, for `url`. The cell shows `image-loading.svg` until
    /// the picture has loaded (or failed).
    fn create_cell(&self, url: &str) -> Result<Cell, String> {
        let js = |e: wasm_bindgen::JsValue| format!("{e:?}");
        let document = self.layer.owner_document().ok_or("the overlay layer has no document")?;
        let cell: web_sys::HtmlElement = document.create_element("div").map_err(js)?.dyn_into().map_err(|_| "not an element")?;
        let img: web_sys::HtmlElement = document.create_element("img").map_err(js)?.dyn_into().map_err(|_| "not an element")?;
        // The thumbnail's URL is the absolute APIM URL the listing returned; load it directly
        // rather than rewriting it to a path on this origin. A browser `<img>` loads a cross-origin
        // picture without CORS headers, while the relative `/api/…` path can miss what the APIM
        // host serves.
        for event in ["load", "error"] {
            let cell = cell.clone();
            let clear = wasm_bindgen::closure::Closure::once_into_js(move || {
                cell.style().set_property("background-image", "none").ok();
            });
            if let Err(error) = img.add_event_listener_with_callback(event, clear.unchecked_ref::<js_sys::Function>()) {
                log::warn!("image overlay {event} listener: {error:?}");
            }
        }
        img.set_attribute("src", url).map_err(js)?;
        img.set_attribute("alt", "").map_err(js)?;
        img.set_attribute("draggable", "false").map_err(js)?;
        let cell_style = cell.style();
        for (property, value) in [
            ("position", "absolute"),
            ("overflow", "hidden"),
            ("background-image", "url(\"image-loading.svg\")"),
            ("background-position", "center"),
            ("background-repeat", "no-repeat"),
            ("background-size", "cover"),
        ] {
            cell_style.set_property(property, value).map_err(js)?;
        }
        let image_style = img.style();
        for (property, value) in [("position", "absolute"), ("object-fit", "cover"), ("user-select", "none")] {
            image_style.set_property(property, value).map_err(js)?;
        }
        cell.append_child(&img).map_err(js)?;
        self.layer.append_child(&cell).map_err(js)?;
        Ok(Cell { cell, img })
    }

    /// The page loading indicator shown while picked images download for import.
    fn import_loading_element(&self, document: &web_sys::Document) -> Result<web_sys::HtmlElement, String> {
        let js = |e: wasm_bindgen::JsValue| format!("{e:?}");
        let overlay: web_sys::HtmlElement = document
            .create_element("div")
            .map_err(js)?
            .dyn_into()
            .map_err(|_| "not an element")?;
        overlay.set_id("davinci_import_loading");
        overlay.set_attribute("role", "status").map_err(js)?;
        overlay.set_attribute("aria-live", "polite").map_err(js)?;
        overlay.set_attribute("aria-label", &i18n::t("Importing images…")).map_err(js)?;
        let style = overlay.style();
        for (property, value) in [
            ("position", "fixed"),
            ("inset", "0"),
            ("z-index", "3"),
            ("display", "flex"),
            ("align-items", "center"),
            ("justify-content", "center"),
            ("pointer-events", "none"),
        ] {
            style.set_property(property, value).map_err(js)?;
        }
        let image: web_sys::HtmlElement = document.create_element("img").map_err(js)?.dyn_into().map_err(|_| "not an element")?;
        image.set_attribute("src", "image-loading.svg").map_err(js)?;
        image.set_attribute("alt", "").map_err(js)?;
        image.set_attribute("aria-hidden", "true").map_err(js)?;
        let image_style = image.style();
        for (property, value) in [
            ("width", "min(320px, 60vw)"),
            ("height", "auto"),
            ("border-radius", "8px"),
            ("box-shadow", "0 8px 24px rgba(0, 0, 0, 0.35)"),
            ("user-select", "none"),
        ] {
            image_style.set_property(property, value).map_err(js)?;
        }
        overlay.append_child(&image).map_err(js)?;
        self.layer.append_child(&overlay).map_err(js)?;
        Ok(overlay)
    }

    /// A centered status message in the overlay layer, announced to assistive technology as a live
    /// region while a gallery page loads.
    fn loading_element(&self, document: &web_sys::Document) -> Result<web_sys::HtmlElement, String> {
        let js = |e: wasm_bindgen::JsValue| format!("{e:?}");
        let element: web_sys::HtmlElement = document
            .create_element("div")
            .map_err(js)?
            .dyn_into()
            .map_err(|_| "not an element")?;
        element.set_id("image_editor_overlay_loading");
        element.set_attribute("role", "status").map_err(js)?;
        element.set_attribute("aria-live", "polite").map_err(js)?;
        element
            .set_attribute("aria-label", &i18n::t("Loading generated images…"))
            .map_err(js)?;
        let style = element.style();
        for (property, value) in [
            ("position", "absolute"),
            ("inset", "0"),
            ("display", "flex"),
            ("flex-direction", "column"),
            ("align-items", "center"),
            ("justify-content", "center"),
            ("pointer-events", "none"),
        ] {
            style.set_property(property, value).map_err(js)?;
        }
        let message: web_sys::HtmlElement = document
            .create_element("div")
            .map_err(js)?
            .dyn_into()
            .map_err(|_| "not an element")?;
        message.set_text_content(Some(&i18n::t("Loading generated images…")));
        element.append_child(&message).map_err(js)?;
        self.layer.append_child(&element).map_err(js)?;
        Ok(element)
    }
}

/// Wraps the app to read dropped files asynchronously (browsers can't read them synchronously,
/// so the app's own drop path can't handle them) and feed them through the inboxes.
struct WebShell {
    app: Box<PhotocraftApp>,
    /// Dropped files to open as documents.
    inbox: Inbox,
    /// Dropped files to place on the active document's canvas.
    place_inbox: PlaceInbox,
    /// The page URL's `imageCode` download started at startup, until it answers.
    startup_import: Option<StartupImport>,
    /// Read by the `beforeunload` listener ([`guard_unload`]).
    unsaved: Arc<AtomicBool>,
    served: Served,
    database: Option<web_sys::IdbDatabase>,
    presets: crate::preset_bridge::Bridge,
    actions_revision: u64,
    prefs_revision: Option<u64>,
    /// The interface language whose served script font was last asked for.
    ui_language: &'static str,
    /// The canvas the app draws on: the overlay layer positions its images against it.
    canvas: web_sys::HtmlCanvasElement,
    /// DOM `<img>` thumbnails over the canvas (the From DaVinci gallery's), and `None` when the
    /// page would not take the layer.
    overlays: Option<Overlays>,
}

impl WebShell {
    /// Opens the image named by the page URL's `imageCode` field once its download answers:
    /// successful bytes go through the inbox, which opens them as a document on the canvas.
    fn poll_startup_import(&mut self, ctx: &egui::Context) {
        let Some(import) = self.startup_import.take() else { return };
        let answer = match import.rx.try_recv() {
            Ok(answer) => answer,
            Err(TryRecvError::Empty) => {
                self.startup_import = Some(import);
                return;
            }
            Err(TryRecvError::Disconnected) => Err("the platform request was dropped".to_owned()),
        };
        match answer {
            Ok(bytes) => {
                self.inbox.lock().unwrap_or_else(PoisonError::into_inner).push((import.name, bytes));
                ctx.request_repaint();
            }
            Err(error) => {
                log::error!("startup image import: {error}");
                let message = i18n::fmt(i18n::t("Could not import the image from the page URL: {error}"), &[("error", &error)]);
                photocraft_ui_egui::notices::error(&mut self.app, message);
                ctx.request_repaint();
            }
        }
    }

    fn save_presets(&mut self, ctx: &egui::Context) {
        let session = &self.app.session;
        if self.actions_revision != session.actions().list.revision() {
            // The engine can reject an oversized definition before calling the backend.
            // Never stage that edit's keys with the last successfully queued definitions.
            self.presets.verify_action_definitions(session.actions());
            self.actions_revision = session.actions().list.revision();
        }
        let prefs_revision = session.prefs.rev();
        if self.prefs_revision != Some(prefs_revision) {
            self.presets.stage_action_keys(crate::preset_bridge::ActionKeys::from_preferences(session.prefs()));
            self.prefs_revision = Some(prefs_revision);
        }
        if let Some(db) = self.database.clone()
            && let Some(batch) = self.presets.begin()
        {
            let presets = self.presets.clone();
            let wake = ctx.clone();
            wasm_bindgen_futures::spawn_local(async move {
                let result = crate::indexed_presets::write(&db, &batch).await;
                if let Err(e) = &result {
                    log::error!("Could not save browser presets: {}", e.message());
                }
                presets.finish(batch, result);
                wake.request_repaint();
            });
        }
        self.unsaved.store(self.app.has_unsaved_work() || self.presets.unsaved(), Ordering::Relaxed);
    }

    /// Fetches the served families asked for (picked in a font menu, or needed by a layout) and
    /// installs the files that arrived.
    fn serve_fonts(&mut self, ctx: &egui::Context) {
        // The interface language's script font draws its labels (Arabic, Japanese…).
        let ui_language = photocraft_ui_egui::i18n::current().code();
        if ui_language != self.ui_language {
            self.ui_language = ui_language;
            served_fonts::request_for_languages([ui_language]);
        }
        let requested = served_fonts::take_requests();
        let (fetch, arrived) = {
            let mut s = self.served.lock().unwrap_or_else(PoisonError::into_inner);
            let mut fetch = Vec::new();
            for family in requested {
                if let Some(files) = s.files.get(&family).cloned()
                    && s.fetched.insert(family.clone())
                {
                    fetch.extend(files.into_iter().map(|(file, integrity)| (family.clone(), file, integrity)));
                }
            }
            (fetch, std::mem::take(&mut s.arrived))
        };
        for (family, file, integrity) in fetch {
            let served = self.served.clone();
            let ctx = ctx.clone();
            let retry_family = family.clone();
            wasm_bindgen_futures::spawn_local(async move {
                match fetch_bytes(&file, integrity.as_deref()).await {
                    Ok(bytes) => {
                        served.lock().unwrap_or_else(PoisonError::into_inner).arrived.push((family, bytes));
                        ctx.request_repaint();
                    }
                    Err(e) => {
                        log::error!("couldn't fetch served font {file}: {e}");
                        served.lock().unwrap_or_else(PoisonError::into_inner).fetched.remove(&retry_family);
                        served_fonts::mark_failed(&retry_family);
                        ctx.request_repaint();
                    }
                }
            });
        }
        served_fonts::install(&mut self.app, ctx, arrived);
    }

    /// Places a DOM `<img>` at each thumbnail the last pass drew (the From DaVinci gallery), so a
    /// picture on a host without CORS still shows. Runs after the pass, which recorded where.
    fn place_overlays(&mut self, ctx: &egui::Context) {
        if let Some(overlays) = &mut self.overlays {
            let loading = self.app.davinci_import_loading();
            let card = self.app.davinci_prompt_card();
            let importing = self.app.davinci_importing() || self.startup_import.is_some();
            overlays.sync(ctx, &self.canvas, self.app.image_overlays(), loading, card, importing);
        }
    }
}

impl eframe::App for WebShell {
    fn raw_input_hook(&mut self, ctx: &egui::Context, raw_input: &mut egui::RawInput) {
        // A tap reaches eframe as Pointer Events and Touch Events: keep one press per tap, or the
        // twin press closes the menu the first one opened (#2095).
        photocraft_ui_egui::touch_twins::drop_twins(ctx, raw_input);
        // The clipboard key mapping (`Event::PasteImage`), legacy pinch, pen-hold and titlebar
        // normalization live in the app hook and must run here too.
        eframe::App::raw_input_hook(&mut self.app, ctx, raw_input);
    }

    fn logic(&mut self, ctx: &egui::Context, frame: &mut eframe::Frame) {
        let dropped = ctx.input_mut(|i| std::mem::take(&mut i.raw.dropped_files));
        if !dropped.is_empty() {
            let names: Vec<String> =
                dropped.iter().map(|f| f.path().file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_else(|| "dropped".into())).collect();
            // Decided now, where the drop landed: on the document's canvas the files are placed
            // as layers (as on the desktop), elsewhere opened.
            let places = self.app.dropped_on_canvas(ctx, &names);
            let target_doc = self.app.session.active().map(|st| st.doc.id);
            let files: Vec<_> = dropped.into_iter().zip(names).zip(places).map(|((f, name), place)| (f, name, place, target_doc)).collect();
            let (inbox, place_inbox) = (self.inbox.clone(), self.place_inbox.clone());
            let ctx = ctx.clone();
            // One after another, so they open or place in the order they were dropped.
            wasm_bindgen_futures::spawn_local(async move {
                for (f, name, place, target_doc) in files {
                    match f.bytes_async().await {
                        Ok(bytes) => {
                            if place {
                                if let Some(doc) = target_doc {
                                    let mut queued = place_inbox.lock().unwrap_or_else(PoisonError::into_inner);
                                    let held = queued.iter().fold(0usize, |sum, (_, _, b)| sum.saturating_add(b.len()));
                                    // Reads that finish before the next frame drains the inbox are
                                    // bounded like the app's own drop queue.
                                    if photocraft_ui_egui::file_open::place_inbox_takes(queued.len(), held, bytes.len()) {
                                        queued.push((doc, name, bytes));
                                    } else {
                                        log::warn!("dropped file {name} wasn't placed: too many dropped files are waiting");
                                    }
                                }
                            } else {
                                inbox.lock().unwrap_or_else(PoisonError::into_inner).push((name, bytes));
                            }
                            ctx.request_repaint();
                        }
                        Err(e) => log::error!("couldn't read dropped file {name}: {e}"),
                    }
                }
            });
        }
        self.poll_startup_import(ctx);
        self.serve_fonts(ctx);
        self.app.logic_frame(ctx, frame);
        self.save_presets(ctx);
    }

    fn ui(&mut self, ui: &mut egui::Ui, frame: &mut eframe::Frame) {
        // Only while a change is unsaved. Storage the browser denies from the start (a
        // sandboxed iframe, blocked site data) loses nothing until the first change, and that
        // change brings the banner with the reason.
        if self.presets.unsaved()
            && let Some(warning) = self.presets.error()
        {
            egui::Panel::top("browser_preset_storage").show(ui, |ui| {
                let tokens = self.app.ui.theme.tokens();
                // Put retry first so floating brush windows cannot cover the control.
                ui.horizontal_wrapped(|ui| {
                    if self.database.is_some() && ui.button(i18n::t("Retry saving presets")).clicked() {
                        self.presets.retry();
                        ui.ctx().request_repaint();
                    }
                    match &warning {
                        SaveWarning::Actions(error, _) => {
                            ui.colored_label(tokens.warning, i18n::t("Actions"));
                            ui.colored_label(tokens.warning, error.as_str());
                        }
                        SaveWarning::Presets(error) => {
                            ui.colored_label(tokens.warning, i18n::fmt(i18n::t("Brush preset changes are not saved: {error}"), &[("error", error)]));
                        }
                    }
                });
                match warning {
                    SaveWarning::Actions(_, Some(ActionRecovery::Reopen)) => {
                        ui.label(i18n::t("Export a copy of any unsaved Actions before reopening this page. Reopening can discard unsaved changes."));
                    }
                    SaveWarning::Actions(_, Some(ActionRecovery::Preserve)) => {
                        ui.label(i18n::t("Keep this tab open and export a copy of any available Actions."));
                    }
                    SaveWarning::Actions(_, None) => {}
                    SaveWarning::Presets(_) => {
                        ui.label(if self.database.is_some() {
                            i18n::t("Keep this tab open to retain your brushes.")
                        } else {
                            i18n::t("Browser storage is unavailable; brushes are session-only. Keep this tab open to retain them.")
                        });
                    }
                }
            });
        }
        self.app.ui_frame(ui, frame);
        self.place_overlays(ui.ctx());
        self.save_presets(ui.ctx());
    }
}

fn services(inbox: Inbox, place_inbox: PlaceInbox, cursor_pos: photocraft_ui_egui::CursorPosFn) -> Services {
    Services {
        import: Some(Box::new(|name: &str, bytes: &[u8], opts: &photocraft_io::ImportOptions| {
            photocraft_io::import_with_options(name, bytes, opts).map(|r| (r.document, r.warnings)).map_err(|e| e.to_string())
        })),
        export: Some(Box::new(|doc: &Document, path: &str, settings: &photocraft_ui_egui::ExportSettings| {
            photocraft_io::export(doc, path, &settings.io_options()).map(|r| (r.bytes, r.warnings)).map_err(|e| e.to_string())
        })),
        file_dialog: Some(Box::new(|request, _parent, reply| match request {
            // The browser's file picker hands over the files' contents, not paths. File › Open
            // asks for several files (`multiple`), each opened in its own tab.
            FileDialogRequest::Open { multiple, extensions, .. } => wasm_bindgen_futures::spawn_local(async move {
                let dialog = if let Some(exts) = extensions {
                    rfd::AsyncFileDialog::new().add_filter("Supported Files", &exts)
                } else {
                    rfd::AsyncFileDialog::new().add_filter("All Formats", OPEN_EXTS).add_filter("SVG", SVG_EXTS)
                };
                let answer = if multiple {
                    match dialog.pick_files().await {
                        Some(picked) if !picked.is_empty() => {
                            let mut files = Vec::with_capacity(picked.len());
                            for file in picked {
                                files.push((file.file_name(), file.read().await));
                            }
                            Some(FileDialogAnswer::ContentsMany(files))
                        }
                        _ => None,
                    }
                } else {
                    match dialog.pick_file().await {
                        Some(file) => Some(FileDialogAnswer::Contents(file.file_name(), file.read().await)),
                        None => None,
                    }
                };
                reply.send(answer);
            }),
            // Browser folder handles cannot be represented as filesystem paths for engine commands.
            FileDialogRequest::Folder { .. } => reply.send(None),
            // No save dialog on the web: the suggested name becomes the download name.
            FileDialogRequest::Save { suggested } => {
                let name = std::path::Path::new(&suggested).file_name().map_or_else(|| suggested.clone(), |n| n.to_string_lossy().to_string());
                reply.send(Some(FileDialogAnswer::SaveTo(name)));
            }
        })),
        write: Some(Box::new(|path: &str, bytes: &[u8]| download(path, bytes))),
        // A download may be cancelled and never reports back: it doesn't save the document.
        write_unconfirmed: true,
        inbox: Some(inbox),
        place_inbox: Some(place_inbox),
        cursor_pos: Some(cursor_pos),
        save_prefs: Some(Box::new(save_local_preferences)),
        load_gpu_memo: None,
        save_gpu_memo: None,
        shader_compiler: None,
        #[cfg(target_arch = "wasm32")]
        platform_api: Some(Box::new(platform_call)),
        ..Default::default()
    }
}

const PREFS_KEY: &str = "image-editor.preferences";

fn local_storage() -> Option<web_sys::Storage> {
    web_sys::window()?.local_storage().ok().flatten()
}

fn stored_preferences() -> Option<String> {
    local_storage()?.get_item(PREFS_KEY).ok().flatten()
}

fn load_initial_preferences(presets: &crate::preset_bridge::Bridge, legacy_definitions_loaded: bool) -> Option<String> {
    use crate::preset_bridge::ActionKeys;
    use serde_json::{Value, json};

    let stored = stored_preferences();
    let mut prefs: Value = stored.as_deref().and_then(|text| serde_json::from_str(text).ok()).filter(Value::is_object).unwrap_or_else(|| json!({}));
    if let Some(keys) = presets.committed_action_keys().or_else(|| (!legacy_definitions_loaded).then(ActionKeys::default)) {
        // An authoritative empty map also replaces old rows. When storage could not be read,
        // the old localStorage rows cannot be matched with a known definition generation.
        for section in ["shortcuts", "alternateShortcuts"] {
            if !prefs.get(section).is_some_and(Value::is_object) {
                prefs[section] = json!({});
            }
        }
        keys.overlay(&mut prefs).ok()?;
        Some(prefs.to_string())
    } else {
        presets.load_action_keys(0, ActionKeys::from_legacy(&prefs));
        stored
    }
}

fn save_local_preferences(text: &str) -> Result<(), String> {
    let storage = local_storage().ok_or("no localStorage")?;
    let stored = storage.get_item(PREFS_KEY).map_err(|e| format!("{e:?}"))?;
    let legacy = stored.as_deref().and_then(|text| serde_json::from_str(text).ok()).unwrap_or(serde_json::Value::Null);
    let mut ordinary = serde_json::from_str(text).map_err(|e| e.to_string())?;
    // A crash before the first v2 write still needs the original legacy keys. New Action
    // bindings, including removals, belong to the same IndexedDB record as their definitions.
    crate::preset_bridge::replace_action_keys(&mut ordinary, &legacy)?;
    storage.set_item(PREFS_KEY, &ordinary.to_string()).map_err(|e| format!("{e:?}"))
}

/// Trigger a browser download of `bytes` named after the last component of `path`.
fn download(path: &str, bytes: &[u8]) -> Result<(), String> {
    let js = |e: wasm_bindgen::JsValue| format!("{e:?}");
    let name = std::path::Path::new(path).file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_else(|| "image-editor".into());
    let window = web_sys::window().ok_or("no window")?;
    let document = window.document().ok_or("no document")?;
    let parts = js_sys::Array::of1(&js_sys::Uint8Array::from(bytes));
    let opts = web_sys::BlobPropertyBag::new();
    opts.set_type(mime_for(&name));
    let blob = web_sys::Blob::new_with_u8_array_sequence_and_options(&parts, &opts).map_err(js)?;
    let url = web_sys::Url::create_object_url_with_blob(&blob).map_err(js)?;
    let a: web_sys::HtmlAnchorElement = document.create_element("a").map_err(js)?.dyn_into().map_err(|_| "not an anchor")?;
    a.set_href(&url);
    a.set_download(&name);
    a.style().set_property("display", "none").map_err(js)?;
    let body = document.body().ok_or("no body")?;
    body.append_child(&a).map_err(js)?;
    a.click();
    a.remove();
    // Revoke after the click has been dispatched; the download keeps its own reference.
    let revoke = wasm_bindgen::closure::Closure::once_into_js(move || {
        web_sys::Url::revoke_object_url(&url).ok();
    });
    window.set_timeout_with_callback_and_timeout_and_arguments_0(revoke.unchecked_ref(), 10_000).map_err(js)?;
    Ok(())
}

fn mime_for(name: &str) -> &'static str {
    match name.rsplit('.').next().map(str::to_ascii_lowercase).as_deref() {
        Some("png") => "image/png",
        Some("jpg" | "jpeg") => "image/jpeg",
        Some("tif" | "tiff") => "image/tiff",
        Some("webp") => "image/webp",
        Some("gif") => "image/gif",
        Some("psd" | "psb") => "image/vnd.adobe.photoshop",
        Some("ora") => "image/openraster",
        Some("kra" | "krz") => "application/x-krita",
        _ => "application/octet-stream",
    }
}

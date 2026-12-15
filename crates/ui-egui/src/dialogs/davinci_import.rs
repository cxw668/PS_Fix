//! File ▸ Import ▸ From DaVinci…: the host platform's generated images, opened as documents.
//!
//! The list comes from the platform's `POST /api/generated` (`generatedType: "IMAGE"`, newest
//! first, `pageSize` per page) on the site's own origin as a bare path with no query field: the
//! reverse proxy picks the backend host from the call's `X-Platform-Env` header, which the web
//! shell sets from the page URL's `env` field (`dev`, `sit`, `uat` or `prd`). The page's
//! `access_token` travels as `Authorization: Bearer …`.
//!
//! Only the browser build can do this: the platform API and the token come from the page. On the
//! desktop the menu item reports that instead of opening an empty gallery.
//!
//! The dialog owns the page it shows, the rows the user picked and where it drew each visible
//! thumbnail. [`Shelf`] (on the app, `PhotocraftApp::davinci`) holds the requests in flight and
//! the images being imported; [`take`] starts what the dialog asks for, answers it, and hands each
//! imported image to the app: with a document open it is placed as a layer on that document
//! (`Services::place_inbox`, one layer per image, like a file dropped on the canvas), otherwise it
//! opens as a document (`Services::inbox`).
//!
//! Thumbnails are not fetched: the platform's media host does not answer with CORS headers, so
//! the bytes could not be read. The browser shell draws each visible row's thumbnail as a DOM
//! `<img>` element over the canvas instead ([`ThumbSlot`]), which needs no CORS. Import still
//! needs the bytes: the web shell fetches each picked image with `GET
//! /api/aidraw/downloadImg?imageCode=…` on the site's own origin, which the reverse proxy
//! forwards to the backend the call's `X-Platform-Env` header selects.

use std::borrow::Cow;
use std::cell::RefCell;
use std::sync::mpsc::{Receiver, TryRecvError};

use craft::behavior::{DisplayOrder, ItemSource, Selection};
use craft::theme::variant::Tone;
use craft::ui::buttons::Button;
use craft::ui::contract::{Bind, CollectionEvent, Props as _, SelectMode, Show as _, ShowCollection as _, ShowContainer as _};
use craft::ui::dialog::{DialogId, DialogResult, DialogStack, StackDialog, dialog_id};
use craft::ui::display::Text;
use craft::ui::layout_components::Row;
use craft::ui::list::{List, ListRow, ThumbSize};
use craft::ui::notices::{Notice, NoticeLayout};
use craft::ui::patterns::form_dialogs::FormDialog;
use craft::ui::text::TextField;
use serde_json::{Value, json};

use crate::PhotocraftApp;

/// The command the menu item runs.
pub const COMMAND: &str = "file.import.fromDaVinci";

/// The platform's generated-assets listing, on the site's own origin.
pub const LIST_PATH: &str = "/api/generated";

/// How many assets one page holds.
pub const PAGE_SIZE: u32 = 20;

/// One generated image as the list shows it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Asset {
    /// The record's id.
    pub id: u64,
    /// The document's name: the record's title, else `Generated <id>`.
    pub title: String,
    /// The image's URL (an absolute URL on the platform's media host): the thumbnail's `src`.
    pub url: String,
    /// The code the download interface fetches the image with (the platform writes it as `mediaCode`,
    /// and the download interface expects it as `imageCode`):
    /// `GET /api/aidraw/downloadImg?imageCode=…` on the site's own origin.
    pub mediaCode: String,
    /// When it was generated, as the platform wrote it (`gmtCreated`).
    pub created: String,
}

/// One page of the listing.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct AssetPage {
    pub assets: Vec<Asset>,
    /// The page this is, from 1.
    pub current: u32,
    /// How many pages there are; 0 when the platform did not say.
    pub pages: u32,
}

/// The request body for `page`: newest first, images only.
pub fn body(page: u32) -> String {
    json!({
        "pageNum": page,
        "pageSize": PAGE_SIZE,
        "sortedByCreatedTimeDesc": true,
        "generatedType": "IMAGE",
    })
    .to_string()
}

/// The import's request for one image: `GET /api/aidraw/downloadImg?imageCode=<code>` on the
/// site's own origin, carrying its `imageCode` query, which the reverse proxy forwards like the
/// listing's call.
pub fn download_url(image_code: &str) -> String {
    format!("/api/aidraw/downloadImg?imageCode={image_code}")
}

/// Reads the listing from the platform's answer:
/// `{"code":"0","message":"Success","result":{"current":1,"pages":3,"records":[…]}}`.
///
/// A `code` other than `"0"` is the platform's refusal and reports its `message`. An answer with
/// no `result.records` list is broken, not empty: it is an error, so an unusable answer never
/// reads as "nothing was generated". A record without an `imageUrl` or an `imageCode` is left
/// out (there is nothing to show, or nothing to import), which is a fact about that record, not
/// a broken answer.
pub fn parse_page(bytes: &[u8]) -> Result<AssetPage, String> {
    let value: Value = serde_json::from_slice(bytes).map_err(|e| format!("the platform answer is not JSON: {e}"))?;
    let code = value["code"].as_str().unwrap_or_default();
    if code != "0" {
        let message = value["message"].as_str().filter(|m| !m.is_empty()).unwrap_or("no message");
        return Err(format!("the platform refused the request ({code}): {message}"));
    }
    let result = value.get("result").filter(|r| r.is_object()).ok_or("the platform answer has no `result`")?;
    let records = result.get("records").and_then(Value::as_array).ok_or("the platform answer has no `result.records` list")?;
    let count = |key: &str| result.get(key).and_then(Value::as_u64).and_then(|n| u32::try_from(n).ok()).unwrap_or_default();
    Ok(AssetPage { assets: records.iter().filter_map(asset_of).collect(), current: count("current"), pages: count("pages") })
}

/// One record as an asset, from the fields the gallery uses.
/// The platform returns the code as `mediaCode`, but the download interface expects `imageCode`.
fn asset_of(record: &Value) -> Option<Asset> {
    let url = record.get("imageUrl").and_then(Value::as_str).map(str::trim).filter(|u| !u.is_empty())?;
    let image_code = record.get("mediaCode").and_then(Value::as_str).map(str::trim).filter(|c| !c.is_empty())?;
    let id = record.get("id").and_then(Value::as_u64).unwrap_or_default();
    let title = record.get("title").and_then(Value::as_str).map(str::trim).filter(|t| !t.is_empty()).map_or_else(|| format!("Generated {id}"), str::to_owned);
    let created = record.get("gmtCreated").and_then(Value::as_str).unwrap_or_default().to_owned();
    Some(Asset { id, title, url: url.to_owned(), mediaCode: image_code.to_owned(), created })
}

/// One visible row's thumbnail on screen, in egui points in screen coordinates.
///
/// The browser shell places a DOM `<img>` element at `rect`, clipped to `clip` (the list's
/// scroll area), so the picture the platform serves shows without a fetch the media host would
/// have to allow through CORS.
#[derive(Clone, Debug, PartialEq)]
pub struct ThumbSlot {
    /// The image's URL, as the platform gave it; the `<img>`'s `src`.
    pub url: String,
    /// The thumbnail's rect: `[min.x, min.y, max.x, max.y]`.
    pub rect: [f32; 4],
    /// The visible part of that rect (`[min.x, min.y, max.x, max.y]`), the list's clip.
    pub clip: [f32; 4],
}

impl ThumbSlot {
    /// A slot from the painter's thumbnail rect and clip.
    pub fn new(url: String, rect: egui::Rect, clip: egui::Rect) -> Self {
        Self { url, rect: [rect.min.x, rect.min.y, rect.max.x, rect.max.y], clip: [clip.min.x, clip.min.y, clip.max.x, clip.max.y] }
    }
}

/// Whether `title` fuzzy-matches `query`: every query character appears in `title` in that
/// order, ignoring case and whitespace. An empty query matches every title.
pub fn matches(query: &str, title: &str) -> bool {
    let mut hay = title.chars().flat_map(char::to_lowercase);
    query.chars().flat_map(char::to_lowercase).filter(|c| !c.is_whitespace()).all(|needle| hay.by_ref().any(|h| h == needle))
}

/// The indices of `assets` whose title matches `query`, in the page's order.
pub fn matching(query: &str, assets: &[Asset]) -> Vec<usize> {
    assets.iter().enumerate().filter(|(_, a)| matches(query, &a.title)).map(|(at, _)| at).collect()
}

/// How the dialog's last request went.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum Status {
    /// No page has arrived yet.
    #[default]
    Loading,
    /// The page shown is the listing's.
    Ready,
    /// The request failed; the text is shown and reported.
    Failed(String),
}

/// What one opening of the gallery shows.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct State {
    pub page: AssetPage,
    pub status: Status,
    /// The page to ask for, once: the dialog sets it, [`take`] starts the request.
    pub requested: Option<u32>,
    /// The search field: a fuzzy match on the titles, applied to the page shown.
    pub query: String,
    /// Where the rows' visible thumbnails are, for the browser shell's DOM layer (see
    /// [`PhotocraftApp::image_overlays`]).
    pub slots: Vec<ThumbSlot>,
}

/// The rows the list shows: the page's assets at the given indices, keyed by record id.
struct Assets<'a> {
    page: &'a [Asset],
    shown: &'a [usize],
}

impl Assets<'_> {
    fn asset(&self, at: usize) -> Option<&Asset> {
        self.shown.get(at).and_then(|i| self.page.get(*i))
    }
}

impl DisplayOrder<u64> for Assets<'_> {
    fn len(&self) -> usize {
        self.shown.len()
    }

    fn key(&self, at: usize) -> u64 {
        self.asset(at).map_or(0, |a| a.id)
    }

    fn index_of(&self, key: &u64) -> Option<usize> {
        self.shown.iter().position(|i| self.page.get(*i).is_some_and(|a| a.id == *key))
    }

    fn text(&self, at: usize) -> Option<Cow<'_, str>> {
        self.asset(at).map(|a| Cow::Borrowed(a.title.as_str()))
    }
}

impl ItemSource<u64> for Assets<'_> {}

/// The gallery dialog: one page of generated images and the page controls.
pub struct DaVinciImport {
    pub(crate) state: State,
    selected: Selection<u64>,
}

impl StackDialog for DaVinciImport {
    type Result = Vec<(String, String)>;

    fn id(&self) -> DialogId {
        dialog_id(COMMAND)
    }

    fn key(&self) -> Option<&str> {
        Some(COMMAND)
    }

    fn show(&mut self, ui: &mut egui::Ui, _stack: &DialogStack) -> Option<DialogResult<Vec<(String, String)>>> {
        // The pass edits these through the form's bindings; they go back on every path (a page turn
        // starts empty; the search text carries over).
        let mut state = std::mem::take(&mut self.state);
        let mut selected = std::mem::take(&mut self.selected);
        let busy = matches!(state.status, Status::Loading);
        let mut go: Option<u32> = None;
        let mut activate: Option<u64> = None;
        // Where the rows the list paints put their thumbnails: the painter runs only for visible
        // rows, so this is every thumbnail the browser shell has to draw this pass.
        let slots: RefCell<Vec<ThumbSlot>> = RefCell::new(Vec::new());
        let shown = FormDialog::new(tl!("From DaVinci"), Bind::bound(&mut state))
            .ok_label(tl!("Import"))
            .ok_enabled(!busy && !selected.items.is_empty())
            .ok_reason(tl!("Select an image to import"))
            .alt_resets(false)
            .shaped(|dialog| {
                dialog.id(dialog_id(COMMAND)).resizable(true).overlay(|overlay| {
                    // design: allow[literal-size/vec2](the gallery's opening and minimum sizes in points)
                    overlay.size(egui::vec2(860.0, 600.0)).min_size(egui::vec2(520.0, 340.0))
                })
            })
            .show(ui, |ui, _form, state| {
                match &state.status {
                    Status::Loading => {
                        Text::new(tl!("Loading generated images…")).show(ui);
                    }
                    Status::Failed(error) => {
                        Notice::new(Tone::Bad, error.clone()).layout(NoticeLayout::Inline).show(ui);
                    }
                    Status::Ready => {
                        if state.page.assets.is_empty() {
                            Text::new(tl!("No generated images on this page.")).show(ui);
                        }
                    }
                }
                // The search narrows the page shown: the platform's listing has no name query.
                TextField::search(tl!("Search images"), Bind::bound(&mut state.query)).id_salt("davinci-search").show(ui);
                let matching = matching(&state.query, &state.page.assets);
                if matches!(state.status, Status::Ready) && !state.page.assets.is_empty() && matching.is_empty() {
                    Text::new(tl!("No generated images on this page match the search.")).show(ui);
                }
                let assets = Assets { page: &state.page.assets, shown: &matching };
                let slots = &slots;
                let list = List::<u64>::new(tl!("Generated images"))
                    .select(SelectMode::Multi)
                    .selection(Bind::bound(&mut selected))
                    .max_rows(PAGE_SIZE as u16)
                    .show_items(ui, &assets, &mut |key, _| {
                        let asset = assets.page.iter().find(|a| a.id == *key);
                        let title = asset.map_or_else(|| key.to_string(), |a| a.title.clone());
                        let created = asset.map(|a| a.created.clone()).unwrap_or_default();
                        let url = asset.map(|a| a.url.clone()).unwrap_or_default();
                        let row = ListRow::new(title).thumb(ThumbSize::Large, move |cx, rect| {
                            if !url.is_empty() {
                                slots.borrow_mut().push(ThumbSlot::new(url, rect, cx.painter.clip_rect()));
                            }
                        });
                        if created.is_empty() { row } else { row.trailing(created) }
                    });
                // A double-click, or Enter on the list, imports the row it is on.
                for event in list.events {
                    if let CollectionEvent::Activate(key) = event {
                        activate = Some(key);
                    }
                }
                Row::new().show(ui, |ui, _| {
                    let current = state.page.current.max(1);
                    if Button::new(tl!("Previous")).enabled(!busy && current > 1).show(ui).clicked() {
                        go = Some(current - 1);
                    }
                    if Button::new(tl!("Next")).enabled(!busy && state.page.pages > current).show(ui).clicked() {
                        go = Some(current + 1);
                    }
                    if state.page.pages > 0 {
                        Text::new(format!("{current}/{}", state.page.pages)).show(ui);
                    }
                    if Button::new(tl!("Refresh")).enabled(!busy).show(ui).clicked() {
                        go = Some(current);
                    }
                });
                true
            });
        // The form's accepted value is the state as it stands; a cancelled one changes nothing.
        let answer = shown.accepted.as_ref().map(|accepted| picks(accepted, &selected));
        state.slots = slots.into_inner();
        if let Some(page) = go {
            // A thumbnail's `<img>` keeps its URL: the shell keeps the elements by URL across pages.
            state = State { status: Status::Loading, requested: Some(page), query: state.query, ..State::default() };
            selected = Selection::default();
        }
        self.state = state;
        self.selected = selected;
        if let Some(key) = activate {
            self.selected = Selection::single(key);
            if let Some(asset) = self.state.page.assets.iter().find(|a| a.id == key) {
                return Some(DialogResult::Ok(vec![(asset.title.clone(), asset.url.clone())]));
            }
        }
        match answer {
            Some(picks) if !picks.is_empty() => Some(DialogResult::Ok(picks)),
            Some(_) => Some(DialogResult::Cancel),
            None => shown.closed.map(|_| DialogResult::Cancel),
        }
    }

    fn confirm(&mut self, _ctx: &egui::Context) -> Option<Vec<(String, String)>> {
        let picks = picks(&self.state, &self.selected);
        (!picks.is_empty()).then_some(picks)
    }

    fn json_fields(&self) -> Option<Value> {
        Some(json!({
            "page": self.state.page.current,
            "pages": self.state.page.pages,
            "status": match &self.state.status {
                Status::Loading => "loading",
                Status::Ready => "ready",
                Status::Failed(_) => "failed",
            },
            "assets": self.state.page.assets.iter().map(|a| json!({"id": a.id, "title": a.title, "url": a.url, "imageCode": a.mediaCode, "created": a.created})).collect::<Vec<_>>(),
            "shown": matching(&self.state.query, &self.state.page.assets).iter().filter_map(|at| self.state.page.assets.get(*at).map(|a| a.id)).collect::<Vec<_>>(),
            "query": self.state.query,
            "selected": self.selected.items,
        }))
    }

    /// `page` opens another page's listing; `query` narrows the rows by title; `selected` picks the
    /// rows Import acts on.
    fn set_json_field(&mut self, ctx: &egui::Context, field: &str, value: Value) -> Result<(), String> {
        match field {
            "page" => {
                let page = value
                    .as_u64()
                    .and_then(|n| u32::try_from(n).ok())
                    .filter(|n| *n > 0)
                    .ok_or_else(|| format!("field `page` takes a page number from 1, got {value}"))?;
                let query = std::mem::take(&mut self.state.query);
                self.state = State { status: Status::Loading, requested: Some(page), query, ..State::default() };
                self.selected = Selection::default();
            }
            "query" => {
                self.state.query = value.as_str().ok_or_else(|| format!("field `query` takes a string, got {value}"))?.to_owned();
            }
            "selected" => {
                let ids: Vec<u64> = value
                    .as_array()
                    .and_then(|list| list.iter().map(Value::as_u64).collect())
                    .ok_or_else(|| format!("field `selected` takes a list of asset ids, got {value}"))?;
                // Ids the page does not hold cannot be picked, as the list could not select them.
                let items: Vec<u64> = self.state.page.assets.iter().map(|a| a.id).filter(|id| ids.contains(id)).collect();
                self.selected = Selection::new(items, None, None);
            }
            other => return Err(format!("the From DaVinci dialog has no field `{other}`")),
        }
        ctx.request_repaint();
        Ok(())
    }
}

/// What the desktop (and automation) answers the menu item with.
pub fn missing_platform() -> &'static str {
    "From DaVinci reads the generated images of the host platform, which only the browser build has"
}

/// The picked rows as (document name, download URL), in the list's order. Only rows the search
/// shows are picked: a row the user cannot see is not imported.
fn picks(state: &State, selected: &Selection<u64>) -> Vec<(String, String)> {
    matching(&state.query, &state.page.assets)
        .iter()
        .filter_map(|at| state.page.assets.get(*at))
        .filter(|a| selected.items.contains(&a.id))
        .map(|a| (a.title.clone(), download_url(&a.mediaCode)))
        .collect()
}

/// Whether this build carries the platform API.
fn platform_available(app: &PhotocraftApp) -> bool {
    #[cfg(target_arch = "wasm32")]
    {
        app.services.platform_api.is_some()
    }
    #[cfg(not(target_arch = "wasm32"))]
    {
        let _ = app;
        false
    }
}

/// Opens the gallery and asks for its first page. `Err` when this build has no platform API.
pub fn open(app: &mut PhotocraftApp) -> Result<DialogId, String> {
    if !platform_available(app) {
        return Err(missing_platform().to_owned());
    }
    Ok(app.framework.dialogs.open(DaVinciImport { state: State { requested: Some(1), ..State::default() }, selected: Selection::default() }))
}

/// The requests in flight and what they brought back.
#[derive(Default)]
pub struct Shelf {
    /// The listing pages in flight, with the page each asks for.
    listings: Vec<(u32, Receiver<Result<Vec<u8>, String>>)>,
    /// The listing page being fetched, so one request goes out at a time.
    listing_waiting: Option<u32>,
    /// Images being fetched for import, by the document's name.
    imports: Vec<(String, Receiver<Result<Vec<u8>, String>>)>,
    /// Failures to report as notices.
    pub errors: Vec<String>,
}

/// The desktop has no platform API, so nothing is ever in flight there.
impl Shelf {
    /// Whether anything is waiting on the platform, for the caller's repaint scheduling.
    pub fn busy(&self) -> bool {
        self.listing_waiting.is_some() || !self.imports.is_empty()
    }
}

/// Starts one platform request; `None` when no API is installed.
#[cfg(target_arch = "wasm32")]
fn request(app: &mut PhotocraftApp, url: String, body: Option<String>) -> Option<Receiver<Result<Vec<u8>, String>>> {
    if app.services.platform_api.is_none() {
        return None;
    }
    // Built before the API is borrowed for the call: the reply carries the context to wake.
    let (reply, rx) = crate::PlatformApiReply::new(app.ctx().clone());
    let api = app.services.platform_api.as_mut()?;
    api(crate::PlatformRequest { url, body }, reply);
    Some(rx)
}

#[cfg(not(target_arch = "wasm32"))]
fn request(_app: &mut PhotocraftApp, _url: String, _body: Option<String>) -> Option<Receiver<Result<Vec<u8>, String>>> {
    None
}

/// The result pump: starts the dialog's requests, answers its page and opens the imported images.
/// (The thumbnails' positions are the dialog's own state, which the browser shell reads through
/// [`PhotocraftApp::image_overlays`](crate::PhotocraftApp::image_overlays) after the pass.)
pub(crate) fn take(app: &mut PhotocraftApp, ctx: &egui::Context) {
    // An import the dialog finished: fetch each picked image; the inbox opens it as a document.
    if let Some(DialogResult::Ok(picks)) = app.framework.dialogs.take::<DaVinciImport>() {
        for (name, url) in picks {
            match request(app, url.clone(), None) {
                Some(rx) => app.davinci.imports.push((name, rx)),
                None => app.davinci.errors.push(format!("{name}: {}", missing_platform())),
            }
        }
        ctx.request_repaint();
    }

    // The page the dialog asked for.
    let asked = app.framework.dialogs.get_mut::<DaVinciImport>().and_then(|d| d.state.requested.take());
    if let Some(page) = asked
        && app.davinci.listing_waiting.is_none()
    {
        app.davinci.listing_waiting = Some(page);
        // A bare path: the reverse proxy picks the backend from the call's `X-Platform-Env`
        // header, which the web shell set from the page's `env` field.
        match request(app, LIST_PATH.to_owned(), Some(body(page))) {
            Some(rx) => app.davinci.listings.push((page, rx)),
            None => {
                app.davinci.listing_waiting = None;
                if let Some(dialog) = app.framework.dialogs.get_mut::<DaVinciImport>() {
                    dialog.state.status = Status::Failed(missing_platform().to_owned());
                }
            }
        }
    }

    // The answers that arrived since the last pass.
    let mut listings = Vec::new();
    app.davinci.listings.retain(|(page, rx)| match rx.try_recv() {
        Ok(answer) => {
            listings.push((*page, answer));
            false
        }
        Err(TryRecvError::Empty) => true,
        Err(TryRecvError::Disconnected) => {
            listings.push((*page, Err("the platform request was dropped".to_owned())));
            false
        }
    });
    for (_page, answer) in listings {
        app.davinci.listing_waiting = None;
        let parsed = answer.and_then(|bytes| parse_page(&bytes));
        if let Some(dialog) = app.framework.dialogs.get_mut::<DaVinciImport>() {
            match parsed {
                // The page the platform answered with is the one it lists: a page past the end
                // answers with its last page, which is what the dialog shows and pages from.
                Ok(listing) => {
                    dialog.state.page = listing;
                    dialog.state.status = Status::Ready;
                    dialog.selected = Selection::default();
                    // The rows are new: the thumbnails' positions are, too, on the next pass.
                    dialog.state.slots.clear();
                }
                Err(error) => {
                    dialog.state.status = Status::Failed(error);
                    dialog.state.slots.clear();
                }
            }
        }
    }

    let mut arrived_imports = Vec::new();
    app.davinci.imports.retain(|(name, rx)| match rx.try_recv() {
        Ok(answer) => {
            arrived_imports.push((name.clone(), answer));
            false
        }
        Err(TryRecvError::Empty) => true,
        Err(TryRecvError::Disconnected) => false,
    });
    for (name, answer) in arrived_imports {
        match answer {
            Ok(bytes) => {
                // Each imported image becomes a layer on the current document: one layer per
                // image, queued like files dropped on the canvas (`Services::place_inbox`).
                // With no document open, the first image opens as a document instead.
                if let Some(doc) = app.session.active() {
                    if let Some(queue) = app.services.place_inbox.as_ref() {
                        queue
                            .lock()
                            .unwrap_or_else(std::sync::PoisonError::into_inner)
                            .push((doc.doc.id, name.clone(), bytes));
                    } else {
                        app.davinci.errors.push(format!("{name}: this build cannot place a layer"));
                    }
                } else if let Some(inbox) = app.services.inbox.as_ref() {
                    inbox.lock()
                        .unwrap_or_else(std::sync::PoisonError::into_inner)
                        .push((name.clone(), bytes));
                } else {
                    app.davinci.errors.push(format!("{name}: this build cannot open a document"));
                }
            }
            Err(error) => app.davinci.errors.push(format!("{name}: {error}")),
        }
    }

    for error in std::mem::take(&mut app.davinci.errors) {
        crate::notices::error(app, error);
    }
    if app.davinci.busy() {
        ctx.request_repaint_after(std::time::Duration::from_millis(50));
    }
}

#[cfg(test)]
#[path = "davinci_import_tests.rs"]
mod tests;

//! Image Editor in the browser.
//!
//! Runs the same [`photocraft_ui_egui::PhotocraftApp`] as the desktop app through eframe's web
//! runner (wgpu: WebGPU where available, WebGL2 otherwise). Build with `trunk build --release`
//! from this directory; see `docs/development.md` ("Web build").
//!
//! Differences from the desktop app:
//! - no TCP control server (browsers can't listen on sockets);
//! - file pickers return browser file contents asynchronously through `Services::file_dialog`;
//!   this includes File → Open and commands such as Place Embedded;
//! - saving/exporting triggers a browser download;
//! - dropped files are read asynchronously by `web::WebShell` and delivered through `Services::inbox`.
//!
//! URL query flags: `?cpu` forces the CPU canvas path (same as `PHOTOCRAFT_CPU_CANVAS=1`);
//! `?webgl` forces the WebGL2 backend instead of WebGPU; `?free-mb=N` pretends only N MiB can be
//! allocated, so the memory gates and the low-memory warning can be seen without gigabytes of
//! images (diagnostics only). `?env=dev|sit|uat|prd` and `?access_token=...` are the host
//! platform's fields: the page reads them, falling back to the platform's `localStorage` for the
//! token, and the web shell carries `env` on every API call as the `X-Platform-Env` header, which
//! the reverse proxy reads to pick the backend. `?imageCode=...` downloads that image with
//! `GET /api/aidraw/downloadImg?imageCode=...` at startup and opens it on the canvas.

#![deny(clippy::unwrap_used, clippy::expect_used, clippy::panic, clippy::unimplemented, clippy::todo, clippy::unreachable)]

#[cfg(any(target_arch = "wasm32", test))]
mod diagnostics;

#[cfg(any(target_arch = "wasm32", test))]
mod preset_bridge;

#[cfg(target_arch = "wasm32")]
mod indexed_presets;

#[cfg(target_arch = "wasm32")]
mod web;

#[cfg(target_arch = "wasm32")]
fn main() {
    web::start();
}

/// The platform API backend a page URL's `env` field selects: `dev`, `sit`, `uat` or `prd`.
/// `None` when the field is missing or names no backend; the reverse proxy then uses `prd`.
#[cfg(any(target_arch = "wasm32", test))]
fn platform_env(field: Option<&str>) -> Option<&'static str> {
    match field.map(|f| f.trim().to_ascii_lowercase()).as_deref() {
        Some("dev") => Some("dev"),
        Some("sit") => Some("sit"),
        Some("uat") => Some("uat"),
        Some("prd") => Some("prd"),
        _ => None,
    }
}

/// Local-storage token keys in preference order when several exist, normalised to lowercase
/// letters and digits (`access_token`, `accessToken` and `access-token` all name `accesstoken`).
#[cfg(any(target_arch = "wasm32", test))]
const STORAGE_TOKEN_KEYS: [&str; 3] = ["accesstoken", "authorization", "token"];

/// How deep a stored JSON value is searched for a token before giving up.
#[cfg(any(target_arch = "wasm32", test))]
const MAX_TOKEN_JSON_DEPTH: u8 = 16;

/// A storage key reduced to lowercase ASCII letters and digits, so separator and case variants of
/// a token key compare equal.
#[cfg(any(target_arch = "wasm32", test))]
fn normalized_storage_key(key: &str) -> String {
    key.trim().chars().filter(|c| c.is_ascii_alphanumeric()).map(|c| c.to_ascii_lowercase()).collect()
}

/// What a JSON field name means: `Some(true)` for an access-token field, `Some(false)` for the
/// generic `token` field (accepted only in auth-related entries), `None` for anything else.
#[cfg(any(target_arch = "wasm32", test))]
fn token_field(key: &str) -> Option<bool> {
    match normalized_storage_key(key).as_str() {
        "accesstoken" | "authorization" => Some(true),
        "token" => Some(false),
        _ => None,
    }
}

/// A key naming a different credential must never be read as the bearer access token.
#[cfg(any(target_arch = "wasm32", test))]
fn is_non_access_token_key(key: &str) -> bool {
    let lower = key.to_ascii_lowercase();
    ["refresh", "csrf", "xsrf"].iter().any(|part| lower.contains(part))
}

/// A token value stripped of surrounding whitespace, quotes and an optional `Bearer ` scheme.
/// `None` when no token is left.
#[cfg(any(target_arch = "wasm32", test))]
pub(crate) fn normalize_access_token(raw: &str) -> Option<String> {
    let mut token = raw.trim().trim_matches(|c| c == '"' || c == '\'').trim();
    if let Some((scheme, rest)) = token.split_once(|c: char| c.is_whitespace())
        && scheme.eq_ignore_ascii_case("bearer")
    {
        token = rest.trim().trim_matches(|c| c == '"' || c == '\'').trim();
    }
    (!token.is_empty()).then(|| token.to_owned())
}

/// Reads a token from one stored value: a plain token, a JSON string, or a JSON object/array
/// holding it in a recognised field (including nested state).
#[cfg(any(target_arch = "wasm32", test))]
fn token_from_storage_value(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    let looks_json = trimmed.starts_with('{') || trimmed.starts_with('[') || trimmed.starts_with('"');
    if looks_json && let Ok(value) = serde_json::from_str::<serde_json::Value>(trimmed) {
        return token_from_json(&value, 0, true);
    }
    normalize_access_token(trimmed)
}

/// Finds a token in a JSON value. Explicit access-token fields win over nested containers; the
/// generic `token` field is read only when `allow_generic` is set.
#[cfg(any(target_arch = "wasm32", test))]
fn token_from_json(value: &serde_json::Value, depth: u8, allow_generic: bool) -> Option<String> {
    if depth > MAX_TOKEN_JSON_DEPTH {
        return None;
    }
    match value {
        serde_json::Value::String(text) => {
            let trimmed = text.trim();
            if trimmed.starts_with('{') || trimmed.starts_with('[') {
                let nested = serde_json::from_str::<serde_json::Value>(trimmed).ok()?;
                token_from_json(&nested, depth + 1, allow_generic)
            } else {
                normalize_access_token(trimmed)
            }
        }
        serde_json::Value::Object(map) => {
            for (key, found) in map {
                if is_non_access_token_key(key) || token_field(key) != Some(true) {
                    continue;
                }
                if let Some(token) = token_from_json(found, depth + 1, allow_generic) {
                    return Some(token);
                }
            }
            if allow_generic {
                for (key, found) in map {
                    if is_non_access_token_key(key) || token_field(key) != Some(false) {
                        continue;
                    }
                    if let Some(token) = token_from_json(found, depth + 1, allow_generic) {
                        return Some(token);
                    }
                }
            }
            for (key, found) in map {
                if is_non_access_token_key(key) {
                    continue;
                }
                if matches!(found, serde_json::Value::Object(_) | serde_json::Value::Array(_))
                    && let Some(token) = token_from_json(found, depth + 1, allow_generic)
                {
                    return Some(token);
                }
            }
            None
        }
        serde_json::Value::Array(items) => items.iter().find_map(|item| token_from_json(item, depth + 1, allow_generic)),
        _ => None,
    }
}

/// The bearer token in localStorage: exact token keys first, then token-named keys, then
/// auth-related JSON entries, then any other JSON entry naming an explicit access-token field.
/// Entries the editor itself owns are ignored.
#[cfg(any(target_arch = "wasm32", test))]
pub(crate) fn access_token_from_storage(entries: &[(String, String)]) -> Option<String> {
    for wanted in STORAGE_TOKEN_KEYS {
        for (key, raw) in entries {
            if normalized_storage_key(key) == wanted
                && let Some(token) = token_from_storage_value(raw)
            {
                return Some(token);
            }
        }
    }
    for (key, raw) in entries {
        if !is_non_access_token_key(key)
            && normalized_storage_key(key).ends_with("token")
            && let Some(token) = token_from_storage_value(raw)
        {
            return Some(token);
        }
    }
    for (key, raw) in entries {
        if key.starts_with("image-editor.") || is_non_access_token_key(key) {
            continue;
        }
        let lower = key.to_ascii_lowercase();
        let auth_related = ["token", "auth", "user", "login", "session", "account", "credential"].iter().any(|part| lower.contains(part));
        let trimmed = raw.trim();
        if auth_related
            && (trimmed.starts_with('{') || trimmed.starts_with('['))
            && let Ok(value) = serde_json::from_str::<serde_json::Value>(trimmed)
            && let Some(token) = token_from_json(&value, 0, true)
        {
            return Some(token);
        }
    }
    for (key, raw) in entries {
        if key.starts_with("image-editor.") {
            continue;
        }
        let trimmed = raw.trim();
        if !(trimmed.starts_with('{') || trimmed.starts_with('[')) {
            continue;
        }
        if let Ok(value) = serde_json::from_str::<serde_json::Value>(trimmed)
            && let Some(token) = token_from_json(&value, 0, false)
        {
            return Some(token);
        }
    }
    None
}

/// A safe document name for an image downloaded from the page URL's `imageCode` field: ASCII
/// letters, digits, `-` and `_` are kept, the rest dropped, and the name is never empty.
#[cfg(any(target_arch = "wasm32", test))]
fn startup_image_name(image_code: &str) -> String {
    let name: String = image_code.chars().filter(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_')).take(80).collect();
    if name.is_empty() { "image".to_owned() } else { name }
}

/// A platform image URL as a path on this site's own origin. The interface returns absolute URLs
/// on the platform's APIM host (`https://<host>/medagen/<tenant>/api/…`, or `/mediagen/…` for
/// brand assets), which sends no CORS headers, so a fetch of the absolute URL cannot read the
/// bytes. The `/medagen/<tenant>/` or `/mediagen/<tenant>/` prefix is dropped and the `/api/…`
/// part is requested on this site's origin instead, which the reverse proxy forwards; the query
/// string, if any, travels with the path. `None` for a URL that is already a path on this origin
/// or has no such shape.
#[cfg(any(target_arch = "wasm32", test))]
fn media_path(url: &str) -> Option<String> {
    let rest = url.strip_prefix("https://").or_else(|| url.strip_prefix("http://")).or_else(|| url.strip_prefix("//"))?;
    let path = &rest[rest.find('/')?..];
    let after = path.strip_prefix("/medagen/").or_else(|| path.strip_prefix("/mediagen/"))?;
    let mut segments = after.splitn(2, '/');
    let _tenant = segments.next().filter(|t| !t.is_empty())?;
    let api = segments.next()?;
    (api.starts_with("api/")).then(|| format!("/{api}"))
}

#[cfg(not(target_arch = "wasm32"))]
fn main() {
    eprintln!("image-editor-web only runs in the browser: build it with `trunk build --release` in apps/photocraft-web");
}

#[cfg(test)]
mod tests {
    use crate::{access_token_from_storage, media_path, normalize_access_token, platform_env, startup_image_name};

    fn entry(key: &str, value: &str) -> (String, String) {
        (key.to_owned(), value.to_owned())
    }

    /// Token text from a URL field or storage value loses surrounding whitespace, quotes and an
    /// optional Bearer scheme, while an empty value never becomes a token.
    #[test]
    fn a_token_value_is_normalized_before_it_is_sent() {
        assert_eq!(normalize_access_token("  abc.def  ").as_deref(), Some("abc.def"));
        assert_eq!(normalize_access_token("\"abc.def\"").as_deref(), Some("abc.def"));
        assert_eq!(normalize_access_token("Bearer abc.def").as_deref(), Some("abc.def"));
        assert_eq!(normalize_access_token("\"bearer   abc.def\"").as_deref(), Some("abc.def"));
        assert_eq!(normalize_access_token("   "), None);
        assert_eq!(normalize_access_token("\"\""), None);
    }

    /// The host platform stores its login token in localStorage under `accessToken` (or a
    /// separator variant), and it wins over a generic `token` key.
    #[test]
    fn the_platform_access_token_is_read_from_local_storage() {
        let entries = vec![
            entry("image-editor.preferences", r#"{"token":"wrong"}"#),
            entry("token", "generic-token"),
            entry("accessToken", "\"Bearer stored-token\""),
        ];
        assert_eq!(access_token_from_storage(&entries).as_deref(), Some("stored-token"));
    }

    /// Some platform builds keep the token nested in their user/auth state object; the reader
    /// finds it there too, including explicit access-token fields in otherwise opaque JSON state.
    #[test]
    fn a_nested_platform_token_is_found() {
        let user_state = vec![entry("userInfo", r#"{"name":"Ada","data":{"accessToken":"nested-token"}}"#)];
        assert_eq!(access_token_from_storage(&user_state).as_deref(), Some("nested-token"));

        let persist_state = vec![entry("persist:root", r#"{"state":{"auth":{"access_token":"persisted-token"}}}"#)];
        assert_eq!(access_token_from_storage(&persist_state).as_deref(), Some("persisted-token"));
    }

    /// Refresh/CSRF tokens, ordinary user fields and the editor's own data are not bearer tokens.
    #[test]
    fn unrelated_storage_values_are_not_read_as_the_access_token() {
        for entries in [
            Vec::new(),
            vec![entry("userName", "Ada")],
            vec![entry("refresh_token", "refresh-value")],
            vec![entry("authState", r#"{"refresh_token":"refresh-value","csrfToken":"csrf-value"}"#)],
            vec![entry("access_token", "   ")],
            vec![entry("image-editor.preferences", r#"{"access_token":"editor-data"}"#)],
        ] {
            assert_eq!(access_token_from_storage(&entries), None, "{entries:?}");
        }
    }

    /// The page URL's `env` field names the platform API backend. Anything else is no choice:
    /// the reverse proxy keeps its `prd` default, so a stray value never switches environments.
    #[test]
    fn the_page_env_field_selects_a_known_backend() {
        for env in ["dev", "sit", "uat", "prd"] {
            assert_eq!(platform_env(Some(env)), Some(env));
        }
        assert_eq!(platform_env(Some(" DEV ")), Some("dev"), "trimmed and case-insensitive");
        for other in ["", "  ", "production", "prd2", "dev;prd"] {
            assert_eq!(platform_env(Some(other)), None, "{other:?} names no backend");
        }
        assert_eq!(platform_env(None), None);
    }

    /// A page opened with `?imageCode=…` names the downloaded document after that code without
    /// letting URL text become a path-like document name.
    #[test]
    fn a_page_image_code_names_the_document_safely() {
        assert_eq!(startup_image_name("img-28757"), "img-28757");
        assert_eq!(startup_image_name("../../etc/passwd"), "etcpasswd", "path characters are dropped");
        assert_eq!(startup_image_name("  "), "image", "an empty code still names the document");
        assert_eq!(startup_image_name(&"a".repeat(200)).len(), 80, "a long code is capped");
    }

    /// A generated image's absolute URL points at the platform's APIM host, which a fetch cannot
    /// read (no CORS). Its `/medagen/<tenant>/api/…` prefix is dropped and the `/api/…` part is
    /// requested on the site's own origin instead, which the reverse proxy forwards; a URL that
    /// is already a path on this origin is left alone.
    #[test]
    fn a_media_url_is_requested_from_its_own_origin_path() {
        let platform = "https://medagen-u-apim.aiaazure.biz/medagen/u/api/media/resources/1";
        assert_eq!(media_path(platform).as_deref(), Some("/api/media/resources/1"), "the /medagen/<tenant>/ prefix is dropped");
        assert_eq!(
            media_path("https://media.example/medagen/u/api/a.png?w=160").as_deref(),
            Some("/api/a.png?w=160"),
            "the query string travels with the path"
        );
        assert_eq!(media_path("https://apim.example/medagen/dev/api/x/1").as_deref(), Some("/api/x/1"), "another tenant's prefix is dropped too");
        assert_eq!(
            media_path("https://aiacopilot-s-apim.example/mediagen/s/api/media/resources/1?sv=1").as_deref(),
            Some("/api/media/resources/1?sv=1"),
            "brand-asset media paths use the /mediagen/ prefix and keep their query"
        );
        assert_eq!(media_path("https://example.invalid/other/1.png"), None, "no /medagen/<tenant>/api/ shape");
        assert_eq!(media_path("https://example.invalid"), None, "no path at all");
        assert_eq!(media_path("/api/media/resources/1"), None, "already on this origin");
    }

    /// A WebAssembly module that never downloads (or doesn't match the page) runs no Rust, so the
    /// page itself replaces the endless "Loading" with what may have gone wrong and a way to
    /// retry, without a hand-written script.
    #[test]
    fn loading_page_offers_a_reload_when_startup_stalls() {
        let html = include_str!("../index.html");
        let (_, hint) = html.split_once("<p id=\"image_editor_stalled\">").expect("stalled-startup hint in the loading element");
        assert!(hint.contains("failed to") && hint.contains("<a href=\"\">Reload</a>"), "{hint}");
        assert!(html.contains("animation: image-editor-stalled"), "the hint appears after a delay");
        assert!(!html.contains("<script"), "trunk injects the generated loader; the page has no script of its own");
    }

    /// A module that traps (an allocation it could not satisfy, or a panic) leaves the last frame
    /// on screen. The page already holds the message, hidden, with a way to reload; Rust only
    /// reveals it and fills in the detail line, so it works even when Rust can no longer build text.
    #[test]
    fn the_page_holds_a_hidden_stopped_message_with_a_reload_link() {
        let html = include_str!("../index.html");
        let (_, element) = html.split_once("<div id=\"image_editor_stopped\"").expect("a stopped-message element");
        let (element, _) = element.split_once("</div>").expect("the element is closed");
        assert!(element.trim_start().starts_with("hidden"), "hidden until a trap: {element}");
        assert!(element.contains("role=\"alert\""), "{element}");
        assert!(element.contains("<a href=\"\">Reload</a>"), "{element}");
        assert!(element.contains("can't be recovered"), "says what is lost: {element}");
        assert!(element.contains("id=\"image_editor_stopped_detail\""), "a line for the cause: {element}");
        assert!(html.contains("#image_editor_stopped[hidden]"), "display: flex must not defeat the hidden attribute");
        assert!(html.contains("pointer-events: auto"), "the link works over the canvas");
        assert!(!html.contains("<script"), "still no script of its own");
    }
}

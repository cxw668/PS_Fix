//! External-link dispatch shared by the remaining platform integrations.

use serde_json::{Value, json};

use crate::PhotocraftApp;

/// Help-menu link commands. This distribution provides no project or community links.
pub const COMMANDS: &[(&str, &str)] = &[];

pub fn url_for(id: &str) -> Option<&'static str> {
    #[cfg(target_arch = "wasm32")]
    return None;

    static URLS: std::sync::OnceLock<std::collections::HashMap<&'static str, &'static str>> = std::sync::OnceLock::new();
    URLS.get_or_init(|| {
        let mut urls = std::collections::HashMap::new();
        for &(id, url) in COMMANDS {
            urls.entry(id).or_insert(url);
        }
        urls
    })
    .get(id)
    .copied()
}

/// Whether external links (GitHub, website, Discord, etc.) are shown on this build.
/// Web builds suppress them.
pub fn external_links_enabled() -> bool {
    #[cfg(target_arch = "wasm32")]
    return false;
    #[cfg(not(target_arch = "wasm32"))]
    return true;
}

/// Open `url` in the system browser (a new tab on the web) and note it in the status bar. Prefers
/// the platform `open_url` service (reliable on Windows/macOS/Linux); falls back to `ctx.open_url`.
/// On web builds, external links are not opened.
pub fn open(app: &mut PhotocraftApp, ctx: &egui::Context, url: &str) -> Value {
    #[cfg(target_arch = "wasm32")]
    let _ = (app, ctx, url);
    #[cfg(target_arch = "wasm32")]
    return json!({"url": url});

    let opened = app.services.open_url.as_ref().map(|f| f(url).is_ok()).unwrap_or(false);
    if !opened {
        ctx.open_url(egui::OpenUrl::new_tab(url));
    }
    let template = "Opened {url}";
    app.ui.status = crate::i18n::fmt(tl!(template), &[("url", url)]);
    json!({"url": url})
}

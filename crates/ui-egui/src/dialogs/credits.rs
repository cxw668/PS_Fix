//! The About and System Info dialogs.

use craft::ui::dialog::DialogId;
use craft::ui::patterns::form_dialogs::{AboutTab, HostedReport};

use crate::PhotocraftApp;

/// Opens a version-only About dialog without external links or contributor profiles.
pub fn open_about(app: &mut PhotocraftApp, _tab: AboutTab) -> DialogId {
    let name = crate::os_window::name_for(crate::os_window::identity());
    let summary = format!("{name} {}", photocraft_engine::build_info::VERSION);
    let description = tl!("A browser-based image editor.").to_string();
    app.framework.dialogs.open(HostedReport::new(name, summary, vec![description]))
}

/// Opens Help › System Info: the version line as the summary, the platform and graphics facts as lines.
pub fn open_system_info(app: &mut PhotocraftApp) -> DialogId {
    let mut lines = crate::gpu_status::system_info_ui(app);
    let summary = if lines.is_empty() { String::new() } else { lines.remove(0) };
    app.framework.dialogs.open(HostedReport::new(tl!("System Info"), summary, lines))
}

/// The result pump (a `TAKERS` row): copies System Info.
pub(crate) fn take(app: &mut PhotocraftApp, ctx: &egui::Context) {
    if app.framework.dialogs.get_mut::<HostedReport>().and_then(HostedReport::take_copied).is_some() {
        ctx.copy_text(crate::gpu_status::system_info(app).join("\n"));
    }
}

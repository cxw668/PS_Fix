//! File ▸ Import ▸ From DaVinci…: the host platform's generated images and brand assets, opened
//! as documents.
//!
//! Two tabs share the gallery. **Generated** lists `POST /api/generated` (`generatedType: "IMAGE"`,
//! newest first). **Brand Assets** lists `POST /api/config/posterMaterial/page`. Both ask for
//! page 1 with `pageSize` 999, so the whole listing arrives in one request and the gallery does
//! not page through results. Both calls go to the site's own origin as bare paths with no query
//! field: the reverse proxy picks the backend host from the call's `X-Platform-Env` header, which
//! the web shell sets from the page URL's `env` field (`dev`, `sit`, `uat` or `prd`). The page's
//! `access_token` (from its URL, or the host platform's `localStorage`) travels as
//! `Authorization: Bearer …`.
//!
//! Only the browser build can do this: the platform API and the token come from the page and its
//! storage. On the desktop the menu item reports that instead of opening an empty gallery.
//!
//! The search narrows the current tab's listing by title or prompt.
//!
//! The dialog owns the listing it shows, the rows the user picked and where it drew each visible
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

use std::cell::RefCell;
use std::sync::mpsc::{Receiver, TryRecvError};

use craft::behavior::Selection;
use craft::theme::variant::Tone;
use craft::ui::buttons::Button;
use craft::ui::choice::Segmented;
use craft::ui::contract::{Bind, Entry, Props as _, Show as _, ShowContainer as _};
use craft::ui::dialog::{DialogId, DialogResult, DialogStack, StackDialog, dialog_id};
use craft::ui::display::Text;
use craft::ui::layout_components::Row;
use craft::ui::notices::{Notice, NoticeLayout};
use craft::ui::patterns::form_dialogs::FormDialog;
use craft::ui::text::TextField;
use serde_json::{Value, json};

use crate::PhotocraftApp;
use crate::theme::Tokens;

/// The command the menu item runs.
pub const COMMAND: &str = "file.import.fromDaVinci";

/// The platform's generated-assets listing, on the site's own origin.
pub const LIST_PATH: &str = "/api/generated";

/// The platform's brand-assets listing, on the site's own origin.
pub const BRAND_LIST_PATH: &str = "/api/config/posterMaterial/page";

/// How many assets the gallery asks the platform's page API for in its single listing request,
/// large enough to return the whole listing without paging.
pub const PAGE_SIZE: u32 = 999;

/// The side of a grid item's square thumbnail, in points.
const GRID_THUMB_SIDE: f32 = 140.0;
/// The gap between grid cells and between rows.
const GRID_GAP: f32 = 12.0;
/// The height of the grid's scroll view.
const GRID_MAX_HEIGHT: f32 = 400.0;
/// The one-line prompt above a thumbnail.
const GRID_PROMPT_HEIGHT: f32 = 18.0;
/// The height of a grid item's quick-import button.
const GRID_QUICK_HEIGHT: f32 = 24.0;
/// The space between a cell's parts.
const GRID_CELL_GAP: f32 = 4.0;
/// The border around a square thumbnail, kept outside the DOM image so selection shows.
const GRID_BORDER: f32 = 2.0;

/// The gallery's tabs.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Tab {
    /// Generated images (`POST /api/generated`).
    #[default]
    Generated,
    /// Brand assets (`POST /api/config/posterMaterial/page`).
    BrandAssets,
}

impl Tab {
    /// The tab's machine name, as the dialog's `tab` field reads and writes it.
    pub fn key(self) -> &'static str {
        match self {
            Tab::Generated => "generated",
            Tab::BrandAssets => "brandAssets",
        }
    }

    /// The tab named by a `tab` field value.
    fn from_key(key: &str) -> Option<Self> {
        match key.trim().to_ascii_lowercase().as_str() {
            "generated" => Some(Tab::Generated),
            "brandassets" | "brand_assets" | "brand-assets" | "brand" => Some(Tab::BrandAssets),
            _ => None,
        }
    }

    /// The listing path the tab reads.
    pub fn list_path(self) -> &'static str {
        match self {
            Tab::Generated => LIST_PATH,
            Tab::BrandAssets => BRAND_LIST_PATH,
        }
    }

    /// The request body asking for this tab's listing.
    pub fn body(self) -> String {
        match self {
            Tab::Generated => body(),
            Tab::BrandAssets => brand_body(),
        }
    }

    /// Reads a listing answer for this tab.
    pub fn parse_page(self, bytes: &[u8]) -> Result<AssetPage, String> {
        parse_page_for(self, bytes)
    }
}

/// One generated image or brand asset as the list shows it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Asset {
    /// The record's id.
    pub id: u64,
    /// The document's name: the record's title/material name, else a fallback with the id.
    pub title: String,
    /// The one-line prompt above the thumbnail: the generated record's `prompt` (else its title),
    /// or a brand asset's material name.
    pub prompt: String,
    /// The image's URL (an absolute URL on the platform's media host): the thumbnail's `src`.
    pub url: String,
    /// The code the download interface fetches the image with: for a generated image the record's
    /// `mediaCode`, for a brand asset its `materialCode` (the download interface expects the value
    /// as `imageCode` in the query):
    /// `GET /api/aidraw/downloadImg?imageCode=…` on the site's own origin.
    pub mediaCode: String,
    /// When it was created, as the platform wrote it (`gmtCreated`).
    pub created: String,
}

/// One listing answer: the assets the platform returned.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct AssetPage {
    pub assets: Vec<Asset>,
}

/// The request body for the generated listing: one large page, newest first, images only.
pub fn body() -> String {
    json!({
        "pageNum": 1,
        "pageSize": PAGE_SIZE,
        "sortedByCreatedTimeDesc": true,
        "generatedType": "IMAGE",
    })
    .to_string()
}

/// The request body for the brand-assets listing: one large page.
pub fn brand_body() -> String {
    json!({
        "currentPage": 1,
        "pageSize": PAGE_SIZE,
    })
    .to_string()
}

/// The import's request for one asset: `GET /api/aidraw/downloadImg?imageCode=<code>` on the
/// site's own origin, carrying its `imageCode` query, which the reverse proxy forwards like the
/// listing's call.
pub fn download_url(image_code: &str) -> String {
    format!("/api/aidraw/downloadImg?imageCode={image_code}")
}

/// Reads the generated listing from the platform's answer:
/// `{"code":"0","message":"Success","result":{"records":[…]}}`.
///
/// A `code` other than `"0"` is the platform's refusal and reports its `message`. An answer with
/// no `result.records` list is broken, not empty: it is an error, so an unusable answer never
/// reads as "nothing was generated". A record without an `imageUrl` or an `imageCode` is left
/// out (there is nothing to show, or nothing to import), which is a fact about that record, not
/// a broken answer.
pub fn parse_page(bytes: &[u8]) -> Result<AssetPage, String> {
    parse_page_for(Tab::Generated, bytes)
}

/// Reads the brand-assets listing from the platform's answer. The page API answers with either a
/// `result` holding `records` or a single material record as `result` itself
/// (`{"code":"0","result":{"materialName":…,"materialCode":…,"imageUrl":…}}`). The answer may be
/// XML (`<ResultInfo><code>0</code>…`) instead of JSON; it is read as JSON.
pub fn parse_brand_page(bytes: &[u8]) -> Result<AssetPage, String> {
    parse_page_for(Tab::BrandAssets, bytes)
}

/// The platform answer as JSON: JSON as sent, or an XML body converted element by element as a
/// fallback. A body that is neither is an error, not an empty gallery.
fn parse_answer(bytes: &[u8]) -> Result<Value, String> {
    match serde_json::from_slice(bytes) {
        Ok(value) => Ok(value),
        Err(json_error) => {
            let text = std::str::from_utf8(bytes).map_err(|_| format!("the platform answer is not JSON: {json_error}"))?;
            let xml = text.trim_start_matches('\u{feff}').trim_start();
            if !xml.starts_with('<') {
                return Err(format!("the platform answer is not JSON: {json_error}"));
            }
            xml_to_json(xml).map_err(|xml_error| format!("the platform answer is neither JSON ({json_error}) nor XML ({xml_error})"))
        }
    }
}

/// An XML answer as JSON: each element becomes an object of its child elements, repeated sibling
/// tags form an array (repeated `<records>` are the records list), and a leaf element's trimmed
/// text is a string. The root element's value is the answer itself, without a root wrapper.
/// Some XML serializers wrap the repeated records in an outer `<records>` element, which leaves
/// `result.records.records` as the array; [`records_of`] reads both shapes.
fn xml_to_json(xml: &str) -> Result<Value, String> {
    let document = roxmltree::Document::parse(xml).map_err(|error| error.to_string())?;
    Ok(element_to_json(document.root_element()))
}

fn element_to_json(element: roxmltree::Node<'_, '_>) -> Value {
    let mut grouped: Vec<(String, Vec<Value>)> = Vec::new();
    for child in element.children().filter(|child| child.is_element()) {
        let name = child.tag_name().name().to_owned();
        let value = element_to_json(child);
        if let Some((_, values)) = grouped.iter_mut().find(|(tag, _)| *tag == name) {
            values.push(value);
        } else {
            grouped.push((name, vec![value]));
        }
    }
    if grouped.is_empty() {
        let text: String = element.children().filter(|child| child.is_text()).filter_map(|child| child.text()).collect();
        let text = text.trim();
        return if text.is_empty() { Value::Array(Vec::new()) } else { Value::String(text.to_owned()) };
    }
    let mut object = serde_json::Map::new();
    for (name, mut values) in grouped {
        let value = if values.len() == 1 { values.remove(0) } else { Value::Array(values) };
        object.insert(name, value);
    }
    Value::Object(object)
}

const RECORD_KEYS: [&str; 6] = ["records", "list", "rows", "content", "items", "data"];

/// The records array in a page object: directly under one of [`RECORD_KEYS`], or one level down
/// when an XML serializer wrapped the repeated `<records>` in a same-named container
/// (`result.records.records`).
fn records_of(map: &serde_json::Map<String, Value>) -> Option<&Vec<Value>> {
    RECORD_KEYS.iter().find_map(|key| map.get(*key).and_then(Value::as_array)).or_else(|| {
        RECORD_KEYS.iter().find_map(|key| {
            let wrapper = map.get(*key)?.as_object()?;
            RECORD_KEYS.iter().find_map(|inner| wrapper.get(*inner).and_then(Value::as_array))
        })
    })
}

fn parse_page_for(tab: Tab, bytes: &[u8]) -> Result<AssetPage, String> {
    let value = parse_answer(bytes)?;
    let code = value.get("code");
    let accepted = code.is_some_and(|c| c.as_str() == Some("0") || c.as_u64() == Some(0));
    if !accepted {
        let code = code.map(|c| c.as_str().map_or_else(|| c.to_string(), str::to_owned)).unwrap_or_default();
        let message = value.get("message").and_then(Value::as_str).filter(|m| !m.is_empty()).unwrap_or("no message");
        return Err(format!("the platform refused the request ({code}): {message}"));
    }
    let result = value.get("result").filter(|r| r.is_object() || r.is_array()).ok_or("the platform answer has no `result`")?;
    let records: &[Value] = match result {
        Value::Array(items) => items.as_slice(),
        Value::Object(map) => {
            let single = match tab {
                Tab::Generated => asset_of(result).is_some(),
                Tab::BrandAssets => brand_asset_of(result).is_some(),
            };
            if single {
                std::slice::from_ref(result)
            } else if let Some(records) = records_of(map) {
                records.as_slice()
            } else {
                return Err("the platform answer has no `result.records` list".into());
            }
        }
        _ => return Err("the platform answer has no `result.records` list".into()),
    };
    let assets = records
        .iter()
        .filter_map(|record| match tab {
            Tab::Generated => asset_of(record),
            Tab::BrandAssets => brand_asset_of(record),
        })
        .collect();
    Ok(AssetPage { assets })
}

/// One record as a generated asset, from the fields the gallery uses.
/// The platform returns the code as `mediaCode`, but the download interface expects `imageCode`.
fn asset_of(record: &Value) -> Option<Asset> {
    let url = record.get("imageUrl").and_then(Value::as_str).map(str::trim).filter(|u| !u.is_empty())?;
    let image_code = record.get("mediaCode").and_then(Value::as_str).map(str::trim).filter(|c| !c.is_empty())?;
    let id = record.get("id").and_then(Value::as_u64).unwrap_or_default();
    let title = record.get("title").and_then(Value::as_str).map(str::trim).filter(|t| !t.is_empty()).map_or_else(|| format!("Generated {id}"), str::to_owned);
    let prompt = record.get("prompt").and_then(Value::as_str).map(str::trim).filter(|p| !p.is_empty()).unwrap_or(title.as_str()).to_owned();
    let created = record.get("gmtCreated").and_then(Value::as_str).unwrap_or_default().to_owned();
    Some(Asset { id, title, prompt, url: url.to_owned(), mediaCode: image_code.to_owned(), created })
}

/// One record as a brand asset: the thumbnail is `previewUrl` (else `imageUrl`), the title is
/// `materialName` (else `imageName`), and the import code is `materialCode`. The download
/// interface still receives it as its existing `imageCode` value, unchanged.
fn brand_asset_of(record: &Value) -> Option<Asset> {
    let preview = record.get("previewUrl").and_then(Value::as_str).map(str::trim).filter(|u| !u.is_empty());
    let image = record.get("imageUrl").and_then(Value::as_str).map(str::trim).filter(|u| !u.is_empty());
    let url = preview.or(image)?;
    let code = record.get("materialCode").and_then(Value::as_str).map(str::trim).filter(|c| !c.is_empty())?;
    let id = record_id(record, code);
    let title = record
        .get("materialName")
        .or_else(|| record.get("imageName"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|t| !t.is_empty())
        .map_or_else(|| format!("Brand Asset {id}"), str::to_owned);
    let created = record.get("gmtCreated").and_then(Value::as_str).unwrap_or_default().to_owned();
    let prompt = title.clone();
    Some(Asset { id, title, prompt, url: url.to_owned(), mediaCode: code.to_owned(), created })
}

/// A record's numeric id, or a stable fallback derived from its code when the id is absent.
fn record_id(record: &Value, code: &str) -> u64 {
    if let Some(id) = record.get("id") {
        if let Some(id) = id.as_u64() {
            return id;
        }
        if let Some(id) = id.as_str().and_then(|id| id.trim().parse().ok()) {
            return id;
        }
    }
    code.bytes().fold(0xcbf2_9ce4_8422_2325, |hash, byte| (hash ^ u64::from(byte)).wrapping_mul(0x0000_0100_0000_01b3))
}

/// One visible thumbnail's position on screen, in egui points in screen coordinates.
///
/// The browser shell places a DOM `<img>` at `rect`, clipped to `clip` (the list's scroll area),
/// so the picture the platform serves shows without a fetch the media host would have to allow
/// through CORS.
#[derive(Clone, Debug, PartialEq)]
pub struct ThumbSlot {
    /// The image's URL, as the platform gave it; the `<img>`'s `src`.
    pub url: String,
    /// The thumbnail's rect: `[min.x, min.y, max.x, max.y]`.
    pub rect: [f32; 4],
    /// The visible part of that rect (`[min.x, min.y, max.x, max.y]`), the list's clip.
    pub clip: [f32; 4],
}

/// The full prompt shown while a grid item is hovered. The browser shell draws it as a DOM
/// element above the thumbnail `<img>` elements, which would otherwise cover an egui tooltip.
#[derive(Clone, Debug, PartialEq)]
pub struct PromptCard {
    /// The asset's full prompt.
    pub text: String,
    /// The pointer position in egui points in screen coordinates.
    pub pointer: [f32; 2],
    /// Card background, border and text colours from the theme, as RGB.
    pub background: [u8; 3],
    pub border: [u8; 3],
    pub color: [u8; 3],
}

fn rgb(color: egui::Color32) -> [u8; 3] {
    let [r, g, b, _] = color.to_array();
    [r, g, b]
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

/// Whether `asset` matches `query` by its title or its prompt.
pub fn asset_matches(query: &str, asset: &Asset) -> bool {
    matches(query, &asset.title) || matches(query, &asset.prompt)
}

/// The indices of `assets` whose title or prompt matches `query`, in the listing's order.
pub fn matching(query: &str, assets: &[Asset]) -> Vec<usize> {
    assets.iter().enumerate().filter(|(_, asset)| asset_matches(query, asset)).map(|(at, _)| at).collect()
}

/// How the dialog's last request went.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum Status {
    /// No listing has arrived yet.
    #[default]
    Loading,
    /// The listing shown is the platform's.
    Ready,
    /// The request failed; the text is shown and reported.
    Failed(String),
}

/// One tab's listing and search.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct TabState {
    pub page: AssetPage,
    pub status: Status,
    /// The search field: a fuzzy match on titles and prompts over the tab's listing.
    pub query: String,
    /// Whether the tab's listing has been requested.
    started: bool,
}

impl TabState {
    fn ensure_started(&mut self) {
        if !self.started {
            self.started = true;
            self.status = Status::Loading;
        }
    }

    /// The rows to show: the listing when not searching, else its matching assets.
    pub fn visible(&self) -> Vec<Asset> {
        if self.query.trim().is_empty() {
            return self.page.assets.clone();
        }
        self.page.assets.iter().filter(|asset| asset_matches(&self.query, asset)).cloned().collect()
    }
}

/// The rows a tab shows for its current search.
pub fn visible_assets(tab: &TabState) -> Vec<Asset> {
    tab.visible()
}

/// What one opening of the gallery shows.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct State {
    pub tab: Tab,
    pub generated: TabState,
    pub brand: TabState,
    /// Where the rows' visible thumbnails are, for the browser shell's DOM layer (see
    /// [`PhotocraftApp::image_overlays`]).
    pub slots: Vec<ThumbSlot>,
    /// The prompt card for the hovered grid item, for the browser shell to draw above the DOM
    /// thumbnails.
    pub prompt_card: Option<PromptCard>,
}

impl State {
    /// The tab on screen.
    pub fn active(&self) -> &TabState {
        self.tab_state(self.tab)
    }

    /// The tab on screen, mutably.
    pub fn active_mut(&mut self) -> &mut TabState {
        self.tab_state_mut(self.tab)
    }

    fn tab_state(&self, tab: Tab) -> &TabState {
        match tab {
            Tab::Generated => &self.generated,
            Tab::BrandAssets => &self.brand,
        }
    }

    fn tab_state_mut(&mut self, tab: Tab) -> &mut TabState {
        match tab {
            Tab::Generated => &mut self.generated,
            Tab::BrandAssets => &mut self.brand,
        }
    }

    /// Switches tabs: starts the newly shown tab if it never loaded, and drops the old tab's
    /// drawn thumbnails.
    fn switch_tab(&mut self, tab: Tab) -> bool {
        if self.tab == tab {
            return false;
        }
        self.tab = tab;
        self.slots.clear();
        self.active_mut().ensure_started();
        true
    }
}

fn tab_label(tab: Tab) -> &'static str {
    match tab {
        Tab::Generated => tl!("Generated"),
        Tab::BrandAssets => tl!("Brand Assets"),
    }
}

fn search_label(tab: Tab) -> &'static str {
    match tab {
        Tab::Generated => tl!("Search images"),
        Tab::BrandAssets => tl!("Search brand assets"),
    }
}

fn loading_text(tab: Tab) -> &'static str {
    match tab {
        Tab::Generated => tl!("Loading generated images…"),
        Tab::BrandAssets => tl!("Loading brand assets…"),
    }
}

fn empty_text(tab: Tab) -> &'static str {
    match tab {
        Tab::Generated => tl!("No generated images returned."),
        Tab::BrandAssets => tl!("No brand assets returned."),
    }
}

fn no_match_text(tab: Tab) -> &'static str {
    match tab {
        Tab::Generated => tl!("No generated images match the search."),
        Tab::BrandAssets => tl!("No brand assets match the search."),
    }
}

/// The gallery grid: rows of square thumbnails, each with its one-line prompt above and a
/// quick-import button below. Double-clicking a thumbnail or pressing its button sets `activate`
/// to that asset's key.
fn asset_grid(
    ui: &mut egui::Ui,
    assets: &[Asset],
    selected: &mut Selection<u64>,
    slots: &RefCell<Vec<ThumbSlot>>,
    activate: &mut Option<u64>,
    card: &mut Option<PromptCard>,
) {
    let tokens = Tokens::get(ui.ctx());
    egui::ScrollArea::vertical().max_height(GRID_MAX_HEIGHT).auto_shrink([false, true]).show(ui, |ui| {
        let available = ui.available_width().max(GRID_THUMB_SIDE);
        let columns = (((available + GRID_GAP) / (GRID_THUMB_SIDE + GRID_GAP)).floor() as usize).clamp(1, 6);
        for row in assets.chunks(columns) {
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = GRID_GAP;
                for asset in row {
                    asset_cell(ui, asset, &tokens, selected, slots, activate, card);
                }
            });
            ui.add_space(GRID_GAP);
        }
    });
}

/// One grid item: its prompt on one line above a square thumbnail, with a quick-import button
/// under it. A click selects the item (Ctrl/Cmd or Shift toggles it); a double-click imports it.
fn asset_cell(
    ui: &mut egui::Ui,
    asset: &Asset,
    tokens: &Tokens,
    selected: &mut Selection<u64>,
    slots: &RefCell<Vec<ThumbSlot>>,
    activate: &mut Option<u64>,
    card: &mut Option<PromptCard>,
) {
    let cell_height = GRID_PROMPT_HEIGHT + GRID_CELL_GAP + GRID_THUMB_SIDE + GRID_CELL_GAP + GRID_QUICK_HEIGHT;
    ui.allocate_ui_with_layout(egui::vec2(GRID_THUMB_SIDE, cell_height), egui::Layout::top_down(egui::Align::Center), |ui| {
        ui.spacing_mut().item_spacing = egui::vec2(0.0, GRID_CELL_GAP);
        ui.set_width(GRID_THUMB_SIDE);
        // The prompt stays on one line, cut with an ellipsis above the square. Its full text is
        // shown by the shell's DOM prompt card, above the thumbnail images.
        let prompt_response = ui
            .allocate_ui_with_layout(egui::vec2(GRID_THUMB_SIDE, GRID_PROMPT_HEIGHT), egui::Layout::left_to_right(egui::Align::Center), |ui| {
                ui.set_width(GRID_THUMB_SIDE);
                let prompt = asset.prompt.as_str();
                ui.add(egui::Label::new(egui::RichText::new(prompt).size(12.0).color(tokens.text)).truncate().show_tooltip_when_elided(false))
            })
            .inner;
        // The square thumbnail is a button: the DOM layer draws the picture over it, inside the
        // border kept outside the slot.
        let (rect, response) = ui.allocate_exact_size(egui::vec2(GRID_THUMB_SIDE, GRID_THUMB_SIDE), egui::Sense::click());
        let is_selected = selected.items.contains(&asset.id);
        let enabled = ui.is_enabled();
        let hovered = response.hovered();
        response.widget_info(|| egui::WidgetInfo::selected(egui::Role::Button, enabled, is_selected, asset.prompt.as_str()));
        if ui.is_rect_visible(rect) {
            let focused = response.has_focus();
            let stroke_color = if is_selected || focused {
                tokens.accent
            } else if hovered {
                tokens.accent_border
            } else {
                tokens.field_border
            };
            let width = if is_selected || focused { 2.0 } else { 1.0 };
            let painter = ui.painter_at(rect);
            painter.rect(rect, tokens.radius_sm, tokens.field, egui::Stroke::new(width, stroke_color), egui::StrokeKind::Inside);
            if !asset.url.is_empty() {
                slots.borrow_mut().push(ThumbSlot::new(asset.url.clone(), rect.shrink(GRID_BORDER), ui.clip_rect()));
            }
        }
        if (hovered || prompt_response.hovered()) && !asset.prompt.is_empty() {
            if let Some(pointer) = ui.input(|i| i.pointer.hover_pos()) {
                *card = Some(PromptCard {
                    text: asset.prompt.clone(),
                    pointer: [pointer.x, pointer.y],
                    background: rgb(tokens.card),
                    border: rgb(tokens.card_border),
                    color: rgb(tokens.text),
                });
            }
        }
        if response.double_clicked() {
            *activate = Some(asset.id);
        } else if response.clicked() {
            let multi = ui.input(|i| i.modifiers.command || i.modifiers.shift);
            if multi {
                let mut items = selected.items.clone();
                if let Some(at) = items.iter().position(|item| *item == asset.id) {
                    items.remove(at);
                } else {
                    items.push(asset.id);
                }
                let lead = if items.contains(&asset.id) { Some(asset.id) } else { selected.lead.filter(|lead| *lead != asset.id) };
                *selected = Selection::new(items, lead, None);
            } else {
                *selected = Selection::single(asset.id);
            }
        }
        if quick_import_button(ui, tokens, &asset.prompt) {
            *activate = Some(asset.id);
        }
    });
}

/// The small Import button under a grid item.
fn quick_import_button(ui: &mut egui::Ui, tokens: &Tokens, prompt: &str) -> bool {
    let label = tl!("Import");
    let accessible = format!("{label} {prompt}");
    let (rect, response) = ui.allocate_exact_size(egui::vec2(GRID_THUMB_SIDE, GRID_QUICK_HEIGHT), egui::Sense::click());
    let enabled = ui.is_enabled();
    response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, enabled, &accessible));
    let fill = if response.is_pointer_button_down_on() {
        tokens.pressed
    } else if response.hovered() || response.has_focus() {
        tokens.hover
    } else {
        tokens.field
    };
    let stroke_color = if response.has_focus() { tokens.accent } else { tokens.field_border };
    let font = egui::TextStyle::Small.resolve(ui.style());
    let painter = ui.painter_at(rect);
    painter.rect(rect, tokens.radius_sm, fill, egui::Stroke::new(1.0, stroke_color), egui::StrokeKind::Inside);
    painter.text(rect.center(), egui::Align2::CENTER_CENTER, label, font, tokens.text);
    response.clicked()
}

/// The gallery dialog: one tab's listing and its search field.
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
        // The pass edits these through the form's bindings; they go back on every path (a refresh
        // starts empty; the search text carries over).
        let mut state = std::mem::take(&mut self.state);
        let mut selected = std::mem::take(&mut self.selected);
        let busy = matches!(state.active().status, Status::Loading);
        let mut refresh = false;
        let mut activate: Option<u64> = None;
        let mut previous_tab = state.tab;
        // Where the rows the list paints put their thumbnails: the painter runs only for visible
        // rows, so this is every thumbnail the browser shell has to draw this pass.
        let slots: RefCell<Vec<ThumbSlot>> = RefCell::new(Vec::new());
        let mut prompt_card: Option<PromptCard> = None;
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
                let tabs = [Entry::new(Tab::Generated, tab_label(Tab::Generated)), Entry::new(Tab::BrandAssets, tab_label(Tab::BrandAssets))];
                Segmented::new(tl!("Asset source"), Bind::bound(&mut state.tab), &tabs).show(ui);
                if state.tab != previous_tab {
                    previous_tab = state.tab;
                    state.slots.clear();
                    state.active_mut().ensure_started();
                    selected = Selection::default();
                }
                state.active_mut().ensure_started();
                let tab = state.tab;
                let tab_state = state.active_mut();
                match &tab_state.status {
                    Status::Loading => {
                        Text::new(loading_text(tab)).show(ui);
                    }
                    Status::Failed(error) => {
                        Notice::new(Tone::Bad, error.clone()).layout(NoticeLayout::Inline).show(ui);
                    }
                    Status::Ready => {
                        if tab_state.query.trim().is_empty() && tab_state.page.assets.is_empty() {
                            Text::new(empty_text(tab)).show(ui);
                        }
                    }
                }
                // Search narrows the tab's listing by title and prompt.
                TextField::search(search_label(tab), Bind::bound(&mut tab_state.query)).id_salt("davinci-search").show(ui);
                let searching = !tab_state.query.trim().is_empty();
                let visible = tab_state.visible();
                if matches!(tab_state.status, Status::Ready) && searching && visible.is_empty() {
                    Text::new(no_match_text(tab)).show(ui);
                }
                asset_grid(ui, &visible, &mut selected, &slots, &mut activate, &mut prompt_card);
                Row::new().show(ui, |ui, _| {
                    let busy = matches!(tab_state.status, Status::Loading);
                    if Button::new(tl!("Refresh")).enabled(!busy).show(ui).clicked() {
                        refresh = true;
                    }
                });
                true
            });
        // The form's accepted value is the state as it stands; a cancelled one changes nothing.
        let answer = shown.accepted.as_ref().map(|accepted| picks(accepted, &selected));
        state.slots = slots.into_inner();
        if refresh {
            let tab_state = state.active_mut();
            tab_state.page = AssetPage::default();
            tab_state.status = Status::Loading;
            tab_state.started = true;
            selected = Selection::default();
            state.slots.clear();
            prompt_card = None;
        }
        state.prompt_card = prompt_card;
        self.state = state;
        self.selected = selected;
        if let Some(key) = activate {
            self.selected = Selection::single(key);
            if let Some(asset) = visible_assets(self.state.active()).into_iter().find(|a| a.id == key) {
                let url = download_url(&asset.mediaCode);
                return Some(DialogResult::Ok(vec![(asset.title, url)]));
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
        let active = self.state.active();
        let visible = visible_assets(active);
        Some(json!({
            "tab": self.state.tab.key(),
            "status": match &active.status {
                Status::Loading => "loading",
                Status::Ready => "ready",
                Status::Failed(_) => "failed",
            },
            "assets": active.page.assets.iter().map(|a| json!({"id": a.id, "title": a.title, "prompt": a.prompt, "url": a.url, "imageCode": a.mediaCode, "created": a.created})).collect::<Vec<_>>(),
            "shown": visible.iter().map(|a| a.id).collect::<Vec<_>>(),
            "query": active.query,
            "selected": self.selected.items,
        }))
    }

    /// `tab` switches the source (`generated` or `brandAssets`); `query` narrows the tab's
    /// listing by title or prompt; `selected` picks the rows Import acts on.
    fn set_json_field(&mut self, ctx: &egui::Context, field: &str, value: Value) -> Result<(), String> {
        match field {
            "tab" => {
                let key = value.as_str().ok_or_else(|| format!("field `tab` takes a string, got {value}"))?;
                let tab = Tab::from_key(key).ok_or_else(|| format!("field `tab` takes `generated` or `brandAssets`, got {value}"))?;
                if self.state.switch_tab(tab) {
                    self.selected = Selection::default();
                }
            }
            "query" => {
                let query = value.as_str().ok_or_else(|| format!("field `query` takes a string, got {value}"))?.to_owned();
                self.state.active_mut().query = query;
            }
            "selected" => {
                let ids: Vec<u64> = value
                    .as_array()
                    .and_then(|list| list.iter().map(Value::as_u64).collect())
                    .ok_or_else(|| format!("field `selected` takes a list of asset ids, got {value}"))?;
                // Ids the tab does not show cannot be picked, as the list could not select them.
                let items: Vec<u64> = visible_assets(self.state.active()).iter().map(|a| a.id).filter(|id| ids.contains(id)).collect();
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
    "From DaVinci reads the generated images and brand assets of the host platform, which only the browser build has"
}

/// The picked rows as (document name, download URL), in the list's order. Only rows the search
/// shows are picked: a row the user cannot see is not imported.
fn picks(state: &State, selected: &Selection<u64>) -> Vec<(String, String)> {
    visible_assets(state.active())
        .into_iter()
        .filter(|asset| selected.items.contains(&asset.id))
        .map(|asset| {
            let url = download_url(&asset.mediaCode);
            (asset.title, url)
        })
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

/// Opens the gallery and asks for its listing. `Err` when this build has no platform API.
pub fn open(app: &mut PhotocraftApp) -> Result<DialogId, String> {
    if !platform_available(app) {
        return Err(missing_platform().to_owned());
    }
    let mut state = State::default();
    state.active_mut().ensure_started();
    Ok(app.framework.dialogs.open(DaVinciImport { state, selected: Selection::default() }))
}

/// The requests in flight and what they brought back.
#[derive(Default)]
pub struct Shelf {
    /// The listing requests in flight: tab and the answer.
    listings: Vec<(Tab, Receiver<Result<Vec<u8>, String>>)>,
    /// The tab whose listing is being fetched, so one request goes out at a time.
    listing_waiting: Option<Tab>,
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

    /// Whether picked images are downloading for import.
    pub fn importing(&self) -> bool {
        !self.imports.is_empty()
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

/// The result pump: starts the dialog's requests, answers its listing and opens the imported
/// images. (The thumbnails' positions are the dialog's own state, which the browser shell reads
/// through [`PhotocraftApp::image_overlays`](crate::PhotocraftApp::image_overlays) after the pass.)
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

    // The answers that arrived since the last pass.
    let mut listings = Vec::new();
    app.davinci.listings.retain(|(tab, rx)| match rx.try_recv() {
        Ok(answer) => {
            listings.push((*tab, answer));
            false
        }
        Err(TryRecvError::Empty) => true,
        Err(TryRecvError::Disconnected) => {
            listings.push((*tab, Err("the platform request was dropped".to_owned())));
            false
        }
    });
    for (tab, answer) in listings {
        app.davinci.listing_waiting = None;
        let parsed = answer.and_then(|bytes| tab.parse_page(&bytes));
        if let Some(dialog) = app.framework.dialogs.get_mut::<DaVinciImport>() {
            let active = dialog.state.tab == tab;
            match parsed {
                Ok(listing) => {
                    let tab_state = dialog.state.tab_state_mut(tab);
                    tab_state.started = true;
                    tab_state.page = listing;
                    tab_state.status = Status::Ready;
                    if active {
                        dialog.selected = Selection::default();
                        // The rows are new: the thumbnails' positions are, too, on the next pass.
                        dialog.state.slots.clear();
                    }
                }
                Err(error) => {
                    let tab_state = dialog.state.tab_state_mut(tab);
                    tab_state.page = AssetPage::default();
                    tab_state.status = Status::Failed(error);
                    if active {
                        dialog.selected = Selection::default();
                        dialog.state.slots.clear();
                    }
                }
            }
        }
    }

    // Start the next listing request: the active tab's when it is loading and no request is in
    // flight, else another loading tab so switching tabs still loads it.
    if app.davinci.listing_waiting.is_none() {
        let next = match app.framework.dialogs.get_mut::<DaVinciImport>() {
            Some(dialog) => {
                let loading = |tab: Tab, state: &State| {
                    let tab_state = state.tab_state(tab);
                    tab_state.started && matches!(tab_state.status, Status::Loading)
                };
                let active = dialog.state.tab;
                if loading(active, &dialog.state) {
                    Some(active)
                } else {
                    [Tab::Generated, Tab::BrandAssets].into_iter().find(|tab| loading(*tab, &dialog.state))
                }
            }
            None => None,
        };
        if let Some(tab) = next {
            app.davinci.listing_waiting = Some(tab);
            // A bare path: the reverse proxy picks the backend from the call's `X-Platform-Env`
            // header, which the web shell set from the page's `env` field.
            match request(app, tab.list_path().to_owned(), Some(tab.body())) {
                Some(rx) => app.davinci.listings.push((tab, rx)),
                None => {
                    app.davinci.listing_waiting = None;
                    if let Some(dialog) = app.framework.dialogs.get_mut::<DaVinciImport>() {
                        let tab_state = dialog.state.tab_state_mut(tab);
                        tab_state.page = AssetPage::default();
                        tab_state.status = Status::Failed(missing_platform().to_owned());
                    }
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

//! The parameter sheet: a picture of the design with its main dimensions pointed out, and a
//! field for each, for the parameters a person changes most. A sheet is a file beside the design
//! (`BRIMNES.sheet.json`: docs/book/src/guide/parameters.md, "A sheet"), written by hand or by an
//! agent, read again whenever it changes. A field edits its parameter through `parameters.change`,
//! so the design follows at once and each change is one undo step.

use std::collections::BTreeMap;
use std::io::Read;
use std::path::{Path, PathBuf};

use egui::{Align, Color32, Rect, RichText, Sense, pos2, vec2};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use solidcraft_theme::Tokens;

use crate::SolveApp;
use crate::ui_kit;
use crate::ui_kit::BackingTooltipExt as _;

pub const TITLE_KEY: &str = "ui.sheet.title";
/// The sheet's name: the design file's with `sheet.json` in place of its own extension.
const SHEET_EXT: &str = "sheet.json";
/// A sheet file at most this big.
const MAX_SHEET_BYTES: u64 = 256 << 10;
/// Items at most in a sheet: it is for the parameters a person changes most.
const MAX_ITEMS: usize = 200;
/// A picture is placed in a square of this many units, the kit's icon grid: an SVG is drawn in
/// it as it is, a raster picture fills it. `view_box` and the marks are in these units.
const GRID: f32 = 64.0;
/// The widest the picture is drawn.
const PICTURE_WIDTH: f32 = 360.0;

/// The sheet file: what the panel shows. Unknown keys are refused, so a typo says so.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
struct Sheet {
    /// A picture beside the sheet file: an SVG in the kit's icon subset (a 64-unit square,
    /// `currentColor` strokes) or a PNG, JPEG or WebP.
    #[serde(skip_serializing_if = "Option::is_none")]
    picture: Option<String>,
    /// The part of the picture square to show `[x, y, w, h]`, in units: the whole square unless given.
    #[serde(skip_serializing_if = "Option::is_none")]
    view_box: Option<[f32; 4]>,
    sections: Vec<Section>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
struct Section {
    title: String,
    items: Vec<Item>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
struct Item {
    /// The parameter's name, as the Parameters panel lists it.
    parameter: String,
    /// What the field says; the name unless given.
    #[serde(skip_serializing_if = "Option::is_none")]
    label: Option<String>,
    /// Where the parameter shows on the picture, in units of the picture square; no mark unless given.
    #[serde(skip_serializing_if = "Option::is_none")]
    at: Option<[f32; 2]>,
}

/// A field of the sheet: its section and its place there.
type Key = (usize, usize);

/// A mark on the picture: the field it points to, where, and its number.
struct Mark {
    key: Key,
    at: [f32; 2],
    number: usize,
}

#[derive(Clone, Debug, PartialEq)]
struct Parameter {
    name: String,
    expression: String,
    unit: String,
    read_only: bool,
}

enum Picture {
    /// An SVG registered with the kit's icon set under this name.
    Icon {
        name: String,
        view_box: [f32; 4],
    },
    Bitmap {
        texture: egui::TextureHandle,
        view_box: [f32; 4],
    },
}

impl Picture {
    fn view_box(&self) -> [f32; 4] {
        match self {
            Picture::Icon { view_box, .. } | Picture::Bitmap { view_box, .. } => *view_box,
        }
    }
}

/// The panel's state; the sheet and the parameters come from files and the engine.
#[derive(Default)]
pub struct SheetPanel {
    document: String,
    /// The sheet file as last read: its path and modification time.
    source: Option<(PathBuf, Option<std::time::SystemTime>)>,
    sheet: Option<Sheet>,
    picture: Option<Picture>,
    error: Option<String>,
    /// The field or mark that was under the pointer last frame, lit on both.
    hover: Option<Key>,
    /// The field a mark sends the pointer to.
    focus: Option<Key>,
    /// The design's parameters, with the design they were read from.
    parameters: Option<(crate::agent_chat::Revision, Vec<Parameter>)>,
    /// A field's text while it is edited.
    drafts: BTreeMap<Key, String>,
    /// What the engine refused, per field, with the text it refused.
    refused: BTreeMap<Key, (String, String)>,
}

/// The sheet file of a design file.
pub fn sheet_path(design: &str) -> PathBuf {
    Path::new(design).with_extension(SHEET_EXT)
}

/// Show the panel (View menu, `panel.open`): it stays until closed, as the layout remembers it.
pub fn open(app: &mut SolveApp) {
    app.preferences.sheet_open = true;
}

pub(crate) fn available(_app: &SolveApp) -> bool {
    true
}

fn read_sheet(path: &Path) -> Result<Sheet, String> {
    let mut bytes = Vec::new();
    std::fs::File::open(path).and_then(|f| f.take(MAX_SHEET_BYTES + 1).read_to_end(&mut bytes)).map_err(|e| e.to_string())?;
    if bytes.len() as u64 > MAX_SHEET_BYTES {
        return Err(format!("larger than {} KiB", MAX_SHEET_BYTES / 1024));
    }
    let sheet: Sheet = serde_json::from_slice(&bytes).map_err(|e| e.to_string())?;
    if sheet.sections.iter().map(|s| s.items.len()).sum::<usize>() > MAX_ITEMS {
        return Err(format!("more than {MAX_ITEMS} items"));
    }
    Ok(sheet)
}

/// The marks of a sheet, numbered as its fields are.
fn marks(sheet: &Sheet) -> Vec<Mark> {
    let mut number = 0;
    sheet
        .sections
        .iter()
        .enumerate()
        .flat_map(|(si, section)| {
            section.items.iter().enumerate().filter_map(move |(ii, item)| {
                let at = item.at?;
                if !at[0].is_finite() || !at[1].is_finite() {
                    return None;
                }
                number += 1;
                Some(Mark { key: (si, ii), at, number })
            })
        })
        .collect()
}

/// The number a field's mark carries, when it has one.
fn number_of(marks: &[Mark], key: Key) -> Option<usize> {
    marks.iter().find(|m| m.key == key).map(|m| m.number)
}

/// The parameters of the design, read again when the design is another one than they were read
/// from (every edit makes a new design; looking around makes none).
fn parameters(app: &mut SolveApp, d: &mut SheetPanel) -> Vec<Parameter> {
    if d.parameters.as_ref().is_none_or(|(revision, _)| !revision.is(&app.session.doc)) {
        let list = app
            .run("parameters.list", json!({"filter": "all"}))
            .ok()
            .and_then(|v| v.get("parameters").and_then(Value::as_array).cloned())
            .unwrap_or_default()
            .iter()
            .filter_map(|p| {
                Some(Parameter {
                    name: p.get("name")?.as_str()?.to_owned(),
                    expression: p.get("expression").and_then(Value::as_str).unwrap_or_default().to_owned(),
                    unit: p.get("unit").and_then(Value::as_str).unwrap_or_default().to_owned(),
                    read_only: p.get("read_only").and_then(Value::as_bool).unwrap_or(false),
                })
            })
            .collect();
        d.parameters = Some((crate::agent_chat::Revision::of(&app.session.doc), list));
    }
    d.parameters.as_ref().map(|(_, p)| p.clone()).unwrap_or_default()
}

/// A stable hash for a name: the icon set keeps names, the same picture keeps its own.
fn hash(bytes: &[u8]) -> u64 {
    let mut h: u64 = 0xcbf29ce484222325;
    for b in bytes {
        h ^= u64::from(*b);
        h = h.wrapping_mul(0x100000001b3);
    }
    h
}

fn load_picture(path: &Path, view_box: [f32; 4], ctx: &egui::Context) -> Result<Picture, String> {
    let ext = path.extension().and_then(|e| e.to_str()).unwrap_or_default().to_ascii_lowercase();
    let bytes = std::fs::read(path).map_err(|e| format!("{}: {e}", path.display()))?;
    match ext.as_str() {
        "svg" => {
            let src = String::from_utf8(bytes).map_err(|e| e.to_string())?;
            let name = format!("sheet-{:016x}", hash(src.as_bytes()));
            ui_kit::icons::add(&name, &src)?;
            Ok(Picture::Icon { name, view_box })
        }
        #[cfg(not(target_arch = "wasm32"))]
        "png" | "jpg" | "jpeg" | "webp" | "bmp" | "gif" => {
            let image = crate::agent_chat::decode_picture(&bytes).ok_or_else(|| tr!("ui.sheet.bad_picture").to_string())?;
            let texture = ctx.load_texture(format!("sheet-{:016x}", hash(&bytes)), image, egui::TextureOptions::LINEAR);
            Ok(Picture::Bitmap { texture, view_box })
        }
        _ => Err(tr!("ui.sheet.bad_picture").to_string()),
    }
}

/// Read the sheet again when its file changed, and drop it when the design changed.
fn sync(app: &mut SolveApp, d: &mut SheetPanel, ctx: &egui::Context) {
    if d.document != app.session.document_id {
        *d = SheetPanel { document: app.session.document_id.clone(), ..SheetPanel::default() };
    }
    let Some(design) = app.session.path.as_deref() else {
        if d.sheet.take().is_some() || d.picture.take().is_some() || d.error.take().is_some() || d.source.take().is_some() {
            d.drafts.clear();
        }
        return;
    };
    let path = sheet_path(design);
    let modified = std::fs::metadata(&path).and_then(|m| m.modified()).ok();
    if d.source.as_ref().is_some_and(|(p, m)| p == &path && m == &modified) {
        return;
    }
    d.source = Some((path.clone(), modified));
    d.drafts.clear();
    d.refused.clear();
    d.sheet = None;
    d.picture = None;
    d.error = None;
    let exists = std::fs::metadata(&path).is_ok();
    let Ok(sheet) = read_sheet(&path) else {
        if exists {
            // There is a file and it cannot be read: say so rather than offering to replace it.
            d.error = read_sheet(&path).err().map(|e| tr!("ui.sheet.bad", error = &e).to_string());
        }
        return;
    };
    let view_box = sheet.view_box.filter(|v| v.iter().all(|x| x.is_finite()) && v[2] > 0.0 && v[3] > 0.0).unwrap_or([0.0, 0.0, GRID, GRID]);
    d.picture = sheet
        .picture
        .as_deref()
        .map(|p| load_picture(&path.parent().unwrap_or(Path::new("")).join(p), view_box, ctx))
        .and_then(|loaded| loaded.inspect_err(|e| log::debug!("sheet picture: {e}")).ok());
    d.sheet = Some(sheet);
}

/// A field's new expression goes to its parameter; a refusal stays under the field.
fn commit(app: &mut SolveApp, d: &mut SheetPanel, key: Key, name: &str, text: &str) {
    match app.run("parameters.change", json!({"name": name, "expression": text.trim()})) {
        Ok(_) => {
            d.drafts.remove(&key);
            d.refused.remove(&key);
        }
        Err(e) => {
            d.refused.insert(key, (text.trim().to_owned(), e));
        }
    }
}

/// Write a first sheet for a design with none: its own parameters, favourites first, no picture.
fn create(app: &mut SolveApp, d: &mut SheetPanel) {
    let Some(design) = app.session.path.clone() else { return };
    let mut items: Vec<Item> =
        parameters(app, d).iter().filter(|p| !p.read_only).map(|p| Item { parameter: p.name.clone(), label: None, at: None }).collect();
    items.truncate(MAX_ITEMS);
    let sheet = Sheet { picture: None, view_box: None, sections: vec![Section { title: String::new(), items }] };
    let text = serde_json::to_string_pretty(&sheet).unwrap_or_default();
    let path = sheet_path(&design);
    if let Err(e) = solidcraft_engine::io::safe_write::write_atomic(&path, text.as_bytes(), false) {
        d.error = Some(tr!("ui.sheet.write_failed", error = &e.to_string()).to_string());
    }
    // Read again: the panel shows the new file, not its absence.
    d.source = None;
}

pub(crate) fn shared_content(app: &mut SolveApp, ui: &mut egui::Ui) {
    let mut d = app.sheet.take().unwrap_or_default();
    body(app, ui, &mut d);
    app.sheet = Some(d);
}

fn body(app: &mut SolveApp, ui: &mut egui::Ui, d: &mut SheetPanel) {
    sync(app, d, ui.ctx());
    let top = ui.cursor().top();
    let mut hovered: Option<Key> = None;
    let scroll = egui::ScrollArea::vertical().id_salt("sheet").auto_shrink([false, true]).show(ui, |ui| {
        if app.session.path.is_none() {
            ui_kit::text(ui, tr!("ui.sheet.unsaved"), ui_kit::Text::Hint("unsaved"));
            return;
        }
        if let Some(e) = d.error.clone() {
            ui_kit::text(ui, &e, ui_kit::Text::Error("error"));
        }
        let Some(sheet) = d.sheet.clone() else {
            empty(app, ui, d);
            return;
        };
        let marks = marks(&sheet);
        if let Some(picture) = d.picture.as_ref() {
            let view_box = picture.view_box();
            if let Some(clicked) = draw_picture(ui, d, &marks, view_box, &mut hovered) {
                d.focus = Some(clicked);
            }
        }
        let params = parameters(app, d);
        for (si, section) in sheet.sections.iter().enumerate() {
            if !section.title.trim().is_empty() {
                ui_kit::text(ui, &section.title, ui_kit::Text::Heading("title"));
            }
            for (ii, item) in section.items.iter().enumerate() {
                field(app, ui, d, (si, ii), item, params.iter().find(|p| p.name == item.parameter), number_of(&marks, (si, ii)), &mut hovered);
            }
        }
        ui_kit::text(ui, tr!("ui.sheet.hint"), ui_kit::Text::Hint("hint"));
    });
    // Over the panel and over nothing: nothing is lit; away from it, the last lit stays.
    if hovered.is_some() || ui.rect_contains_pointer(ui.max_rect()) {
        d.hover = hovered;
    }
    crate::panel_runtime::report_content_extent(ui, top, scroll.content_size.y, false);
}

/// The picture with a numbered mark where each marked parameter is. The mark under the pointer
/// is lit, as its field is; a click sends to the field.
fn draw_picture(ui: &mut egui::Ui, d: &SheetPanel, marks: &[Mark], view_box: [f32; 4], hovered: &mut Option<Key>) -> Option<Key> {
    let picture = d.picture.as_ref()?;
    let t = Tokens::get();
    let [x, y, w, h] = view_box;
    let scale = ui.available_width().clamp(1.0, PICTURE_WIDTH) / w;
    let (rect, _) = ui.allocate_exact_size(vec2(w * scale, h * scale), Sense::hover());
    solidcraft_ui_registry::publish_rect("sheet:picture", rect);
    let painter = ui.painter_at(rect);
    // The whole square, placed so that the part shown is `rect`.
    let full = Rect::from_min_size(pos2(rect.left() - x * scale, rect.top() - y * scale), vec2(GRID * scale, GRID * scale));
    match picture {
        Picture::Icon { name, .. } => ui_kit::icons::paint_ink(&painter, full, name, t.text),
        Picture::Bitmap { texture, .. } => {
            painter.image(texture.id(), full, Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0)), Color32::WHITE);
        }
    }
    let radius = (t.control_height * 0.46).max(6.0);
    let font = egui::FontId::proportional(t.font_small);
    let mut clicked = None;
    for mark in marks {
        let center = pos2(rect.left() + (mark.at[0] - x) * scale, rect.top() + (mark.at[1] - y) * scale);
        let response = ui.interact(
            Rect::from_center_size(center, vec2(2.0 * radius, 2.0 * radius)),
            ui.make_persistent_id(("sheet-mark", mark.key)),
            Sense::click(),
        );
        if response.hovered() {
            *hovered = Some(mark.key);
            ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
        }
        if response.clicked() {
            clicked = Some(mark.key);
        }
        solidcraft_ui_registry::publish_handle(&format!("sheet:mark:{}", mark.number), response.rect.center());
        let lit = d.hover == Some(mark.key) || *hovered == Some(mark.key);
        draw_mark(&painter, center, radius, mark.number, lit, font.clone());
    }
    clicked
}

/// A numbered disc: the accent when lit, the text colour otherwise, in a ring of the panel's fill.
fn draw_mark(painter: &egui::Painter, center: egui::Pos2, radius: f32, number: usize, lit: bool, font: egui::FontId) {
    let t = Tokens::get();
    let fill = if lit { t.accent } else { t.text.gamma_multiply(0.85) };
    painter.circle_filled(center, radius + 1.5, t.input_fill());
    painter.circle_filled(center, radius, fill);
    let on = if solidcraft_theme::contrast_ratio(t.on_accent, fill) >= 4.5 { t.on_accent } else { t.tab_on_fill_dark };
    painter.text(center, egui::Align2::CENTER_CENTER, number.to_string(), font, on);
}

fn empty(app: &mut SolveApp, ui: &mut egui::Ui, d: &mut SheetPanel) {
    ui_kit::text(ui, tr!("ui.sheet.none"), ui_kit::Text::Note("none"));
    if let Some(design) = app.session.path.as_deref() {
        ui_kit::text(ui, &tr!("ui.sheet.none_path", path = &sheet_path(design).display().to_string()), ui_kit::Text::Hint("path"));
    }
    let response = ui_kit::button(ui, tr!("ui.sheet.create"), ui_kit::Button::Normal);
    crate::panel_runtime::register_content_focus(ui.ctx(), &response);
    solidcraft_ui_registry::publish_handle("sheet:create", response.rect.center());
    if response.clicked() {
        create(app, d);
    }
}

/// One parameter: its mark's number, its label, a field with its expression, its unit; what the
/// engine refused stays under it until the text changes.
fn field(
    app: &mut SolveApp,
    ui: &mut egui::Ui,
    d: &mut SheetPanel,
    key: Key,
    item: &Item,
    parameter: Option<&Parameter>,
    number: Option<usize>,
    hovered: &mut Option<Key>,
) {
    let t = Tokens::get();
    let Some(parameter) = parameter else {
        ui.horizontal(|ui| {
            let centre = mark_centre(ui, number);
            draw_mark(ui.painter(), centre, mark_radius(number), number.unwrap_or(0), false, egui::FontId::proportional(t.font_small));
            ui_kit::text(ui, item.label.as_deref().unwrap_or(&item.parameter), ui_kit::Text::Cell);
            ui_kit::text(ui, &tr!("ui.sheet.no_parameter", name = &item.parameter), ui_kit::Text::Hint("missing"));
        });
        return;
    };
    let label = item.label.as_deref().filter(|l| !l.trim().is_empty()).unwrap_or(&item.parameter);
    // Enter commits while the field keeps the focus (the next value can be typed at once); leaving
    // it commits too.
    let mut commit_now = false;
    let response = ui
        .horizontal(|ui| {
            if let Some(number) = number {
                let centre = mark_centre(ui, Some(number));
                draw_mark(ui.painter(), centre, mark_radius(Some(number)), number, d.hover == Some(key), egui::FontId::proportional(t.font_small));
            }
            let name = ui
                .label(RichText::new(label).size(t.font_label).color(if parameter.read_only { t.text_dim } else { t.text }))
                .backing_on_hover_text(parameter.name.clone());
            if parameter.read_only {
                ui_kit::text(ui, &parameter.expression, ui_kit::Text::MonoInline);
                return name;
            }
            // The field edits its own text; it is kept while the field has the focus or differs from the design.
            let mut text = d.drafts.get(&key).cloned().unwrap_or_else(|| parameter.expression.clone());
            let invalid = d.refused.contains_key(&key);
            let response = ui_kit::cell_editor(ui, ui.make_persistent_id(("sheet", key.0, key.1)), &mut text, "", invalid).labelled_by(name.id);
            if response.has_focus() || text != parameter.expression {
                d.drafts.insert(key, text);
            } else {
                d.drafts.remove(&key);
            }
            if response.has_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter) && !i.modifiers.shift) {
                commit_now = true;
            }
            solidcraft_ui_registry::publish_handle(&format!("sheet:editor:{}", parameter.name), response.rect.center());
            response
        })
        .inner;
    if let Some(unit) = (!parameter.unit.is_empty()).then_some(parameter.unit.as_str()) {
        ui.label(RichText::new(unit).size(t.font_small).color(t.text_dim));
    }
    solidcraft_ui_registry::publish_rect(&format!("sheet:field:{}", parameter.name), response.rect);
    solidcraft_ui_registry::publish_handle(&format!("sheet:field:{}", parameter.name), response.rect.center());
    if d.focus == Some(key) {
        ui.scroll_to_rect(response.rect, Some(Align::Center));
        response.request_focus();
        d.focus = None;
    }
    if response.hovered() {
        *hovered = Some(key);
    }
    let lost = response.lost_focus();
    let draft = d.drafts.get(&key).cloned();
    // A refusal stays under the field until its text moves from what was refused.
    if d.refused.get(&key).is_some_and(|(refused, _)| draft.as_deref().is_some_and(|t| t.trim() != refused)) {
        d.refused.remove(&key);
    }
    match draft {
        Some(text) if (commit_now || lost) && text.trim() != parameter.expression.trim() => commit(app, d, key, &parameter.name, &text),
        // Left unchanged: the field shows the design's value again.
        Some(_) if lost && !commit_now => {
            d.drafts.remove(&key);
        }
        _ => {}
    }
    if let Some((_, e)) = d.refused.get(&key) {
        ui_kit::text(ui, e, ui_kit::Text::Error("refused"));
    }
}

fn mark_radius(number: Option<usize>) -> f32 {
    number.map(|_| Tokens::get().control_height * 0.42).unwrap_or(0.0)
}

/// Where a row's mark goes, in the space it reserves before the label.
fn mark_centre(ui: &mut egui::Ui, number: Option<usize>) -> egui::Pos2 {
    let Some(number) = number else { return ui.cursor().left_center() };
    let t = Tokens::get();
    let (rect, response) = ui.allocate_exact_size(vec2(t.control_height - t.space_4, t.control_height - t.space_4), Sense::hover());
    let _ = response.backing_on_hover_text(tr!("ui.sheet.mark", n = &number.to_string()));
    rect.center()
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use crate::scenario::Harness;

    /// A design with two parameters, saved at `dir/Plate.sc`, and its sheet beside it.
    fn design_with_sheet(dir: &std::path::Path, sheet: &str, picture: Option<&str>) -> Harness {
        let mut h = Harness::new();
        h.call("ui.resize", json!({"width": 1600.0, "height": 1000.0}));
        h.app.run("parameters.add", json!({"name": "W", "expression": "600 mm", "comment": "Width"})).unwrap();
        h.app.run("parameters.add", json!({"name": "H", "expression": "1900 mm"})).unwrap();
        std::fs::create_dir_all(dir).unwrap();
        h.app.session.path = Some(dir.join("Plate.sc").to_string_lossy().into_owned());
        std::fs::write(super::sheet_path(&dir.join("Plate.sc").to_string_lossy()), sheet).unwrap();
        if let Some(svg) = picture {
            std::fs::write(dir.join("p.svg"), svg).unwrap();
        }
        super::open(&mut h.app);
        h.frames(8);
        h
    }

    const SHEET: &str = r#"{"picture": "p.svg", "view_box": [8, 4, 48, 56], "sections": [
        {"title": "Cabinet", "items": [{"parameter": "W", "label": "Width", "at": [20, 6]}, {"parameter": "H", "label": "Height"}, {"parameter": "Nope"}]}
    ]}"#;
    const SVG: &str = r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 64 64"><title>Plate</title>
        <path d="M16 8L48 8L48 56L16 56Z" fill="none" stroke="currentColor" stroke-width="1.2" stroke-linejoin="round"/>
        </svg>"#;

    #[test]
    fn a_sheet_shows_its_parameters_with_a_mark_each_and_edits_them() {
        let dir = std::env::temp_dir().join(format!("sc-sheet-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let mut h = design_with_sheet(&dir, SHEET, Some(SVG));
        let sheet = h.app.sheet.as_ref().expect("the panel has state");
        assert!(sheet.sheet.is_some() && sheet.picture.is_some() && sheet.error.is_none(), "read: {:?}", sheet.error);
        let picture = solidcraft_ui_registry::rect_of("sheet:picture").expect("the picture is drawn");
        let field = solidcraft_ui_registry::rect_of("sheet:field:W").expect("the field is drawn");
        let mark = solidcraft_ui_registry::handle_at("sheet:mark:1").expect("one mark, for W");
        assert!(picture.height() / picture.width() > 1.1, "the view box is taller than wide (48 by 56): {picture:?}");
        assert!(solidcraft_ui_registry::handle_at("sheet:mark:2").is_none(), "H has no mark");
        assert!(solidcraft_ui_registry::rect_of("sheet:field:H").is_some() && solidcraft_ui_registry::rect_of("sheet:field:Nope").is_none());
        let _ = (field, mark);

        // A click on the mark goes to its field; a new value goes to the parameter.
        h.step(&json!({"click": {"handle": "sheet:mark:1"}})).unwrap();
        h.frames(3);
        h.step(&json!({"key": "A", "cmd": true})).unwrap();
        h.step(&json!({"text": "620 mm"})).unwrap();
        h.step(&json!({"key": "Enter"})).unwrap();
        h.frames(4);
        let w = |h: &mut Harness| {
            h.app.run("parameters.list", json!({"filter": "user"})).unwrap()["parameters"]
                .as_array()
                .unwrap()
                .iter()
                .find(|p| p["name"] == "W")
                .map(|p| p["expression"].as_str().unwrap().to_owned())
                .unwrap()
        };
        assert_eq!(w(&mut h), "620 mm", "the design follows the field");
        // A refused expression stays under the field, and the design keeps its value.
        h.step(&json!({"click": {"handle": "sheet:editor:W"}})).unwrap();
        h.frames(2);
        h.step(&json!({"key": "A", "cmd": true})).unwrap();
        h.step(&json!({"text": "wide"})).unwrap();
        h.frames(2);
        h.step(&json!({"key": "Enter"})).unwrap();
        h.frames(4);
        assert_eq!(w(&mut h), "620 mm", "nothing changed");
        assert_eq!(w(&mut h), "620 mm", "nothing changed");
        assert!(h.app.sheet.as_ref().is_some_and(|s| s.refused.contains_key(&(0, 0))), "the refusal is shown under the field");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn with_no_sheet_the_panel_offers_to_create_one() {
        let dir = std::env::temp_dir().join(format!("sc-sheet-none-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let mut h = design_with_sheet(&dir, "not json", None);
        assert!(h.app.sheet.as_ref().is_some_and(|s| s.error.is_some()), "a file that cannot be read says why");
        std::fs::remove_file(super::sheet_path(&dir.join("Plate.sc").to_string_lossy())).unwrap();
        h.frames(4);
        assert!(h.app.sheet.as_ref().is_some_and(|s| s.sheet.is_none() && s.error.is_none()));
        h.step(&json!({"click": {"handle": "sheet:create"}})).unwrap();
        h.frames(4);
        let written = std::fs::read_to_string(super::sheet_path(&dir.join("Plate.sc").to_string_lossy())).unwrap();
        assert!(written.contains("\"parameter\": \"W\"") && written.contains("\"parameter\": \"H\"") && !written.contains("\"at\""), "{written}");
        assert!(h.app.sheet.as_ref().is_some_and(|s| s.sheet.is_some()), "the new sheet is shown");
        assert!(solidcraft_ui_registry::rect_of("sheet:field:W").is_some());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn an_unsaved_design_has_no_sheet() {
        let mut h = Harness::new();
        h.call("ui.resize", json!({"width": 1600.0, "height": 1000.0}));
        super::open(&mut h.app);
        h.frames(6);
        assert!(h.app.sheet.as_ref().is_some_and(|s| s.sheet.is_none() && s.source.is_none()));
    }
}

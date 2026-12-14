//! Shared native UI primitives, icons and typography.
use eframe::egui::{self, Color32, FontId, RichText, Stroke, Vec2};

mod lucide;

/// Semantic colors shared by both native system appearances.
#[derive(Clone, Copy)]
pub struct Palette {
    pub ink: Color32,
    pub muted: Color32,
    pub sidebar: Color32,
    pub accent: Color32,
    pub on_accent: Color32,
    pub line: Color32,
    pub surface: Color32,
    pub base: Color32,
    pub selected: Color32,
    pub green: Color32,
    pub red: Color32,
    pub error_background: Color32,
    pub danger_fill: Color32,
    hover: Color32,
    hover_line: Color32,
}

impl Palette {
    fn for_theme(theme: egui::Theme) -> Self {
        if theme == egui::Theme::Dark {
            Self {
                ink: Color32::from_rgb(236, 238, 242),
                muted: Color32::from_rgb(163, 167, 176),
                sidebar: Color32::from_rgb(19, 20, 23),
                accent: Color32::from_rgb(236, 238, 242),
                on_accent: Color32::from_rgb(24, 25, 28),
                line: Color32::from_rgb(61, 64, 71),
                surface: Color32::from_rgb(30, 32, 36),
                base: Color32::from_rgb(24, 25, 28),
                selected: Color32::from_rgb(49, 52, 59),
                green: Color32::from_rgb(117, 202, 140),
                red: Color32::from_rgb(255, 146, 138),
                error_background: Color32::from_rgb(55, 30, 29),
                danger_fill: Color32::from_rgb(179, 38, 30),
                hover: Color32::from_rgb(40, 42, 48),
                hover_line: Color32::from_rgb(100, 104, 114),
            }
        } else {
            Self {
                ink: Color32::from_rgb(17, 17, 17),
                muted: Color32::from_rgb(104, 106, 111),
                sidebar: Color32::from_rgb(243, 244, 246),
                accent: Color32::from_rgb(17, 17, 17),
                on_accent: Color32::WHITE,
                line: Color32::from_rgb(226, 226, 227),
                surface: Color32::from_rgb(249, 249, 250),
                base: Color32::WHITE,
                selected: Color32::from_rgb(232, 235, 239),
                green: Color32::from_rgb(44, 122, 63),
                red: Color32::from_rgb(179, 38, 30),
                error_background: Color32::from_rgb(255, 243, 242),
                danger_fill: Color32::from_rgb(179, 38, 30),
                hover: Color32::from_rgb(243, 243, 243),
                hover_line: Color32::from_rgb(188, 188, 192),
            }
        }
    }
}

pub fn palette(ui: &egui::Ui) -> Palette {
    Palette::for_theme(egui::Theme::from_dark_mode(ui.visuals().dark_mode))
}

/// Label color for text on a filled control: white or near black, whichever reads better on `fill`.
pub fn on_fill(fill: Color32) -> Color32 {
    let (light, dark) = (Color32::WHITE, Color32::from_rgb(17, 17, 17));
    if contrast(light, fill) >= contrast(dark, fill) {
        light
    } else {
        dark
    }
}

fn luminance(color: Color32) -> f64 {
    let linear = |value: u8| {
        let s = f64::from(value) / 255.0;
        if s <= 0.04045 {
            s / 12.92
        } else {
            ((s + 0.055) / 1.055).powf(2.4)
        }
    };
    0.2126 * linear(color.r()) + 0.7152 * linear(color.g()) + 0.0722 * linear(color.b())
}

/// WCAG contrast ratio between two opaque colors.
fn contrast(a: Color32, b: Color32) -> f64 {
    let (a, b) = (luminance(a), luminance(b));
    (a.max(b) + 0.05) / (a.min(b) + 0.05)
}

/// Block input behind a dialog while preserving the workspace's painted colors.
pub fn disable_dialog_background(ui: &mut egui::Ui) {
    let opacity = ui.painter().opacity();
    ui.disable();
    ui.set_opacity(opacity);
}

#[derive(Clone, Copy)]
pub enum Icon {
    Build,
    Activity,
    Help,
    Home,
    Machine,
    Cloud,
    Containers,
    Settings,
    Image,
    Volume,
    Project,
    File,
    Network,
    Kubernetes,
    Search,
    Back,
    Forward,
    Up,
    Refresh,
    Copy,
}

/// Every icon is drawn at this size, centred in the space it is given.
pub const ICON_SIZE: f32 = 16.0;

/// Paints a Lucide icon, ICON_SIZE square with a 1.5 point stroke, at the centre of `rect`.
pub fn icon(painter: &egui::Painter, rect: egui::Rect, kind: Icon, color: Color32) {
    use lucide::*;
    let rect = egui::Rect::from_center_size(rect.center(), Vec2::splat(ICON_SIZE));
    let elements = match kind {
        Icon::Build => HAMMER,
        Icon::Activity => ACTIVITY,
        Icon::Help => CIRCLE_QUESTION_MARK,
        Icon::Home => HOUSE,
        Icon::Machine => SERVER,
        Icon::Cloud => CLOUD,
        Icon::Containers => CONTAINER,
        Icon::Settings => SETTINGS,
        Icon::Image => LAYERS,
        Icon::Volume => HARD_DRIVE,
        Icon::Project => FOLDER,
        Icon::File => FILE,
        Icon::Network => NETWORK,
        Icon::Kubernetes => SHIP_WHEEL,
        Icon::Search => SEARCH,
        Icon::Back => ARROW_LEFT,
        Icon::Forward => ARROW_RIGHT,
        Icon::Up => ARROW_UP,
        Icon::Refresh => REFRESH_CW,
        Icon::Copy => COPY,
    };
    lucide::draw(painter, rect, elements, Stroke::new(1.5, color));
}

pub fn icon_button(ui: &mut egui::Ui, kind: Icon, label: &str, enabled: bool) -> egui::Response {
    let response = ui.add_enabled(
        enabled,
        egui::Button::new("").min_size(Vec2::splat(BUTTON_HEIGHT)),
    );
    response.widget_info(|| {
        egui::WidgetInfo::labeled(egui::Role::Button, enabled && ui.is_enabled(), label)
    });
    let color = if enabled && ui.is_enabled() {
        palette(ui).muted
    } else {
        palette(ui).line
    };
    icon(ui.painter(), response.rect, kind, color);
    response.on_hover_text(label)
}

/// Keep untagged image identities recognizable without letting a digest dominate a heading.
fn image_label(image: &str) -> String {
    if let Some(digest) = image.strip_prefix("sha256:")
        && digest.len() == 64
        && digest.bytes().all(|b| b.is_ascii_hexdigit())
    {
        format!("Image {}", &digest[..12])
    } else {
        image.to_owned()
    }
}

/// Height of every standard button.
pub const BUTTON_HEIGHT: f32 = 28.0;
/// Height of every sidebar and Go to row.
pub const NAV_ROW_HEIGHT: f32 = 32.0;
/// Left inset of a row's icon, a group heading and the brand mark, so all
/// of them start on one line.
pub const NAV_INSET: f32 = 8.0;

pub fn nav(ui: &mut egui::Ui, selected: bool, kind: Icon, label: &str) -> egui::Response {
    nav_with_detail(ui, selected, kind, label, "")
}

/// A navigation row with muted `detail` at its right; the label is clipped short of it.
pub fn nav_with_detail(
    ui: &mut egui::Ui,
    selected: bool,
    kind: Icon,
    label: &str,
    detail: &str,
) -> egui::Response {
    let response = ui.add_sized(
        [ui.available_width(), NAV_ROW_HEIGHT],
        egui::Button::selectable(selected, "")
            .fill(if selected {
                palette(ui).base
            } else {
                Color32::TRANSPARENT
            })
            .stroke(if selected {
                Stroke::new(1.0, palette(ui).line)
            } else {
                Stroke::NONE
            }),
    );
    response.widget_info(|| {
        egui::WidgetInfo::selected(egui::Role::Button, ui.is_enabled(), selected, label)
    });
    row_feedback(ui, &response, selected);
    let color = if selected {
        palette(ui).accent
    } else {
        palette(ui).muted
    };
    let rect = response.rect;
    icon(
        ui.painter(),
        egui::Rect::from_min_size(
            egui::pos2(rect.left() + NAV_INSET, rect.center().y - ICON_SIZE / 2.0),
            Vec2::splat(ICON_SIZE),
        ),
        kind,
        color,
    );
    let detail = ui.painter().text(
        rect.right_center() - Vec2::new(12.0, 0.0),
        egui::Align2::RIGHT_CENTER,
        detail,
        FontId::proportional(12.0),
        palette(ui).muted,
    );
    let mut label_space = rect;
    label_space.max.x = (detail.left() - 12.0).max(rect.left());
    ui.painter().with_clip_rect(label_space).text(
        egui::pos2(rect.left() + NAV_INSET + ICON_SIZE + 8.0, rect.center().y),
        egui::Align2::LEFT_CENTER,
        label,
        FontId::proportional(13.0),
        if selected {
            palette(ui).accent
        } else {
            palette(ui).ink
        },
    );
    response
}

/// Separate label and shortcut anchors keep the command switcher aligned on every OS.
pub fn switcher_button(ui: &mut egui::Ui, shortcut: &str) -> egui::Response {
    let response = ui.add_sized(
        [ui.available_width(), BUTTON_HEIGHT],
        egui::Button::new("")
            .fill(Color32::TRANSPARENT)
            .stroke(Stroke::new(1.0, palette(ui).line)),
    );
    response.widget_info(|| {
        egui::WidgetInfo::labeled(egui::Role::Button, ui.is_enabled(), "Go to workspace")
    });
    let rect = response.rect;
    ui.painter().text(
        rect.left_center() + egui::vec2(NAV_INSET, 0.0),
        egui::Align2::LEFT_CENTER,
        "Go to",
        FontId::proportional(12.0),
        palette(ui).muted,
    );
    ui.painter().text(
        rect.right_center() - egui::vec2(NAV_INSET, 0.0),
        egui::Align2::RIGHT_CENTER,
        shortcut,
        FontId::proportional(11.0),
        palette(ui).muted,
    );
    response
}

/// A sidebar group heading, a fixed 16 points tall so every group keeps the same rhythm.
pub fn nav_group(ui: &mut egui::Ui, label: &str) {
    let (rect, response) =
        ui.allocate_exact_size(egui::vec2(ui.available_width(), 16.0), egui::Sense::hover());
    response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Label, true, label));
    ui.painter().text(
        egui::pos2(rect.left() + NAV_INSET, rect.center().y),
        egui::Align2::LEFT_CENTER,
        label,
        FontId::new(11.0, egui::FontFamily::Name("studio-heading".into())),
        palette(ui).muted,
    );
}

/// The app's mark, name, Preview badge and byline as one block: the badge sits on
/// the name's baseline and the mark starts on the sidebar rows' inset.
pub fn brand(ui: &mut egui::Ui) {
    let (rect, response) =
        ui.allocate_exact_size(egui::vec2(ui.available_width(), 32.0), egui::Sense::hover());
    response.widget_info(|| {
        egui::WidgetInfo::labeled(
            egui::Role::Label,
            true,
            "smol studio Preview, by smol machines",
        )
    });
    let colors = palette(ui);
    let mark = egui::Rect::from_min_size(
        egui::pos2(rect.left() + NAV_INSET, rect.top()),
        Vec2::splat(32.0),
    );
    ui.painter().image(
        brand_texture(ui.ctx()).id(),
        mark,
        egui::Rect::from_min_max(egui::Pos2::ZERO, egui::pos2(1.0, 1.0)),
        Color32::WHITE,
    );
    let text = |text: &str, font: FontId, color: Color32| {
        ui.painter().layout_no_wrap(text.to_owned(), font, color)
    };
    let name = text(
        "smol studio",
        FontId::new(14.0, egui::FontFamily::Name("studio-heading".into())),
        colors.ink,
    );
    let badge = text("Preview", FontId::proportional(10.0), colors.ink);
    let byline = text("by smol machines", FontId::proportional(11.0), colors.muted);
    let left = mark.right() + 8.0;
    let top = rect.center().y - (name.size().y + byline.size().y) / 2.0;
    let baseline = top + first_baseline(&name);
    let badge_min = egui::pos2(
        left + name.size().x + 6.0,
        baseline - first_baseline(&badge),
    );
    ui.painter().rect_filled(
        egui::Rect::from_min_size(badge_min, badge.size()).expand2(egui::vec2(4.0, 1.0)),
        0,
        colors.selected,
    );
    ui.painter().galley(badge_min, badge, colors.ink);
    let byline_top = top + name.size().y;
    ui.painter().galley(egui::pos2(left, top), name, colors.ink);
    ui.painter()
        .galley(egui::pos2(left, byline_top), byline, colors.muted);
}

fn first_baseline(galley: &egui::Galley) -> f32 {
    galley.rows.first().map_or(0.0, |row| {
        row.pos.y + row.row.glyphs.first().map_or(0.0, |glyph| glyph.pos.y)
    })
}

pub fn primary<'a>(ui: &egui::Ui, label: &'a str) -> egui::Button<'a> {
    egui::Button::new(RichText::new(label).color(palette(ui).on_accent))
        .fill(palette(ui).accent)
        .stroke(Stroke::NONE)
        .min_size(egui::vec2(0.0, BUTTON_HEIGHT))
}

/// A button that copies: Lucide's copy icon before its label, at control height.
pub fn copy_button(label: impl Into<egui::WidgetText>) -> CopyButton {
    CopyButton(label.into())
}

pub struct CopyButton(egui::WidgetText);

impl egui::Widget for CopyButton {
    fn ui(self, ui: &mut egui::Ui) -> egui::Response {
        let glyph = egui::IdSalt::new("copy-icon");
        let shown = egui::Button::new((egui::Atom::custom(glyph, Vec2::splat(ICON_SIZE)), self.0))
            .atom_ui(ui);
        if let Some(rect) = shown.rect(glyph) {
            icon(ui.painter(), rect, Icon::Copy, palette(ui).ink);
        }
        shown.response
    }
}

/// Navigation tabs retain button focus and accessibility while using a quiet underline.
pub fn tab(ui: &mut egui::Ui, selected: bool, label: &str) -> egui::Response {
    let response = ui.add(
        egui::Button::selectable(
            selected,
            RichText::new(label).color(if selected {
                palette(ui).ink
            } else {
                palette(ui).muted
            }),
        )
        .fill(Color32::TRANSPARENT)
        .stroke(Stroke::NONE)
        .min_size(egui::vec2(0.0, 34.0)),
    );
    if selected {
        let r = response.rect;
        ui.painter().line_segment(
            [
                egui::pos2(r.left() + 8.0, r.bottom()),
                egui::pos2(r.right() - 8.0, r.bottom()),
            ],
            Stroke::new(2.0, palette(ui).ink),
        );
    }
    if response.has_focus() {
        ui.painter().rect_stroke(
            response.rect,
            0,
            Stroke::new(1.0, palette(ui).ink),
            egui::StrokeKind::Inside,
        );
    }
    response
}

/// The console's square checkbox: a 14 point box on a control-height row,
/// filled with the accent and a tick when checked.
pub struct Checkbox<'a> {
    checked: &'a mut bool,
    text: egui::WidgetText,
}

impl<'a> Checkbox<'a> {
    pub fn new(checked: &'a mut bool, text: impl Into<egui::WidgetText>) -> Self {
        Self {
            checked,
            text: text.into(),
        }
    }
}

impl egui::Widget for Checkbox<'_> {
    fn ui(self, ui: &mut egui::Ui) -> egui::Response {
        const BOX: f32 = 14.0;
        const GAP: f32 = 8.0;
        let galley = self.text.into_galley(
            ui,
            None,
            ui.available_width() - BOX - GAP,
            egui::TextStyle::Body,
        );
        let size = egui::vec2(
            BOX + GAP + galley.size().x,
            galley.size().y.max(ui.spacing().interact_size.y),
        );
        let (rect, mut response) = ui.allocate_exact_size(size, egui::Sense::click());
        if response.clicked() {
            *self.checked = !*self.checked;
            response.mark_changed();
        }
        let checked = *self.checked;
        response.widget_info(|| {
            egui::WidgetInfo::selected(
                egui::Role::CheckBox,
                ui.is_enabled(),
                checked,
                galley.text(),
            )
        });
        if !ui.is_rect_visible(rect) {
            return response;
        }
        let colors = palette(ui);
        let square = egui::Rect::from_min_size(
            egui::pos2(rect.left(), rect.center().y - BOX / 2.0),
            Vec2::splat(BOX),
        );
        let painter = ui.painter();
        if checked {
            painter.rect_filled(square, 0, colors.accent);
            let at = |x: f32, y: f32| square.min + egui::vec2(x, y);
            painter.add(egui::Shape::line(
                vec![at(3.5, 7.0), at(6.0, 9.5), at(10.5, 4.5)],
                Stroke::new(1.5, colors.on_accent),
            ));
        } else {
            let line = if response.hovered() {
                colors.hover_line
            } else {
                colors.line
            };
            painter.rect_filled(square, 0, colors.base);
            painter.rect_stroke(square, 0, Stroke::new(1.0, line), egui::StrokeKind::Inside);
        }
        if response.has_focus() {
            painter.rect_stroke(
                square.expand(1.0),
                0,
                Stroke::new(2.0, colors.ink),
                egui::StrokeKind::Outside,
            );
        }
        painter.galley(
            egui::pos2(
                square.right() + GAP,
                rect.center().y - galley.size().y / 2.0,
            ),
            galley,
            colors.ink,
        );
        response
    }
}

fn row_feedback(ui: &egui::Ui, response: &egui::Response, selected: bool) {
    if response.hovered() && !selected {
        ui.painter()
            .rect_filled(response.rect, 0, palette(ui).surface);
    }
    if response.has_focus() {
        ui.painter().rect_stroke(
            response.rect,
            0,
            Stroke::new(1.0, palette(ui).ink),
            egui::StrokeKind::Inside,
        );
    }
}

pub fn state_label(state: &str) -> String {
    let mut chars = state.chars();
    chars
        .next()
        .map(|c| c.to_uppercase().collect::<String>() + chars.as_str())
        .unwrap_or_default()
}

pub fn state_color(ui: &egui::Ui, state: &str) -> Color32 {
    match state {
        "running" | "started" | "ready" | "healthy" | "succeeded" => palette(ui).green,
        "failed" | "unreachable" | "error" | "unhealthy" => palette(ui).red,
        "paused" | "frozen" | "pausing" | "starting" => palette(ui).accent,
        _ => palette(ui).muted,
    }
}

pub fn badge(ui: &mut egui::Ui, state: &str) {
    let color = state_color(ui, state);
    egui::Frame::new()
        .fill(color.gamma_multiply(0.09))
        .inner_margin(egui::Margin::symmetric(9, 4))
        .show(ui, |ui| {
            ui.spacing_mut().interact_size.y = 16.0;
            ui.horizontal(|ui| {
                let (r, _) = ui.allocate_exact_size(Vec2::splat(6.0), egui::Sense::hover());
                ui.painter().circle_filled(r.center(), 3.0, color);
                let label = state_label(state);
                ui.label(RichText::new(label).size(12.0).color(color));
            });
        });
}

pub fn eyebrow(ui: &mut egui::Ui, text: &str) {
    ui.label(
        RichText::new(text)
            .size(11.0)
            .strong()
            .color(palette(ui).muted),
    );
}

/// Space between a page panel's edge and its content.
pub const PAGE_MARGIN: i8 = 24;
/// A page column fills the window up to this width, then stops growing.
pub const READABLE_WIDTH: f32 = 960.0;
/// Width of the navigation sidebar, its divider included: the brand's name and
/// Preview badge end inside the rows' right edge.
pub const SIDEBAR_WIDTH: f32 = 200.0;

/// A page that scrolls as a whole: the bar runs the panel's full height on its
/// right edge, and the margin scrolls with the content instead of framing the bar.
pub fn page<R>(ui: &mut egui::Ui, id: &str, body: impl FnOnce(&mut egui::Ui) -> R) -> R {
    egui::CentralPanel::default()
        .frame(egui::Frame::new().fill(palette(ui).base))
        .show(ui, |ui| {
            egui::ScrollArea::vertical()
                .id_salt(id)
                .auto_shrink([false, false])
                .content_margin(PAGE_MARGIN)
                .show(ui, |ui| {
                    ui.set_max_width(ui.available_width().min(READABLE_WIDTH));
                    body(ui)
                })
                .inner
        })
        .inner
}

/// Space between a list panel's edge and its content.
pub const LIST_MARGIN: i8 = 12;
/// Padding of the header bar above a list and its detail.
pub const HEADER_MARGIN: egui::Margin = egui::Margin::symmetric(PAGE_MARGIN, 12);

/// Lets the scroll area that fills the rest of a panel framed with
/// `panel_margin` reach the panel's right and bottom edges, so its bar sits on
/// the edge; the returned margin keeps the content where the frame put it.
pub fn reach_panel_edge(ui: &mut egui::Ui, panel_margin: i8) -> egui::Margin {
    let edge = ui.available_rect_before_wrap().max + Vec2::splat(f32::from(panel_margin));
    ui.expand_to_include_x(edge.x);
    ui.expand_to_include_y(edge.y);
    egui::Margin {
        right: panel_margin,
        bottom: panel_margin,
        ..egui::Margin::ZERO
    }
}

pub fn card(ctx: &egui::Context) -> egui::Frame {
    let colors = Palette::for_theme(ctx.theme());
    egui::Frame::new()
        .fill(colors.base)
        .stroke(Stroke::new(1.0, colors.line))
        .inner_margin(16)
}

pub fn metric(ui: &mut egui::Ui, label: &str, value: &str, unit: &str) {
    ui.vertical(|ui| {
        ui.label(RichText::new(label).size(12.0).color(palette(ui).muted));
        ui.add_space(4.0);
        ui.horizontal_wrapped(|ui| {
            ui.label(heading(value, 26.0));
            ui.label(RichText::new(unit).size(12.0).color(palette(ui).muted));
        });
    });
}

/// Equal-width filters keep the inventory toolbar quiet and easy to scan.
#[derive(Clone, Copy, PartialEq, Debug)]
pub(crate) enum Location {
    All,
    Local,
    Cloud,
}

/// The bar above every list page. One id keeps its height when the page changes.
/// A panel lays out at the height it had last frame, or at one control's height
/// before its first frame, so a frame drawn at any other height is discarded and
/// drawn again at the new height.
pub(crate) fn page_header<R>(
    ui: &mut egui::Ui,
    add_contents: impl FnOnce(&mut egui::Ui) -> R,
) -> egui::InnerResponse<R> {
    let id = egui::Id::unique("page-header-height");
    let previous = ui.data(|d| d.get_temp::<f32>(id));
    let response = egui::Panel::top("page-header")
        .resizable(false)
        .frame(
            egui::Frame::new()
                .fill(palette(ui).base)
                .inner_margin(HEADER_MARGIN),
        )
        .show(ui, add_contents);
    let height = response.response.rect.height();
    ui.data_mut(|d| d.insert_temp(id, height));
    if previous.is_none_or(|previous| (previous - height).abs() > 0.5) {
        ui.ctx().request_discard("page header height changed");
    }
    response
}

/// Every page's list shares one id, so its divider stays put across pages.
pub(crate) fn inventory_panel<R>(
    ui: &mut egui::Ui,
    add_contents: impl FnOnce(&mut egui::Ui) -> R,
) -> egui::InnerResponse<R> {
    let margin = egui::Margin {
        right: 0,
        ..egui::Margin::same(LIST_MARGIN)
    };
    egui::Panel::left("inventory-list")
        .resizable(true)
        .default_size(248.0)
        .size_range(224.0..=380.0)
        .frame(
            egui::Frame::new()
                .fill(palette(ui).surface)
                .inner_margin(margin),
        )
        .show(ui, |ui| {
            // The panel saves the width its content covers, so the content
            // claims the full width and keeps the right margin inside it: a
            // list that stops short would shrink the panel, and a scroll area
            // that reaches the edge would grow it.
            let full = ui.max_rect();
            ui.set_max_width(ui.available_width() - f32::from(LIST_MARGIN));
            let inner = add_contents(ui);
            ui.expand_to_include_rect(egui::Rect::from_min_max(full.min, full.right_top()));
            inner
        })
}

/// Every list draws its filter in one scope, so the list below starts at the
/// same height whichever location is shown and whether or not it is enabled.
pub(crate) fn location_filter(
    ui: &mut egui::Ui,
    query: &mut String,
    hint: &str,
    location: &mut Location,
    enabled: bool,
) {
    ui.add_enabled_ui(enabled, |ui| {
        workspace_search(ui, query, hint);
        ui.add_space(8.0);
        segmented(
            ui,
            location,
            &[
                (Location::All, "All"),
                (Location::Local, "Local"),
                (Location::Cloud, "Cloud"),
            ],
        );
        ui.add_space(12.0);
    });
}

/// Space around a segmented control's segments, on every side and between them.
const SEGMENT_INSET: i8 = 4;

pub fn segmented<T: Copy + PartialEq>(ui: &mut egui::Ui, value: &mut T, options: &[(T, &str)]) {
    let inset = f32::from(SEGMENT_INSET);
    egui::Frame::new()
        .fill(palette(ui).selected.gamma_multiply(0.5))
        .inner_margin(SEGMENT_INSET)
        .show(ui, |ui| {
            let count = options.len() as f32;
            let width = (ui.available_width() - inset * (count - 1.0)) / count;
            let height = BUTTON_HEIGHT - 2.0 * inset;
            // The row is exactly as tall as a segment, so none sits lower than its frame's inset.
            ui.spacing_mut().item_spacing.x = inset;
            ui.spacing_mut().interact_size.y = height;
            ui.horizontal(|ui| {
                for (candidate, label) in options {
                    let selected = *value == *candidate;
                    if ui
                        .add_sized(
                            [width, height],
                            egui::Button::selectable(
                                selected,
                                RichText::new(*label).size(11.5).color(if selected {
                                    palette(ui).ink
                                } else {
                                    palette(ui).muted
                                }),
                            )
                            .fill(if selected {
                                palette(ui).base
                            } else {
                                Color32::TRANSPARENT
                            })
                            .stroke(Stroke::NONE),
                        )
                        .clicked()
                    {
                        *value = *candidate;
                    }
                }
            });
        });
}

/// Labels sit in one column, so every value in a card starts on the same edge.
const PROPERTY_LABEL_WIDTH: f32 = 176.0;

pub fn property(ui: &mut egui::Ui, label: &str, value: &str) {
    ui.horizontal(|ui| {
        ui.set_min_height(28.0);
        ui.allocate_ui_with_layout(
            Vec2::new(PROPERTY_LABEL_WIDTH, 28.0),
            egui::Layout::left_to_right(egui::Align::Center),
            |ui| {
                ui.set_width(PROPERTY_LABEL_WIDTH);
                ui.add(
                    egui::Label::new(RichText::new(label).size(13.0).color(palette(ui).muted))
                        .truncate(),
                );
            },
        );
        ui.add(egui::Label::new(RichText::new(value).size(13.0)).truncate())
            .on_hover_text(value);
    });
}

pub fn memory(mib: u64) -> String {
    if mib >= 1024 {
        format!("{:.1} GiB", mib as f64 / 1024.0)
    } else {
        format!("{mib} MiB")
    }
}

/// The button supplies keyboard and accessibility semantics; text is laid out
/// separately so long image names cannot overlap the state indicator.
pub fn machine_row(
    ui: &mut egui::Ui,
    selected: bool,
    name: &str,
    subtitle: &str,
    state: &str,
) -> egui::Response {
    resource_row(ui, selected, name, subtitle, state, Icon::Machine)
}

pub fn table_row<R>(
    ui: &mut egui::Ui,
    width: f32,
    fill: Color32,
    vertical_padding: i8,
    body: impl FnOnce(&mut egui::Ui) -> R,
) -> egui::InnerResponse<R> {
    let row = egui::Frame::new()
        .fill(fill)
        .inner_margin(egui::Margin::symmetric(10, vertical_padding))
        .show(ui, |ui| {
            ui.set_width((width - 20.0).max(1.0));
            body(ui)
        });
    let rect = row.response.rect;
    ui.painter().line_segment(
        [rect.left_bottom(), rect.right_bottom()],
        Stroke::new(1.0, palette(ui).line),
    );
    row
}

pub fn resource_row(
    ui: &mut egui::Ui,
    selected: bool,
    name: &str,
    subtitle: &str,
    state: &str,
    kind: Icon,
) -> egui::Response {
    let response = ui.add_sized(
        [ui.available_width(), 60.0],
        egui::Button::selectable(selected, "")
            .fill(if selected {
                palette(ui).selected
            } else {
                Color32::TRANSPARENT
            })
            .stroke(Stroke::NONE),
    );
    response.widget_info(|| {
        egui::WidgetInfo::selected(
            egui::Role::Button,
            ui.is_enabled(),
            selected,
            format!("{name}, {state}, {subtitle}"),
        )
    });
    row_feedback(ui, &response, selected);
    if selected && response.has_focus() {
        ui.painter().rect_stroke(
            response.rect.shrink(2.0),
            0,
            Stroke::new(1.0, palette(ui).ink),
            egui::StrokeKind::Inside,
        );
    }
    let r = response.rect;
    let icon_rect =
        egui::Rect::from_center_size(egui::pos2(r.left() + 25.0, r.center().y), Vec2::splat(30.0));
    ui.painter().rect_filled(icon_rect, 0, palette(ui).base);
    icon(
        ui.painter(),
        icon_rect.shrink(6.0),
        kind,
        if selected {
            palette(ui).ink
        } else {
            palette(ui).muted
        },
    );
    let left = r.left() + 49.0;
    let painter = ui.painter_at(egui::Rect::from_min_max(
        egui::pos2(left, r.top()),
        egui::pos2(r.right() - 22.0, r.bottom()),
    ));
    let subtitle = if state.is_empty() {
        subtitle.to_owned()
    } else {
        let label = state_label(state);
        if subtitle.is_empty() {
            label
        } else {
            format!("{label} · {subtitle}")
        }
    };
    for (text, y, size, color) in [
        (name, 12.0, 13.0, palette(ui).ink),
        (subtitle.as_str(), 33.0, 11.5, palette(ui).muted),
    ] {
        let mut job = egui::text::LayoutJob::simple_singleline(
            text.to_owned(),
            if text == name {
                FontId::new(size, egui::FontFamily::Name("studio-heading".into()))
            } else {
                FontId::proportional(size)
            },
            color,
        );
        job.wrap.max_width = (r.width() - 74.0).max(1.0);
        job.wrap.max_rows = 1;
        job.wrap.break_anywhere = true;
        let galley = ui.fonts_mut(|f| f.layout_job(job));
        painter.galley(egui::pos2(left, r.top() + y), galley, color);
    }
    if !state.is_empty() {
        ui.painter().circle_filled(
            egui::pos2(r.right() - 13.0, r.center().y),
            3.0,
            state_color(ui, state),
        );
    }
    response.on_hover_text(format!("{name}\n{subtitle}"))
}

/// A shared identity block keeps machine and container inspectors aligned.
pub fn workload_heading(
    ui: &mut egui::Ui,
    name: &str,
    image: &str,
    state: &str,
    health: Option<&str>,
) {
    ui.vertical(|ui| {
        ui.spacing_mut().item_spacing.y = 4.0;
        ui.add(egui::Label::new(heading(name, 21.0)).truncate())
            .on_hover_text(name);
        ui.horizontal(|ui| {
            badge(ui, state);
            if let Some(health) = health {
                badge(ui, health);
            }
            ui.add(
                egui::Label::new(
                    RichText::new(image_label(image))
                        .size(12.0)
                        .color(palette(ui).muted),
                )
                .truncate(),
            )
            .on_hover_text(image);
        });
    });
}

pub fn resource_heading(ui: &mut egui::Ui, kind: Icon, title: &str, subtitle: &str) {
    ui.horizontal(|ui| {
        let (rect, _) = ui.allocate_exact_size(Vec2::splat(44.0), egui::Sense::hover());
        ui.painter().rect_filled(rect, 0, palette(ui).surface);
        ui.painter().rect_stroke(
            rect,
            0,
            Stroke::new(1.0, palette(ui).line),
            egui::StrokeKind::Inside,
        );
        icon(ui.painter(), rect.shrink(12.0), kind, palette(ui).muted);
        ui.add_space(4.0);
        ui.vertical(|ui| {
            ui.add(egui::Label::new(heading(title, 21.0)).truncate())
                .on_hover_text(title);
            if !subtitle.is_empty() {
                ui.add(
                    egui::Label::new(RichText::new(subtitle).size(12.0).color(palette(ui).muted))
                        .truncate(),
                )
                .on_hover_text(subtitle);
            }
        });
    });
}

pub fn search(ui: &mut egui::Ui, value: &mut String, hint: &str) -> egui::Response {
    search_field(ui, value, hint, crate::search_ui::Scope::Content)
}

pub fn workspace_search(ui: &mut egui::Ui, value: &mut String, hint: &str) -> egui::Response {
    search_field(ui, value, hint, crate::search_ui::Scope::Workspace)
}

fn search_field(
    ui: &mut egui::Ui,
    value: &mut String,
    hint: &str,
    scope: crate::search_ui::Scope,
) -> egui::Response {
    let response = ui.add(
        egui::TextEdit::singleline(value)
            .hint_text(hint)
            .desired_width(f32::INFINITY)
            // Unfilled, so a search box reads as an outline on a list or a page alike.
            .background_color(Color32::TRANSPARENT)
            .margin(egui::Margin {
                left: 32,
                right: 10,
                top: 9,
                bottom: 9,
            }),
    );
    icon(
        ui.painter(),
        egui::Rect::from_center_size(
            egui::pos2(response.rect.left() + 16.0, response.rect.center().y),
            Vec2::ZERO,
        ),
        Icon::Search,
        palette(ui).muted,
    );
    crate::search_ui::register(ui, &response, scope, value.chars().count());
    response
}

pub fn empty_state(ui: &mut egui::Ui, kind: Icon, title: &str, message: &str) {
    let (rect, _) = ui.allocate_exact_size(Vec2::splat(56.0), egui::Sense::hover());
    ui.painter().rect_filled(rect, 0, palette(ui).surface);
    ui.painter().rect_stroke(
        rect,
        0,
        Stroke::new(1.0, palette(ui).line),
        egui::StrokeKind::Inside,
    );
    icon(ui.painter(), rect.shrink(15.0), kind, palette(ui).muted);
    ui.add_space(16.0);
    ui.label(heading(title, 20.0));
    ui.add_space(6.0);
    ui.add(egui::Label::new(RichText::new(message).size(13.0).color(palette(ui).muted)).wrap());
}

/// Widest an empty page's message runs before it wraps.
const EMPTY_PAGE_WIDTH: f32 = 440.0;

/// A page with nothing to show yet: one column centred in the panel, its icon,
/// text and actions aligned on the column's left edge.
pub fn empty_page(
    ui: &mut egui::Ui,
    kind: Icon,
    title: &str,
    message: &str,
    actions: impl FnOnce(&mut egui::Ui),
) {
    // A fixed column width puts every empty page's text on the same edge.
    let width = ui.available_width().min(EMPTY_PAGE_WIDTH);
    ui.add_space((ui.available_height() * 0.16).min(64.0));
    ui.horizontal(|ui| {
        ui.add_space(((ui.available_width() - width) / 2.0).max(0.0));
        ui.vertical(|ui| {
            ui.set_width(width);
            empty_state(ui, kind, title, message);
            ui.add_space(16.0);
            actions(ui);
        });
    });
}

pub fn section_title(ui: &mut egui::Ui, title: &str, subtitle: &str) {
    ui.allocate_ui_with_layout(
        egui::vec2(230.0_f32.min(ui.available_width()), 44.0),
        egui::Layout::top_down(egui::Align::LEFT),
        |ui| {
            ui.spacing_mut().item_spacing.y = 3.0;
            ui.label(heading(title, 20.0));
            ui.add(
                egui::Label::new(RichText::new(subtitle).size(12.0).color(palette(ui).muted))
                    .truncate(),
            )
            .on_hover_text(subtitle);
        },
    );
}

fn notice_frame(ui: &egui::Ui) -> egui::Frame {
    egui::Frame::new()
        .fill(palette(ui).error_background)
        .inner_margin(12)
}

/// Secondary text under a statement or control: a consequence, a caveat or
/// an empty list, in the muted colour with room between wrapped lines.
pub fn note(ui: &mut egui::Ui, text: impl Into<String>) -> egui::Response {
    ui.add(
        egui::Label::new(
            RichText::new(text)
                .size(12.0)
                .line_height(Some(17.0))
                .color(palette(ui).muted),
        )
        .wrap(),
    )
}

pub fn notice(ui: &mut egui::Ui, message: &str) {
    notice_frame(ui).show(ui, |ui| {
        ui.set_width(ui.available_width());
        ui.add(egui::Label::new(RichText::new(message).color(palette(ui).red)).wrap());
    });
}

pub fn error_notice(ui: &mut egui::Ui, title: &str, detail: &str) {
    notice_frame(ui).show(ui, |ui| error_notice_body(ui, title, detail));
}

/// An error notice whose follow-up actions sit in one row inside its frame.
pub fn error_notice_with<R>(
    ui: &mut egui::Ui,
    title: &str,
    detail: &str,
    actions: impl FnOnce(&mut egui::Ui) -> R,
) -> R {
    notice_frame(ui)
        .show(ui, |ui| {
            error_notice_body(ui, title, detail);
            ui.horizontal(actions).inner
        })
        .inner
}

fn error_notice_body(ui: &mut egui::Ui, title: &str, detail: &str) {
    ui.set_width(ui.available_width());
    ui.label(RichText::new(title).color(palette(ui).red));
    ui.collapsing("Details", |ui| {
        ui.horizontal_top(|ui| {
            let width = ui.available_width() - BUTTON_HEIGHT - ui.spacing().item_spacing.x;
            ui.vertical(|ui| {
                ui.set_width(width.max(0.0));
                ui.add(
                    egui::Label::new(RichText::new(detail).size(12.0).color(palette(ui).muted))
                        .wrap(),
                );
            });
            if icon_button(ui, Icon::Copy, "Copy error", true).clicked() {
                ui.ctx().copy_text(detail.to_owned());
            }
        });
    });
}

/// The same licensed Inter font and monochrome tokens as smolmachines.com.
fn fonts(ctx: &egui::Context) {
    let mut fonts = egui::FontDefinitions::default();
    let mut regular = egui::FontData::from_static(include_bytes!("../assets/InterVariable.ttf"));
    regular.tweak.coords = egui::epaint::text::VariationCoords::new([(b"wght", 400.0)]);
    let mut semibold = regular.clone();
    semibold.tweak.coords = egui::epaint::text::VariationCoords::new([(b"wght", 600.0)]);
    fonts.font_data.insert("studio-body".into(), regular.into());
    fonts
        .font_data
        .insert("studio-heading".into(), semibold.into());
    fonts
        .families
        .get_mut(&egui::FontFamily::Proportional)
        .unwrap()
        .insert(0, "studio-body".into());
    let mut headings = fonts.families[&egui::FontFamily::Proportional].clone();
    headings.insert(0, "studio-heading".into());
    fonts
        .families
        .insert(egui::FontFamily::Name("studio-heading".into()), headings);
    ctx.set_fonts(fonts);
}

pub fn brand_texture(ctx: &egui::Context) -> egui::TextureHandle {
    let key = egui::Id::unique("smol-brand");
    if let Some(texture) = ctx.data(|data| data.get_temp::<egui::TextureHandle>(key)) {
        return texture;
    }
    let icon = eframe::icon_data::from_png_bytes(include_bytes!("../assets/brand-mark.png"))
        .expect("bundled brand mark");
    let texture = ctx.load_texture(
        "smol-brand",
        egui::ColorImage::from_rgba_unmultiplied(
            [icon.width as usize, icon.height as usize],
            &icon.rgba,
        ),
        egui::TextureOptions::LINEAR,
    );
    ctx.data_mut(|data| data.insert_temp(key, texture.clone()));
    texture
}

pub fn heading(text: &str, size: f32) -> RichText {
    RichText::new(text)
        .family(egui::FontFamily::Name("studio-heading".into()))
        .size(size)
}

pub fn theme(ctx: &egui::Context) {
    fonts(ctx);
    ctx.set_theme(egui::ThemePreference::System);
    ctx.options_mut(|options| options.fallback_theme = egui::Theme::Light);
    for theme in [egui::Theme::Light, egui::Theme::Dark] {
        let colors = Palette::for_theme(theme);
        ctx.style_mut_of(theme, |style| {
            style
                .text_styles
                .insert(egui::TextStyle::Body, FontId::proportional(14.0));
            style
                .text_styles
                .insert(egui::TextStyle::Button, FontId::proportional(13.0));
            style
                .text_styles
                .insert(egui::TextStyle::Small, FontId::proportional(11.5));
            style.text_styles.insert(
                egui::TextStyle::Heading,
                FontId::new(18.0, egui::FontFamily::Name("studio-heading".into())),
            );
            style.spacing.item_spacing = Vec2::splat(8.0);
            style.spacing.button_padding = Vec2::new(12.0, 4.0);
            style.spacing.interact_size.y = BUTTON_HEIGHT;
            style.spacing.window_margin = egui::Margin::same(16);
            // A trackpad scroll stops at the content's edge instead of stretching past it.
            style.spacing.scroll.kinetic.rubber_band = false;
            style.visuals.override_text_color = Some(colors.ink);
            style.visuals.hyperlink_color = colors.ink;
            style.visuals.panel_fill = colors.base;
            style.visuals.window_fill = colors.base;
            style.visuals.widgets.open.weak_bg_fill = colors.surface;
            style.visuals.window_corner_radius = egui::CornerRadius::ZERO;
            style.visuals.menu_corner_radius = egui::CornerRadius::ZERO;
            style.visuals.widgets.open.corner_radius = egui::CornerRadius::ZERO;
            style.visuals.window_stroke = Stroke::new(1.0, colors.line);
            style.visuals.selection.bg_fill = colors.selected;
            style.visuals.selection.stroke = Stroke::new(1.0, colors.accent);
            style.visuals.widgets.noninteractive.corner_radius = egui::CornerRadius::ZERO;
            style.visuals.widgets.noninteractive.bg_stroke = Stroke::new(1.0, colors.line);
            style.visuals.widgets.inactive.weak_bg_fill = colors.base;
            style.visuals.widgets.inactive.bg_stroke = Stroke::new(1.0, colors.line);
            style.visuals.widgets.inactive.corner_radius = egui::CornerRadius::ZERO;
            style.visuals.widgets.hovered.weak_bg_fill = colors.hover;
            style.visuals.widgets.hovered.bg_stroke = Stroke::new(1.0, colors.hover_line);
            style.visuals.widgets.hovered.corner_radius = egui::CornerRadius::ZERO;
            style.visuals.widgets.active.weak_bg_fill = colors.selected;
            style.visuals.widgets.active.corner_radius = egui::CornerRadius::ZERO;
            style.visuals.extreme_bg_color = colors.surface;
        });
    }
}

#[cfg(test)]
mod appearance_tests {
    use super::*;

    #[test]
    fn native_theme_changes_update_existing_context_without_an_override() {
        let ctx = egui::Context::default();
        theme(&ctx);
        for system_theme in [
            None,
            Some(egui::Theme::Dark),
            Some(egui::Theme::Light),
            None,
        ] {
            let mut output = ctx.run_ui(
                egui::RawInput {
                    system_theme,
                    ..Default::default()
                },
                |root| {
                    egui::CentralPanel::default().show(root, |ui| {
                        let dark = system_theme == Some(egui::Theme::Dark);
                        assert_eq!(ui.visuals().dark_mode, dark);
                        let visuals = ui.visuals();
                        let widgets = &visuals.widgets;
                        for radius in [
                            visuals.window_corner_radius,
                            visuals.menu_corner_radius,
                            widgets.noninteractive.corner_radius,
                            widgets.inactive.corner_radius,
                            widgets.hovered.corner_radius,
                            widgets.active.corner_radius,
                            widgets.open.corner_radius,
                        ] {
                            assert_eq!(radius, egui::CornerRadius::ZERO);
                        }
                        assert_eq!(ui.visuals().panel_fill, palette(ui).base);
                        assert_eq!(ui.visuals().override_text_color, Some(palette(ui).ink));
                    });
                },
            );
            output.textures_delta.clear();
            assert_eq!(
                ctx.options(|o| o.theme_preference),
                egui::ThemePreference::System
            );
        }
    }

    #[test]
    fn dialog_background_preserves_opacity_and_blocks_nested_controls() {
        let ctx = egui::Context::default();
        theme(&ctx);
        for system_theme in [egui::Theme::Light, egui::Theme::Dark] {
            let mut output = ctx.run_ui(
                egui::RawInput {
                    system_theme: Some(system_theme),
                    ..Default::default()
                },
                |ui| {
                    ui.set_opacity(0.8);
                    disable_dialog_background(ui);
                    ui.scope(|ui| {
                        disable_dialog_background(ui);
                        assert_eq!(ui.painter().opacity(), 0.8);
                        assert!(!ui.button("Behind dialog").enabled());
                    });
                },
            );
            output.textures_delta.clear();
        }
    }

    #[test]
    fn notice_actions_sit_inside_the_notice_at_control_height() {
        let ctx = egui::Context::default();
        theme(&ctx);
        ctx.enable_accesskit();
        ctx.all_styles_mut(|style| style.animation_time = 0.0);
        let run = |events| {
            let input = egui::RawInput {
                events,
                ..Default::default()
            };
            let mut output = ctx.run_ui(input, |ui| {
                error_notice_with(ui, "Request failed.", "engine detail", |ui| {
                    ui.button("Dismiss")
                });
            });
            output.textures_delta.clear();
            output
        };
        let bounds = |output: &egui::FullOutput, text: &str| {
            let tree = output.platform_output.accesskit_update.as_ref().unwrap();
            let (_, node) = tree
                .nodes
                .iter()
                .find(|(_, n)| n.label().or(n.value()) == Some(text))
                .unwrap_or_else(|| panic!("{text} missing"));
            let b = node.bounds().unwrap();
            egui::Rect::from_min_max(
                egui::pos2(b.x0 as f32, b.y0 as f32),
                egui::pos2(b.x1 as f32, b.y1 as f32),
            )
        };
        let pos = bounds(&run(vec![]), "Details").center();
        run(vec![
            egui::Event::PointerMoved(pos),
            egui::Event::PointerButton {
                pos,
                button: egui::PointerButton::Primary,
                pressed: true,
                modifiers: egui::Modifiers::NONE,
            },
            egui::Event::PointerButton {
                pos,
                button: egui::PointerButton::Primary,
                pressed: false,
                modifiers: egui::Modifiers::NONE,
            },
        ]);
        let output = run(vec![]);
        let notice = Palette::for_theme(egui::Theme::Light).error_background;
        let frame = output
            .shapes
            .iter()
            .find_map(|s| match &s.shape {
                egui::Shape::Rect(r) if r.fill == notice => Some(r.rect),
                _ => None,
            })
            .unwrap();
        let spacing = ctx.style_of(egui::Theme::Light).spacing.clone();
        let copy = bounds(&output, "Copy error");
        for button in [copy, bounds(&output, "Dismiss")] {
            assert!(frame.contains_rect(button), "{button:?} outside {frame:?}");
            assert!(button.height() >= spacing.interact_size.y, "{button:?}");
        }
        // The copy button sits beside the detail it copies, level with its first line.
        let detail = bounds(&output, "engine detail");
        assert!(
            copy.left() >= detail.right(),
            "{copy:?} not right of {detail:?}"
        );
        assert_eq!(copy.top(), detail.top());
    }

    #[test]
    fn a_page_header_draws_its_last_row_on_its_first_frame() {
        let ctx = egui::Context::default();
        theme(&ctx);
        let header = |rows: usize| {
            let (mut clip, mut content) = (egui::Rect::NOTHING, egui::Rect::NOTHING);
            let mut output = ctx.run_ui(Default::default(), |ui| {
                page_header(ui, |ui| {
                    for _ in 0..rows {
                        ui.allocate_exact_size(egui::vec2(100.0, 40.0), egui::Sense::hover());
                    }
                    (clip, content) = (ui.clip_rect(), ui.min_rect());
                });
            });
            output.textures_delta.clear();
            (clip, content)
        };
        // The first header after launch, then a shorter one, then a taller one.
        for rows in [2, 1, 3] {
            let (clip, content) = header(rows);
            assert!(
                content.bottom() <= clip.bottom(),
                "{rows} rows: {content:?} clipped by {clip:?}"
            );
        }
    }

    #[test]
    fn a_segment_sits_the_same_distance_from_every_edge_of_its_control() {
        let ctx = egui::Context::default();
        theme(&ctx);
        ctx.enable_accesskit();
        let mut frame = egui::Rect::NOTHING;
        let mut value = 0;
        let mut output = ctx.run_ui(Default::default(), |ui| {
            ui.set_width(300.0);
            frame = ui
                .scope(|ui| segmented(ui, &mut value, &[(0, "All"), (1, "Local"), (2, "Cloud")]))
                .response
                .rect;
        });
        output.textures_delta.clear();
        let update = output.platform_output.accesskit_update.unwrap();
        let segment = |name: &str| {
            let (_, node) = update
                .nodes
                .iter()
                .find(|(_, n)| n.label() == Some(name))
                .unwrap_or_else(|| panic!("{name} missing"));
            let b = node.bounds().unwrap();
            egui::Rect::from_min_max(
                egui::pos2(b.x0 as f32, b.y0 as f32),
                egui::pos2(b.x1 as f32, b.y1 as f32),
            )
        };
        let (all, local, cloud) = (segment("All"), segment("Local"), segment("Cloud"));
        let inset = f32::from(SEGMENT_INSET);
        for gap in [
            all.left() - frame.left(),
            all.top() - frame.top(),
            frame.bottom() - all.bottom(),
            local.left() - all.right(),
            cloud.left() - local.right(),
            frame.right() - cloud.right(),
        ] {
            assert!(
                (gap - inset).abs() < 0.01,
                "{gap} in {frame:?}: {all:?} {cloud:?}"
            );
        }
        assert_eq!(frame.height(), BUTTON_HEIGHT);
    }

    #[test]
    fn every_empty_page_starts_its_column_on_one_centred_edge() {
        let page_edges = |title: &str, message: &str| {
            let ctx = egui::Context::default();
            theme(&ctx);
            ctx.enable_accesskit();
            let mut page = egui::Rect::NOTHING;
            let mut output = ctx.run_ui(Default::default(), |ui| {
                ui.set_width(800.0);
                page = ui.max_rect();
                ui.vertical_centered(|ui| {
                    empty_page(ui, Icon::Containers, title, message, |ui| {
                        let _ = ui.button("Create");
                    });
                });
            });
            output.textures_delta.clear();
            let tree = output.platform_output.accesskit_update.as_ref().unwrap();
            let left = |text: &str| {
                let (_, node) = tree
                    .nodes
                    .iter()
                    .find(|(_, n)| n.value().or(n.label()) == Some(text))
                    .unwrap_or_else(|| panic!("{text} missing"));
                node.bounds().unwrap().x0 - f64::from(page.left())
            };
            [left(title), left(message), left("Create")]
        };
        let short = page_edges("No volumes yet", "Create a volume to store files.");
        let long = page_edges(
            "No local clusters",
            "A cluster runs your apps together on a dedicated Smol machine.",
        );
        let edge = f64::from(800.0 - EMPTY_PAGE_WIDTH) / 2.0;
        for left in short.into_iter().chain(long) {
            assert!((left - edge).abs() < 0.5, "{short:?} {long:?} {edge}");
        }
    }

    #[test]
    fn property_values_start_on_one_edge_whatever_the_label_length() {
        let ctx = egui::Context::default();
        theme(&ctx);
        ctx.enable_accesskit();
        let mut output = ctx.run_ui(Default::default(), |ui| {
            ui.set_width(440.0);
            property(ui, "To", "Team · Smol Cloud");
            property(ui, "When cloud idles", "Save memory and pause");
            property(ui, "Resources", "2 CPUs · 4.0 GiB");
        });
        output.textures_delta.clear();
        let tree = output.platform_output.accesskit_update.as_ref().unwrap();
        let left = |text: &str| {
            let (_, node) = tree
                .nodes
                .iter()
                .find(|(_, n)| n.value().or(n.label()) == Some(text))
                .unwrap_or_else(|| panic!("{text} missing"));
            node.bounds().unwrap().x0
        };
        let edges = [
            left("Team · Smol Cloud"),
            left("Save memory and pause"),
            left("2 CPUs · 4.0 GiB"),
        ];
        assert!(
            edges.iter().all(|x| (x - edges[0]).abs() < 0.5),
            "{edges:?}"
        );
        assert!(edges[0] > left("When cloud idles"), "{edges:?}");
    }

    #[test]
    fn a_list_panel_keeps_its_width_from_frame_to_frame() {
        let ctx = egui::Context::default();
        theme(&ctx);
        let mut widths = vec![];
        // A loaded list reaches the panel edge; a loading one stops at its search field.
        for scrolls in [true, false] {
            for _ in 0..4 {
                let mut output = ctx.run_ui(Default::default(), |ui| {
                    let shown = inventory_panel(ui, |ui| {
                        workspace_search(ui, &mut String::new(), "Search");
                        if scrolls {
                            let edge = reach_panel_edge(ui, LIST_MARGIN);
                            egui::ScrollArea::vertical()
                                .auto_shrink([false, false])
                                .content_margin(edge)
                                .show(ui, |ui| ui.label("row"));
                        }
                    });
                    widths.push(shown.response.rect.width());
                });
                output.textures_delta.clear();
            }
        }
        assert_eq!(widths, [248.0; 8]);
    }

    #[test]
    fn a_list_row_sits_as_far_from_the_divider_as_from_the_panel_edge() {
        let ctx = egui::Context::default();
        theme(&ctx);
        let (mut panel, mut row) = (egui::Rect::NOTHING, egui::Rect::NOTHING);
        for _ in 0..2 {
            let mut output = ctx.run_ui(Default::default(), |ui| {
                panel = inventory_panel(ui, |ui| {
                    let edge = reach_panel_edge(ui, LIST_MARGIN);
                    egui::ScrollArea::vertical()
                        .auto_shrink([false, false])
                        .content_margin(edge)
                        .show(ui, |ui| {
                            row =
                                resource_row(ui, true, "web", "Local VM", "running", Icon::Machine)
                                    .rect;
                        });
                })
                .response
                .rect;
            });
            output.textures_delta.clear();
        }
        // The divider line takes the panel's last point.
        assert_eq!(
            row.left() - panel.left(),
            panel.right() - 1.0 - row.right(),
            "{row:?} in {panel:?}"
        );
    }

    #[test]
    fn every_button_shares_one_height() {
        let ctx = egui::Context::default();
        theme(&ctx);
        let mut heights = vec![];
        let mut output = ctx.run_ui(Default::default(), |ui| {
            ui.horizontal(|ui| {
                heights.push(ui.button("Run container").rect.height());
                heights.push(ui.add(primary(ui, "Open project")).rect.height());
                heights.push(ui.menu_button("More", |_| {}).response.rect.height());
                heights.push(ui.add(copy_button("Copy path")).rect.height());
            });
        });
        output.textures_delta.clear();
        assert_eq!(heights, [BUTTON_HEIGHT; 4]);
    }

    #[test]
    fn text_and_action_colors_remain_readable_in_both_appearances() {
        for theme in [egui::Theme::Light, egui::Theme::Dark] {
            let p = Palette::for_theme(theme);
            for text in [p.ink, p.muted, p.green, p.red] {
                for background in [p.base, p.surface, p.sidebar] {
                    assert!(
                        contrast(text, background) >= 4.5,
                        "{theme:?}: {text:?} on {background:?}"
                    );
                }
            }
            assert!(contrast(p.red, p.error_background) >= 4.5);
            // Every filled button's label against its fill, danger ones included.
            for (label, fill) in [
                (p.on_accent, p.accent),
                (p.on_accent, p.red),
                (on_fill(p.red), p.red),
                (on_fill(p.danger_fill), p.danger_fill),
            ] {
                assert!(
                    contrast(label, fill) >= 4.5,
                    "{theme:?}: {label:?} on {fill:?}"
                );
            }
        }
    }
}

//! Colors, type and shared widgets. Spacing sits on a 4 px grid.

use eframe::egui::{
    self, epaint::Shadow, style::HandleShape, Align2, Atom, Color32, CornerRadius, FontData,
    FontDefinitions, FontFamily, FontId, Pos2, Response, RichText, Sense, Stroke, StrokeKind,
    TextStyle, Vec2, WidgetInfo,
};

pub const BG: Color32 = Color32::from_rgb(0x14, 0x16, 0x1a);
pub const CARD: Color32 = Color32::from_rgb(0x1e, 0x21, 0x27);
pub const RAISED: Color32 = Color32::from_rgb(0x2c, 0x30, 0x38);
const RAISED_HOVER: Color32 = Color32::from_rgb(0x36, 0x3b, 0x44);
const HAIRLINE: Color32 = Color32::from_rgb(0x2f, 0x33, 0x3a);
const CONTROL_EDGE: Color32 = Color32::from_rgb(0x42, 0x47, 0x51);

pub const TEXT: Color32 = Color32::from_rgb(0xe8, 0xea, 0xed);
pub const SECONDARY: Color32 = Color32::from_rgb(0xb0, 0xb6, 0xc0);
pub const MUTED: Color32 = Color32::from_rgb(0x91, 0x98, 0xa3);

/// The accent: charge, fuel and anything switched on.
pub const GREEN: Color32 = Color32::from_rgb(0x4c, 0xc3, 0x8a);
/// Waiting or running low.
pub const AMBER: Color32 = Color32::from_rgb(0xe0, 0xac, 0x4a);
/// Faults, errors and stopping the engine.
pub const RED: Color32 = Color32::from_rgb(0xec, 0x6a, 0x6a);

pub const GAP: f32 = 16.0;
pub const PAGE_MARGIN: i8 = 24;
const CARD_PADDING: i8 = 20;
const CONTROL_RADIUS: CornerRadius = CornerRadius::same(8);
const CARD_RADIUS: CornerRadius = CornerRadius::same(12);

pub const META: f32 = 12.0;
pub const BODY: f32 = 14.0;
pub const TITLE: f32 = 16.0;
pub const FIGURE: f32 = 40.0;

fn medium_family() -> FontFamily {
    FontFamily::Name("medium".into())
}

pub fn text(s: impl Into<String>, size: f32, color: Color32) -> RichText {
    RichText::new(s).size(size).color(color)
}

pub fn medium(s: impl Into<String>, size: f32, color: Color32) -> RichText {
    text(s, size, color).family(medium_family())
}

pub fn install(ctx: &egui::Context) {
    let mut fonts = FontDefinitions::default();
    // egui's own fonts stay behind Plex as fallbacks for symbols it lacks
    let fallback = fonts.families[&FontFamily::Proportional].clone();
    for (name, bytes, family) in [
        (
            "plex",
            &include_bytes!("../assets/fonts/IBMPlexSans-Regular.ttf")[..],
            FontFamily::Proportional,
        ),
        (
            "plex-medium",
            &include_bytes!("../assets/fonts/IBMPlexSans-Medium.ttf")[..],
            medium_family(),
        ),
    ] {
        fonts
            .font_data
            .insert(name.into(), FontData::from_static(bytes).into());
        let mut chain = vec![name.to_string()];
        chain.extend(fallback.iter().cloned());
        fonts.families.insert(family, chain);
    }
    ctx.set_fonts(fonts);

    ctx.all_styles_mut(|style| {
        style
            .text_styles
            .insert(TextStyle::Body, FontId::proportional(BODY));
        style
            .text_styles
            .insert(TextStyle::Button, FontId::proportional(BODY));

        style.spacing.item_spacing = Vec2::new(8.0, 0.0);
        style.spacing.button_padding = Vec2::new(12.0, 7.0);
        style.spacing.interact_size.y = 32.0;
        style.spacing.icon_width = 16.0;
        style.spacing.icon_spacing = 8.0;

        let mut v = egui::Visuals::dark();
        v.panel_fill = BG;
        v.window_fill = CARD;
        v.window_stroke = Stroke::new(1.0, HAIRLINE);
        v.window_corner_radius = CARD_RADIUS;
        v.menu_corner_radius = CONTROL_RADIUS;
        v.window_shadow = Shadow {
            offset: [0, 8],
            blur: 24,
            spread: 0,
            color: Color32::from_black_alpha(96),
        };
        v.popup_shadow = v.window_shadow;
        v.text_edit_bg_color = Some(BG);
        v.hyperlink_color = SECONDARY;
        v.selection.bg_fill = Color32::from_rgb(0x2c, 0x58, 0x45);
        v.selection.stroke = Stroke::new(1.0, TEXT);
        v.handle_shape = HandleShape::Circle;
        v.disabled_alpha = 0.7;

        let w = &mut v.widgets;
        w.noninteractive.fg_stroke.color = SECONDARY;
        w.noninteractive.bg_stroke.color = HAIRLINE;
        for (state, fill, stroke) in [
            (&mut w.inactive, RAISED, CONTROL_EDGE),
            (&mut w.hovered, RAISED_HOVER, CONTROL_EDGE),
            // Also the keyboard focus state, so it carries the focus ring
            (&mut w.active, RAISED_HOVER, SECONDARY),
            (&mut w.open, RAISED_HOVER, CONTROL_EDGE),
        ] {
            state.bg_fill = fill;
            state.weak_bg_fill = fill;
            state.bg_stroke = Stroke::new(1.0, stroke);
            state.fg_stroke = Stroke::new(1.5, TEXT);
            state.corner_radius = CONTROL_RADIUS;
            state.expansion = 0.0;
        }
        style.visuals = v;
    });
}

pub fn card(ui: &mut egui::Ui, size: Vec2, add: impl FnOnce(&mut egui::Ui)) {
    egui::Frame::default()
        .fill(CARD)
        .corner_radius(CARD_RADIUS)
        .inner_margin(CARD_PADDING)
        .show(ui, |ui| {
            let inner = (size - Vec2::splat(2.0 * CARD_PADDING as f32)).max(Vec2::splat(40.0));
            ui.set_min_size(inner);
            ui.set_max_size(inner);
            ui.spacing_mut().item_spacing = Vec2::new(8.0, 0.0);
            ui.with_layout(egui::Layout::top_down(egui::Align::Min), |ui| {
                ui.set_min_size(inner);
                add(ui);
            });
        });
}

pub fn card_title(ui: &mut egui::Ui, title: &str) {
    ui.label(text(title, BODY, MUTED));
    ui.add_space(8.0);
}

pub fn dialog(ctx: &egui::Context, title: &str, add: impl FnOnce(&mut egui::Ui)) {
    egui::Window::new(title)
        .title_bar(false)
        .resizable(false)
        .anchor(Align2::CENTER_CENTER, Vec2::ZERO)
        .frame(egui::Frame::window(&ctx.global_style()).inner_margin(24))
        .show(ctx, |ui| {
            ui.set_width(360.0);
            ui.label(medium(title, TITLE, TEXT));
            ui.add_space(8.0);
            add(ui);
        });
}

/// A reading: its name on the left, its value on the right.
pub fn reading(ui: &mut egui::Ui, name: &str, value: impl Into<String>) {
    named_value(ui, name, MUTED, value);
}

fn named_value(ui: &mut egui::Ui, name: &str, name_color: Color32, value: impl Into<String>) {
    ui.scope(|ui| {
        ui.spacing_mut().interact_size.y = 24.0;
        ui.horizontal(|ui| {
            ui.label(text(name, BODY, name_color));
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                ui.add(egui::Label::new(text(value, BODY, TEXT)).wrap());
            });
        });
    });
}

/// The large number of a card with its name above.
pub fn figure(ui: &mut egui::Ui, name: &str, value: impl Into<String>) {
    ui.label(text(name, BODY, MUTED));
    ui.label(medium(value, FIGURE, TEXT));
    ui.add_space(8.0);
}

pub fn dot(ui: &mut egui::Ui, color: Color32) {
    let (rect, _) = ui.allocate_exact_size(Vec2::splat(8.0), Sense::hover());
    ui.painter().circle_filled(rect.center(), 4.0, color);
}

/// Explains the dot in a scan list.
pub fn dot_legend(ui: &mut egui::Ui, meaning: &str) {
    ui.add_space(4.0);
    ui.horizontal(|ui| {
        dot(ui, GREEN);
        ui.label(text(meaning, META, MUTED));
    });
}

/// A filled button. Disabled ones stay readable instead of fading out.
pub fn action_button(
    ui: &mut egui::Ui,
    label: &str,
    min_size: Vec2,
    enabled: bool,
    fill: Color32,
    ink: Color32,
) -> Response {
    ui.scope(|ui| {
        let v = ui.visuals_mut();
        v.disabled_alpha = 1.0;
        let (fill, ink) = if enabled { (fill, ink) } else { (RAISED, ink) };
        for (state, tint) in [
            (&mut v.widgets.noninteractive, 1.0),
            (&mut v.widgets.inactive, 1.0),
            (&mut v.widgets.hovered, 0.9),
            (&mut v.widgets.active, 0.85),
        ] {
            state.weak_bg_fill = BG.lerp_to_gamma(fill, tint);
        }
        ui.add_enabled(
            enabled,
            egui::Button::new((Atom::grow(), medium(label, BODY, ink), Atom::grow()))
                .min_size(min_size),
        )
    })
    .inner
}

/// The one main action of a view.
pub fn primary_button(ui: &mut egui::Ui, label: &str, min_size: Vec2, enabled: bool) -> Response {
    let ink = if enabled { BG } else { SECONDARY };
    action_button(ui, label, min_size, enabled, TEXT, ink)
}

pub fn level_ring(ui: &mut egui::Ui, size: f32, pct: Option<f32>, sub: &str) {
    let (rect, _) = ui.allocate_exact_size(Vec2::splat(size), Sense::hover());
    let painter = ui.painter_at(rect.expand(2.0));
    let c = rect.center();
    let w = 12.0;
    let r = size / 2.0 - w;
    painter.circle_stroke(c, r, Stroke::new(w, RAISED));
    if let Some(pct) = pct {
        let color = if pct > 50.0 {
            GREEN
        } else if pct > 20.0 {
            AMBER
        } else {
            RED
        };
        let frac = (pct / 100.0).clamp(0.0, 1.0);
        let n = (120.0 * frac).ceil().max(2.0) as usize;
        let at = |t: f32| {
            let a = -std::f32::consts::FRAC_PI_2 + std::f32::consts::TAU * frac * t;
            c + r * Vec2::angled(a)
        };
        let pts: Vec<Pos2> = (0..=n).map(|i| at(i as f32 / n as f32)).collect();
        painter.add(egui::Shape::line(pts, Stroke::new(w, color)));
        if frac > 0.0 {
            painter.circle_filled(at(0.0), w / 2.0, color);
            painter.circle_filled(at(1.0), w / 2.0, color);
        }
    }
    let txt = pct.map_or_else(|| "—".into(), |p| format!("{p:.0}%"));
    painter.text(
        c - Vec2::new(0.0, 8.0),
        Align2::CENTER_CENTER,
        txt,
        FontId::new(FIGURE, medium_family()),
        TEXT,
    );
    painter.text(
        c + Vec2::new(0.0, 28.0),
        Align2::CENTER_CENTER,
        sub,
        FontId::proportional(BODY),
        MUTED,
    );
}

/// iOS-style switch. Returns true when clicked.
fn toggle(ui: &mut egui::Ui, name: &str, on: bool, pending: bool) -> bool {
    let (rect, resp) = ui.allocate_exact_size(Vec2::new(40.0, 24.0), Sense::click());
    resp.widget_info(|| WidgetInfo::selected(egui::Role::CheckBox, ui.is_enabled(), on, name));
    let t = ui.ctx().animate_bool_with_time(resp.id, on, 0.15);
    let off = if resp.hovered() {
        Color32::from_rgb(0x4c, 0x52, 0x5d)
    } else {
        Color32::from_rgb(0x41, 0x47, 0x51)
    };
    let fill = if pending {
        AMBER
    } else {
        off.lerp_to_gamma(GREEN, t)
    };
    let painter = ui.painter();
    painter.rect_filled(rect, CornerRadius::same(12), fill);
    let x = egui::lerp(rect.left() + 12.0..=rect.right() - 12.0, t);
    painter.circle_filled(Pos2::new(x, rect.center().y), 9.0, Color32::WHITE);
    if resp.has_focus() {
        painter.rect_stroke(
            rect.expand(2.0),
            CornerRadius::same(14),
            Stroke::new(1.0, SECONDARY),
            StrokeKind::Outside,
        );
    }
    resp.on_hover_cursor(egui::CursorIcon::PointingHand)
        .clicked()
}

pub fn switch_row(ui: &mut egui::Ui, name: &str, on: bool, pending: bool) -> bool {
    ui.horizontal(|ui| {
        ui.set_min_height(40.0);
        ui.label(text(name, BODY, TEXT));
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            toggle(ui, name, on, pending)
        })
        .inner
    })
    .inner
}

/// Returns Some(value) when the user lets go of the slider.
pub fn limit_slider(
    ui: &mut egui::Ui,
    name: &str,
    value: &mut f32,
    range: std::ops::RangeInclusive<f32>,
) -> Option<f32> {
    ui.add_space(8.0);
    named_value(ui, name, TEXT, format!("{value:.0}%"));
    let r = ui
        .scope(|ui| {
            ui.spacing_mut().interact_size.y = 20.0;
            ui.spacing_mut().slider_rail_height = 4.0;
            ui.spacing_mut().slider_width = ui.available_width().max(60.0);
            let v = ui.visuals_mut();
            v.slider_trailing_fill = true;
            v.selection.bg_fill = MUTED;
            for state in [
                &mut v.widgets.inactive,
                &mut v.widgets.hovered,
                &mut v.widgets.active,
            ] {
                state.bg_fill = RAISED;
                state.fg_stroke = Stroke::new(2.0, TEXT);
            }
            ui.add(
                egui::Slider::new(value, range)
                    .step_by(1.0)
                    .show_value(false),
            )
        })
        .inner;
    (r.drag_stopped() || (r.changed() && !r.dragged())).then_some(value.round())
}

/// A clickable line of a scan list: name, address and signal in fixed columns.
pub fn list_row(
    ui: &mut egui::Ui,
    width: f32,
    name: &str,
    address: &str,
    signal: &str,
    likely: bool,
    selected: bool,
) -> Response {
    let (rect, resp) = ui.allocate_exact_size(Vec2::new(width, 40.0), Sense::click());
    resp.widget_info(|| {
        WidgetInfo::selected(
            egui::Role::Button,
            ui.is_enabled(),
            selected,
            format!("{name} {address} {signal}"),
        )
    });
    let fill = if resp.hovered() || selected {
        RAISED_HOVER
    } else {
        RAISED
    };
    let ring = if resp.has_focus() || selected {
        SECONDARY
    } else {
        HAIRLINE
    };
    ui.painter().rect(
        rect,
        CONTROL_RADIUS,
        fill,
        Stroke::new(1.0, ring),
        StrokeKind::Inside,
    );
    let mid = rect.center().y;
    if likely {
        ui.painter()
            .circle_filled(Pos2::new(rect.left() + 16.0, mid), 4.0, GREEN);
    }
    let meta = FontId::proportional(META);
    let right = rect.right() - 16.0;
    ui.painter().text(
        Pos2::new(right, mid),
        Align2::RIGHT_CENTER,
        signal,
        meta.clone(),
        SECONDARY,
    );
    let addr = ui.painter().text(
        Pos2::new(right - 72.0, mid),
        Align2::RIGHT_CENTER,
        address,
        meta,
        SECONDARY,
    );
    let left = rect.left() + 32.0;
    let color = if likely { TEXT } else { SECONDARY };
    let galley = egui::WidgetText::from(text(name, BODY, color)).into_galley(
        ui,
        Some(egui::TextWrapMode::Truncate),
        (addr.left() - 16.0 - left).max(40.0),
        TextStyle::Body,
    );
    let pos = Pos2::new(left, mid - galley.size().y / 2.0);
    ui.painter().galley(pos, galley, color);
    resp.on_hover_cursor(egui::CursorIcon::PointingHand)
}

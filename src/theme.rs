use eframe::egui::{self, Color32, Frame, Margin, Pos2, Rect, Response, RichText, Rounding, Stroke, Vec2};

// ---------------------------------------------------------------------------
// Palette: Obsidian Studio & Warm Titanium
// Deep warm carbon surfaces, alabaster ink, and one deliberate warm-amber accent.
// ---------------------------------------------------------------------------

pub const BG_SIDEBAR: Color32 = Color32::from_rgb(12, 12, 14); // #0C0C0E
pub const BG_CANVAS: Color32 = Color32::from_rgb(17, 17, 19); // #111113
pub const BG_TOPBAR: Color32 = Color32::from_rgb(14, 14, 16); // #0E0E10
pub const BG_SURFACE: Color32 = Color32::from_rgb(24, 24, 28); // #18181C
pub const BG_SURFACE_HOVER: Color32 = Color32::from_rgb(32, 32, 37); // #202025
pub const BG_SURFACE_ACTIVE: Color32 = Color32::from_rgb(39, 39, 45); // #27272D
pub const BG_INPUT: Color32 = Color32::from_rgb(21, 21, 25); // #151519
pub const BG_CODE: Color32 = Color32::from_rgb(13, 13, 16); // #0D0D10
pub const BG_CODE_HEADER: Color32 = Color32::from_rgb(20, 20, 24); // #141418
pub const BG_INLINE_CODE: Color32 = Color32::from_rgb(32, 29, 24); // #201D18

pub const BORDER_SUBTLE: Color32 = Color32::from_rgb(34, 34, 40); // #222228
pub const BORDER_DEFAULT: Color32 = Color32::from_rgb(46, 46, 54); // #2E2E36
pub const BORDER_STRONG: Color32 = Color32::from_rgb(66, 66, 76); // #42424C

pub const TEXT_PRIMARY: Color32 = Color32::from_rgb(244, 244, 246); // #F4F4F6
pub const TEXT_BODY: Color32 = Color32::from_rgb(214, 214, 220); // #D6D6DC
pub const TEXT_MUTED: Color32 = Color32::from_rgb(146, 146, 158); // #92929E
pub const TEXT_FAINT: Color32 = Color32::from_rgb(96, 96, 108); // #60606C

// Deliberate primary accent: Warm Signal Amber / Brushed Brass
pub const ACCENT: Color32 = Color32::from_rgb(229, 169, 82); // #E5A952
pub const ACCENT_HOVER: Color32 = Color32::from_rgb(240, 184, 102); // #F0B866
pub const ACCENT_SOFT: Color32 = Color32::from_rgb(38, 30, 19); // #261E13
pub const ACCENT_BORDER: Color32 = Color32::from_rgb(94, 70, 36); // #5E4624
pub const ACCENT_ON_FILL: Color32 = Color32::from_rgb(17, 17, 19); // #111113

// Inline code highlight (warm sand)
pub const CODE_INLINE_TEXT: Color32 = Color32::from_rgb(232, 194, 126); // #E8C27E

// Semantic status colors (used strictly for genuine runtime/validation state)
pub const STATUS_OK: Color32 = Color32::from_rgb(74, 222, 128); // #4ADE80
pub const STATUS_OK_SOFT: Color32 = Color32::from_rgb(18, 34, 24);
pub const STATUS_OK_BORDER: Color32 = Color32::from_rgb(34, 84, 52);

pub const STATUS_WARN: Color32 = Color32::from_rgb(251, 191, 36); // #FBBF24

pub const STATUS_ERR: Color32 = Color32::from_rgb(248, 113, 113); // #F87171
pub const STATUS_ERR_SOFT: Color32 = Color32::from_rgb(44, 20, 22);
pub const STATUS_ERR_BORDER: Color32 = Color32::from_rgb(120, 42, 46);

// ---------------------------------------------------------------------------
// Typography scale (strict discipline: Display, Heading, Body, UI/Compact)
// ---------------------------------------------------------------------------
pub const SIZE_DISPLAY: f32 = 26.0;
pub const SIZE_HEADING: f32 = 16.5;
pub const SIZE_BODY: f32 = 14.0;
pub const SIZE_UI: f32 = 12.5;
pub const SIZE_MONO: f32 = 12.5;

pub fn apply_silo_theme(ctx: &egui::Context) {
    let mut visuals = egui::Visuals::dark();

    visuals.panel_fill = BG_CANVAS;
    visuals.window_fill = BG_SURFACE;
    visuals.extreme_bg_color = BG_CODE;
    visuals.faint_bg_color = Color32::from_rgb(20, 20, 24);
    visuals.code_bg_color = BG_CODE;

    visuals.override_text_color = Some(TEXT_BODY);
    visuals.hyperlink_color = ACCENT;
    visuals.warn_fg_color = STATUS_WARN;
    visuals.error_fg_color = STATUS_ERR;

    visuals.window_rounding = Rounding::same(12.0);
    visuals.window_stroke = Stroke::new(1.0_f32, BORDER_DEFAULT);
    visuals.window_shadow = egui::epaint::Shadow {
        offset: Vec2::new(0.0, 12.0),
        blur: 32.0,
        spread: 0.0,
        color: Color32::from_black_alpha(120),
    };
    visuals.popup_shadow = egui::epaint::Shadow {
        offset: Vec2::new(0.0, 6.0),
        blur: 18.0,
        spread: 0.0,
        color: Color32::from_black_alpha(100),
    };
    visuals.menu_rounding = Rounding::same(8.0);

    // Non-interactive
    visuals.widgets.noninteractive.bg_fill = BG_SURFACE;
    visuals.widgets.noninteractive.weak_bg_fill = BG_SURFACE;
    visuals.widgets.noninteractive.bg_stroke = Stroke::new(1.0_f32, BORDER_SUBTLE);
    visuals.widgets.noninteractive.fg_stroke = Stroke::new(1.0_f32, TEXT_BODY);
    visuals.widgets.noninteractive.rounding = Rounding::same(8.0);

    // Inactive interactive
    visuals.widgets.inactive.bg_fill = BG_SURFACE;
    visuals.widgets.inactive.weak_bg_fill = BG_SURFACE;
    visuals.widgets.inactive.bg_stroke = Stroke::new(1.0_f32, BORDER_DEFAULT);
    visuals.widgets.inactive.fg_stroke = Stroke::new(1.0_f32, TEXT_PRIMARY);
    visuals.widgets.inactive.rounding = Rounding::same(8.0);

    // Hovered
    visuals.widgets.hovered.bg_fill = BG_SURFACE_HOVER;
    visuals.widgets.hovered.weak_bg_fill = BG_SURFACE_HOVER;
    visuals.widgets.hovered.bg_stroke = Stroke::new(1.0_f32, BORDER_STRONG);
    visuals.widgets.hovered.fg_stroke = Stroke::new(1.0_f32, TEXT_PRIMARY);
    visuals.widgets.hovered.rounding = Rounding::same(8.0);
    visuals.widgets.hovered.expansion = 0.0;

    // Active / pressed
    visuals.widgets.active.bg_fill = BG_SURFACE_ACTIVE;
    visuals.widgets.active.weak_bg_fill = BG_SURFACE_ACTIVE;
    visuals.widgets.active.bg_stroke = Stroke::new(1.0_f32, ACCENT_BORDER);
    visuals.widgets.active.fg_stroke = Stroke::new(1.0_f32, TEXT_PRIMARY);
    visuals.widgets.active.rounding = Rounding::same(8.0);
    visuals.widgets.active.expansion = 0.0;

    // Open combo/popup
    visuals.widgets.open.bg_fill = BG_SURFACE_ACTIVE;
    visuals.widgets.open.weak_bg_fill = BG_SURFACE_ACTIVE;
    visuals.widgets.open.bg_stroke = Stroke::new(1.0_f32, ACCENT_BORDER);
    visuals.widgets.open.fg_stroke = Stroke::new(1.0_f32, TEXT_PRIMARY);
    visuals.widgets.open.rounding = Rounding::same(8.0);

    // Text selection
    visuals.selection.bg_fill = Color32::from_rgba_unmultiplied(229, 169, 82, 55);
    visuals.selection.stroke = Stroke::new(1.0_f32, ACCENT);

    ctx.set_visuals(visuals);

    let mut style = (*ctx.style()).clone();
    style.spacing.item_spacing = Vec2::new(8.0, 8.0);
    style.spacing.button_padding = Vec2::new(10.0, 6.0);
    style.spacing.window_margin = Margin::same(16.0);
    style.spacing.scroll.bar_width = 5.0;
    style.spacing.scroll.bar_inner_margin = 3.0;
    style.spacing.scroll.bar_outer_margin = 2.0;
    style.spacing.scroll.floating = true;
    style.spacing.combo_height = 240.0;
    style.interaction.tooltip_delay = 0.35;

    let mut text_styles = std::collections::BTreeMap::new();
    text_styles.insert(
        egui::TextStyle::Heading,
        egui::FontId::new(SIZE_HEADING, egui::FontFamily::Name("bold".into())),
    );
    text_styles.insert(
        egui::TextStyle::Body,
        egui::FontId::new(SIZE_BODY, egui::FontFamily::Proportional),
    );
    text_styles.insert(
        egui::TextStyle::Monospace,
        egui::FontId::new(SIZE_MONO, egui::FontFamily::Monospace),
    );
    text_styles.insert(
        egui::TextStyle::Button,
        egui::FontId::new(SIZE_UI, egui::FontFamily::Proportional),
    );
    text_styles.insert(
        egui::TextStyle::Small,
        egui::FontId::new(SIZE_UI, egui::FontFamily::Proportional),
    );
    style.text_styles = text_styles;

    ctx.set_style(style);
}

// ---------------------------------------------------------------------------
// Crisp Painted Vector Icons (zero Unicode tofu on Linux/Windows/macOS)
// ---------------------------------------------------------------------------

/// Geometric Silo vault monolith mark (outer diamond + inner core)
pub fn draw_silo_mark(painter: &egui::Painter, center: Pos2, radius: f32, color: Color32) {
    let outer = vec![
        Pos2::new(center.x, center.y - radius),
        Pos2::new(center.x + radius, center.y),
        Pos2::new(center.x, center.y + radius),
        Pos2::new(center.x - radius, center.y),
    ];
    painter.add(egui::Shape::closed_line(outer, Stroke::new(1.6_f32, color)));

    let inner_r = radius * 0.42;
    let inner = vec![
        Pos2::new(center.x, center.y - inner_r),
        Pos2::new(center.x + inner_r, center.y),
        Pos2::new(center.x, center.y + inner_r),
        Pos2::new(center.x - inner_r, center.y),
    ];
    painter.add(egui::Shape::convex_polygon(inner, color, Stroke::NONE));
}

/// Sidebar panel toggle icon
pub fn draw_sidebar_icon(painter: &egui::Painter, rect: Rect, color: Color32, is_open: bool) {
    let r = rect.shrink(2.0);
    painter.rect_stroke(r, Rounding::same(2.5), Stroke::new(1.3_f32, color));
    let split_x = r.left() + r.width() * 0.36;
    painter.line_segment(
        [Pos2::new(split_x, r.top() + 1.0), Pos2::new(split_x, r.bottom() - 1.0)],
        Stroke::new(1.3_f32, color),
    );
    if is_open {
        let fill_rect = Rect::from_min_max(
            Pos2::new(r.left() + 1.5, r.top() + 1.5),
            Pos2::new(split_x - 1.0, r.bottom() - 1.5),
        );
        painter.rect_filled(fill_rect, Rounding::same(1.0), color.linear_multiply(0.45));
    }
}

/// Terminal / logs icon (>_)
pub fn draw_terminal_icon(painter: &egui::Painter, rect: Rect, color: Color32) {
    let r = rect.shrink(2.0);
    painter.rect_stroke(r, Rounding::same(2.5), Stroke::new(1.3_f32, color));
    let cx = r.left() + r.width() * 0.28;
    let cy = r.center().y;
    let s = Stroke::new(1.3_f32, color);
    painter.line_segment([Pos2::new(cx, cy - 2.5), Pos2::new(cx + 3.0, cy)], s);
    painter.line_segment([Pos2::new(cx + 3.0, cy), Pos2::new(cx, cy + 2.5)], s);
    painter.line_segment(
        [
            Pos2::new(r.left() + r.width() * 0.56, cy + 2.2),
            Pos2::new(r.right() - 2.8, cy + 2.2),
        ],
        s,
    );
}

/// Sliders / settings icon
pub fn draw_settings_icon(painter: &egui::Painter, rect: Rect, color: Color32) {
    let r = rect.shrink(2.5);
    let s = Stroke::new(1.3_f32, color);
    let ys = [
        r.top() + r.height() * 0.2,
        r.center().y,
        r.bottom() - r.height() * 0.2,
    ];
    let knobs = [0.68, 0.32, 0.60];
    for (y, kx) in ys.iter().zip(knobs.iter()) {
        painter.line_segment([Pos2::new(r.left(), *y), Pos2::new(r.right(), *y)], s);
        let cx = r.left() + r.width() * kx;
        painter.circle_filled(Pos2::new(cx, *y), 2.0, color);
    }
}

/// Crisp plus icon
pub fn draw_plus_icon(painter: &egui::Painter, rect: Rect, color: Color32) {
    let c = rect.center();
    let arm = rect.width().min(rect.height()) * 0.32;
    let s = Stroke::new(1.5_f32, color);
    painter.line_segment([Pos2::new(c.x - arm, c.y), Pos2::new(c.x + arm, c.y)], s);
    painter.line_segment([Pos2::new(c.x, c.y - arm), Pos2::new(c.x, c.y + arm)], s);
}

/// Crisp search magnifying glass
pub fn draw_search_icon(painter: &egui::Painter, rect: Rect, color: Color32) {
    let c = Pos2::new(rect.center().x - 1.2, rect.center().y - 1.2);
    let rad = rect.width().min(rect.height()) * 0.28;
    let s = Stroke::new(1.3_f32, color);
    painter.circle_stroke(c, rad, s);
    let start = Pos2::new(c.x + rad * 0.72, c.y + rad * 0.72);
    let end = Pos2::new(rect.right() - 2.0, rect.bottom() - 2.0);
    painter.line_segment([start, end], s);
}

/// Server / host icon
pub fn draw_server_icon(painter: &egui::Painter, rect: Rect, color: Color32) {
    let r = rect.shrink(2.0);
    let h = r.height() * 0.42;
    let top = Rect::from_min_size(r.min, Vec2::new(r.width(), h));
    let bot = Rect::from_min_size(Pos2::new(r.left(), r.bottom() - h), Vec2::new(r.width(), h));
    let s = Stroke::new(1.25_f32, color);
    painter.rect_stroke(top, Rounding::same(2.0), s);
    painter.rect_stroke(bot, Rounding::same(2.0), s);
    painter.circle_filled(Pos2::new(top.left() + 3.0, top.center().y), 1.0, color);
    painter.circle_filled(Pos2::new(bot.left() + 3.0, bot.center().y), 1.0, color);
}

/// Shield icon for Context & Privacy
pub fn draw_shield_icon(painter: &egui::Painter, rect: Rect, color: Color32) {
    let r = rect.shrink(2.0);
    let pts = vec![
        Pos2::new(r.center().x, r.top()),
        Pos2::new(r.right(), r.top() + r.height() * 0.22),
        Pos2::new(r.right() - r.width() * 0.12, r.top() + r.height() * 0.68),
        Pos2::new(r.center().x, r.bottom()),
        Pos2::new(r.left() + r.width() * 0.12, r.top() + r.height() * 0.68),
        Pos2::new(r.left(), r.top() + r.height() * 0.22),
    ];
    painter.add(egui::Shape::closed_line(pts, Stroke::new(1.3_f32, color)));
}

/// Padlock icon for Security Vault
pub fn draw_lock_icon(painter: &egui::Painter, rect: Rect, color: Color32) {
    let r = rect.shrink(2.0);
    let body = Rect::from_min_max(
        Pos2::new(r.left() + 1.0, r.top() + r.height() * 0.44),
        Pos2::new(r.right() - 1.0, r.bottom()),
    );
    let s = Stroke::new(1.3_f32, color);
    painter.rect_stroke(body, Rounding::same(2.0), s);
    let shackle_w = body.width() * 0.52;
    let sx = r.center().x - shackle_w * 0.5;
    let sy_bot = body.top();
    let sy_top = r.top() + 1.0;
    painter.line_segment([Pos2::new(sx, sy_bot), Pos2::new(sx, sy_top + 2.0)], s);
    painter.line_segment(
        [
            Pos2::new(sx + shackle_w, sy_bot),
            Pos2::new(sx + shackle_w, sy_top + 2.0),
        ],
        s,
    );
    painter.line_segment(
        [
            Pos2::new(sx, sy_top + 2.0),
            Pos2::new(sx + shackle_w, sy_top + 2.0),
        ],
        s,
    );
}

/// Upward send arrow
pub fn draw_send_icon(painter: &egui::Painter, rect: Rect, color: Color32) {
    let c = rect.center();
    let half = rect.height() * 0.30;
    let s = Stroke::new(1.7_f32, color);
    painter.line_segment([Pos2::new(c.x, c.y + half), Pos2::new(c.x, c.y - half)], s);
    painter.line_segment(
        [Pos2::new(c.x - half * 0.75, c.y - half * 0.15), Pos2::new(c.x, c.y - half)],
        s,
    );
    painter.line_segment(
        [Pos2::new(c.x + half * 0.75, c.y - half * 0.15), Pos2::new(c.x, c.y - half)],
        s,
    );
}

/// Rounded square stop icon
pub fn draw_stop_icon(painter: &egui::Painter, rect: Rect, color: Color32) {
    let r = Rect::from_center_size(rect.center(), Vec2::splat(rect.width().min(rect.height()) * 0.44));
    painter.rect_filled(r, Rounding::same(2.0), color);
}

/// Image frame icon
pub fn draw_image_icon(painter: &egui::Painter, rect: Rect, color: Color32) {
    let r = rect.shrink(2.0);
    let s = Stroke::new(1.25_f32, color);
    painter.rect_stroke(r, Rounding::same(2.0), s);
    painter.circle_filled(
        Pos2::new(r.left() + r.width() * 0.30, r.top() + r.height() * 0.32),
        1.2,
        color,
    );
    painter.line_segment(
        [
            Pos2::new(r.left() + 1.5, r.bottom() - 2.0),
            Pos2::new(r.left() + r.width() * 0.45, r.center().y),
        ],
        s,
    );
    painter.line_segment(
        [
            Pos2::new(r.left() + r.width() * 0.45, r.center().y),
            Pos2::new(r.right() - 1.5, r.bottom() - 2.0),
        ],
        s,
    );
}

/// Crisp close X icon
pub fn draw_close_icon(painter: &egui::Painter, rect: Rect, color: Color32) {
    let c = rect.center();
    let arm = rect.width().min(rect.height()) * 0.26;
    let s = Stroke::new(1.4_f32, color);
    painter.line_segment(
        [Pos2::new(c.x - arm, c.y - arm), Pos2::new(c.x + arm, c.y + arm)],
        s,
    );
    painter.line_segment(
        [Pos2::new(c.x + arm, c.y - arm), Pos2::new(c.x - arm, c.y + arm)],
        s,
    );
}

// ---------------------------------------------------------------------------
// Reusable UI Primitives
// ---------------------------------------------------------------------------

pub fn icon_button(
    ui: &mut egui::Ui,
    size: Vec2,
    active: bool,
    tooltip: &str,
    draw_icon: impl FnOnce(&egui::Painter, Rect, Color32),
) -> Response {
    let (rect, resp) = ui.allocate_exact_size(size, egui::Sense::click());
    let hovered = resp.hovered();

    let bg = if active {
        ACCENT_SOFT
    } else if hovered {
        BG_SURFACE_HOVER
    } else {
        Color32::TRANSPARENT
    };
    let stroke = if active {
        Stroke::new(1.0_f32, ACCENT_BORDER)
    } else if hovered {
        Stroke::new(1.0_f32, BORDER_SUBTLE)
    } else {
        Stroke::NONE
    };
    let fg = if active {
        ACCENT
    } else if hovered {
        TEXT_PRIMARY
    } else {
        TEXT_MUTED
    };

    ui.painter().rect(rect, Rounding::same(7.0), bg, stroke);
    let icon_rect = Rect::from_center_size(rect.center(), Vec2::splat(16.0));
    draw_icon(ui.painter(), icon_rect, fg);

    if tooltip.is_empty() {
        resp
    } else {
        resp.on_hover_text(tooltip)
    }
}

pub fn ghost_button(ui: &mut egui::Ui, label: &str, active: bool) -> Response {
    let text_color = if active { ACCENT } else { TEXT_MUTED };
    let fill = if active { ACCENT_SOFT } else { Color32::TRANSPARENT };
    let stroke = if active {
        Stroke::new(1.0_f32, ACCENT_BORDER)
    } else {
        Stroke::NONE
    };

    ui.add(
        egui::Button::new(RichText::new(label).color(text_color).size(SIZE_UI))
            .fill(fill)
            .stroke(stroke)
            .rounding(Rounding::same(6.0)),
    )
}

pub fn subtle_button(ui: &mut egui::Ui, label: &str) -> Response {
    ui.add(
        egui::Button::new(RichText::new(label).color(TEXT_BODY).size(SIZE_UI))
            .fill(BG_SURFACE)
            .stroke(Stroke::new(1.0_f32, BORDER_DEFAULT))
            .rounding(Rounding::same(7.0)),
    )
}

pub fn primary_button(ui: &mut egui::Ui, label: &str, enabled: bool, min_size: Vec2) -> Response {
    let (fill, text_col, stroke) = if enabled {
        (ACCENT, ACCENT_ON_FILL, Stroke::NONE)
    } else {
        (BG_SURFACE_HOVER, TEXT_FAINT, Stroke::new(1.0_f32, BORDER_SUBTLE))
    };

    ui.add_enabled(
        enabled,
        egui::Button::new(RichText::new(label).color(text_col).strong().size(SIZE_UI))
            .fill(fill)
            .stroke(stroke)
            .rounding(Rounding::same(8.0))
            .min_size(min_size),
    )
}

pub fn danger_confirm_button(ui: &mut egui::Ui, label: &str, confirm: bool) -> Response {
    let (fill, stroke, text_col) = if confirm {
        (STATUS_ERR_SOFT, Stroke::new(1.0_f32, STATUS_ERR_BORDER), STATUS_ERR)
    } else {
        (Color32::TRANSPARENT, Stroke::NONE, TEXT_MUTED)
    };
    ui.add(
        egui::Button::new(RichText::new(label).color(text_col).size(SIZE_UI))
            .fill(fill)
            .stroke(stroke)
            .rounding(Rounding::same(6.0)),
    )
}

pub fn toggle_chip(ui: &mut egui::Ui, label: &str, active: bool, tooltip: &str) -> Response {
    let (fill, stroke, text_col) = if active {
        (ACCENT_SOFT, Stroke::new(1.0_f32, ACCENT_BORDER), ACCENT)
    } else {
        (Color32::TRANSPARENT, Stroke::new(1.0_f32, BORDER_SUBTLE), TEXT_MUTED)
    };

    let resp = ui.add(
        egui::Button::new(RichText::new(label).color(text_col).size(SIZE_UI))
            .fill(fill)
            .stroke(stroke)
            .rounding(Rounding::same(7.0)),
    );
    if tooltip.is_empty() {
        resp
    } else {
        resp.on_hover_text(tooltip)
    }
}

pub fn surface_section(ui: &mut egui::Ui, add_contents: impl FnOnce(&mut egui::Ui)) {
    Frame::none()
        .fill(BG_INPUT)
        .stroke(Stroke::new(1.0_f32, BORDER_SUBTLE))
        .rounding(Rounding::same(10.0))
        .inner_margin(Margin::same(14.0))
        .show(ui, add_contents);
}

pub fn section_heading(ui: &mut egui::Ui, text: &str) {
    ui.label(
        RichText::new(text)
            .color(TEXT_PRIMARY)
            .strong()
            .size(SIZE_BODY),
    );
}

pub fn muted_caption(ui: &mut egui::Ui, text: &str) {
    ui.label(RichText::new(text).color(TEXT_MUTED).size(SIZE_UI));
}

pub fn hairline_divider(ui: &mut egui::Ui) {
    let avail = ui.available_width().max(1.0);
    let (rect, _) = ui.allocate_exact_size(Vec2::new(avail, 1.0), egui::Sense::hover());
    ui.painter().rect_filled(rect, 0.0, BORDER_SUBTLE);
}

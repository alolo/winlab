// Runtime visual theme — QLab-inspired, with Dark / Light / Black / Custom presets.
use crate::config::{AppearanceSettings, ThemePreset, UiDesign};
use egui::{Color32, CornerRadius, Shadow, Stroke, Style};
use once_cell::sync::Lazy;
use parking_lot::RwLock;

#[derive(Debug, Clone, Copy)]
struct ThemePalette {
    bg_dark: Color32,
    bg_panel: Color32,
    bg_row: Color32,
    bg_row_alt: Color32,
    bg_selected: Color32,
    bg_active: Color32,
    bg_paused: Color32,
    hovered: Color32,
    accent: Color32,
    accent2: Color32,
    text: Color32,
    text_dim: Color32,
    text_active: Color32,
    border: Color32,
    field_border: Color32,
    group_outline: Color32,
    button_bg: Color32,
    input_bg: Color32,
    go_btn: Color32,
    stop_btn: Color32,
    pause_btn: Color32,
    wave_fill: Color32,
    marker_start: Color32,
    marker_loop: Color32,
    loop_region: Color32,
    volume_automation: Color32,
    marker_end: Color32,
    dark_mode: bool,
    is_custom: bool,
}

impl ThemePalette {
    fn dark() -> Self {
        Self {
            bg_dark: Color32::from_rgb(18, 18, 22),
            bg_panel: Color32::from_rgb(26, 26, 32),
            bg_row: Color32::from_rgb(32, 32, 40),
            bg_row_alt: Color32::from_rgb(28, 28, 36),
            bg_selected: Color32::from_rgb(40, 80, 140),
            bg_active: Color32::from_rgb(20, 100, 60),
            bg_paused: Color32::from_rgb(100, 80, 20),
            hovered: Color32::from_rgb(50, 50, 65),
            accent: Color32::from_rgb(90, 170, 255),
            accent2: Color32::from_rgb(60, 220, 130),
            text: Color32::from_rgb(220, 220, 230),
            // Muted labels remain legible on selected, active and paused rows too.
            text_dim: Color32::from_rgb(205, 205, 215),
            text_active: Color32::from_rgb(80, 255, 140),
            border: Color32::from_rgb(50, 50, 65),
            field_border: Color32::WHITE,
            group_outline: Color32::from_rgb(60, 220, 130),
            button_bg: Color32::from_rgb(42, 45, 54),
            input_bg: Color32::from_rgb(15, 16, 21),
            go_btn: Color32::from_rgb(40, 180, 80),
            stop_btn: Color32::from_rgb(200, 50, 50),
            pause_btn: Color32::from_rgb(200, 160, 30),
            wave_fill: Color32::from_rgb(60, 140, 220),
            marker_start: Color32::from_rgb(60, 220, 130),
            marker_loop: Color32::from_rgb(255, 180, 40),
            loop_region: Color32::from_rgb(75, 155, 245),
            volume_automation: Color32::from_rgb(80, 225, 175),
            marker_end: Color32::from_rgb(255, 119, 119),
            dark_mode: true,
            is_custom: false,
        }
    }

    fn light() -> Self {
        Self {
            // Warm off-white surfaces reduce the stark white contrast while
            // preserving clear separation between rows and editable fields.
            bg_dark: Color32::from_rgb(252, 252, 237), // #fcfced
            bg_panel: Color32::from_rgb(252, 252, 237),
            bg_row: Color32::from_rgb(247, 247, 230),
            bg_row_alt: Color32::from_rgb(240, 240, 222),
            bg_selected: Color32::from_rgb(210, 228, 248),
            bg_active: Color32::from_rgb(225, 244, 232),
            bg_paused: Color32::from_rgb(250, 241, 218),
            hovered: Color32::from_rgb(232, 232, 216),
            accent: Color32::from_rgb(40, 105, 190),
            accent2: Color32::from_rgb(30, 145, 90),
            text: Color32::from_rgb(32, 36, 42),
            text_dim: Color32::from_rgb(91, 100, 112),
            text_active: Color32::from_rgb(20, 125, 70),
            border: Color32::from_rgb(202, 209, 218),
            field_border: Color32::BLACK,
            group_outline: Color32::from_rgb(30, 145, 90),
            button_bg: Color32::from_rgb(230, 234, 240),
            input_bg: Color32::from_rgb(255, 255, 227),
            go_btn: Color32::from_rgb(35, 145, 75),
            stop_btn: Color32::from_rgb(185, 55, 55),
            pause_btn: Color32::from_rgb(170, 120, 20),
            wave_fill: Color32::from_rgb(70, 125, 195),
            // Darker marker hues keep their small labels readable on the light waveform.
            marker_start: Color32::from_rgb(0, 100, 60),
            marker_loop: Color32::from_rgb(138, 79, 0),
            loop_region: Color32::from_rgb(45, 115, 205),
            volume_automation: Color32::from_rgb(0, 145, 115),
            marker_end: Color32::from_rgb(190, 55, 55),
            dark_mode: false,
            is_custom: false,
        }
    }

    fn black() -> Self {
        let mut palette = Self::dark();
        palette.bg_dark = Color32::BLACK;
        palette.bg_panel = Color32::from_rgb(8, 8, 8);
        palette.bg_row = Color32::from_rgb(18, 18, 18);
        palette.bg_row_alt = Color32::from_rgb(11, 11, 11);
        palette.bg_selected = Color32::from_rgb(42, 58, 78);
        palette.bg_active = Color32::from_rgb(20, 48, 30);
        palette.bg_paused = Color32::from_rgb(52, 42, 18);
        palette.hovered = Color32::from_rgb(35, 35, 35);
        palette.text = Color32::from_rgb(245, 245, 245);
        palette.text_dim = Color32::from_rgb(180, 180, 180);
        palette.border = Color32::from_rgb(48, 48, 48);
        palette.button_bg = Color32::from_rgb(28, 28, 28);
        palette.input_bg = Color32::from_rgb(8, 8, 8);
        palette.loop_region = Color32::from_rgb(75, 155, 245);
        palette.volume_automation = Color32::from_rgb(80, 225, 175);
        palette.dark_mode = true;
        palette
    }

    fn from_settings(settings: &AppearanceSettings) -> Self {
        match settings.preset {
            ThemePreset::Dark => Self::dark(),
            ThemePreset::Light => Self::light(),
            ThemePreset::Black => Self::black(),
            ThemePreset::Custom => {
                let mut palette = Self::dark();
                palette.is_custom = true;
                palette.bg_dark = rgb(settings.window_color);
                palette.bg_panel = rgb(settings.panel_color);
                palette.text = rgb(settings.text_color);
                palette.text_dim = rgb(settings.muted_text_color);
                palette.loop_region = rgb(settings.loop_region_color);
                palette.button_bg = rgb(settings.button_color);
                palette.input_bg = rgb(settings.input_color);
                palette.go_btn = rgb(settings.go_button_color);
                palette.stop_btn = rgb(settings.stop_button_color);
                palette.pause_btn = rgb(settings.pause_button_color);
                palette.dark_mode = luminance(palette.bg_dark) < 128.0;
                // In Custom, choose the outline from the actual field fill so
                // it remains visible even when window and input surfaces differ.
                palette.field_border = if luminance(palette.input_bg) < 128.0 {
                    Color32::WHITE
                } else {
                    Color32::BLACK
                };
                let blend = |base: Color32, tint: Color32, amount: f32| mix(base, tint, amount);
                palette.bg_row = blend(palette.bg_panel, palette.text, 0.045);
                palette.bg_row_alt = blend(palette.bg_panel, palette.text, 0.075);
                palette.hovered = blend(palette.bg_panel, palette.text, 0.12);
                palette.border = blend(palette.bg_panel, palette.text, 0.20);
                palette.group_outline = rgb(settings.group_outline_color);
                palette.bg_selected = blend(palette.bg_panel, palette.accent, 0.28);
                palette.bg_active = blend(palette.bg_panel, palette.accent2, 0.16);
                palette.bg_paused = blend(palette.bg_panel, palette.pause_btn, 0.16);
                palette
            }
        }
    }
}

fn rgb(value: [u8; 3]) -> Color32 {
    Color32::from_rgb(value[0], value[1], value[2])
}

fn with_alpha(color: Color32, alpha: u8) -> Color32 {
    Color32::from_rgba_unmultiplied(color.r(), color.g(), color.b(), alpha)
}

fn luminance(color: Color32) -> f32 {
    0.2126 * color.r() as f32 + 0.7152 * color.g() as f32 + 0.0722 * color.b() as f32
}

fn mix(a: Color32, b: Color32, amount: f32) -> Color32 {
    let t = amount.clamp(0.0, 1.0);
    let channel =
        |left: u8, right: u8| (left as f32 + (right as f32 - left as f32) * t).round() as u8;
    Color32::from_rgb(
        channel(a.r(), b.r()),
        channel(a.g(), b.g()),
        channel(a.b(), b.b()),
    )
}

/// Composite a translucent UI surface over the content behind it.
/// Color32 stores premultiplied RGB channels, so the foreground channels
/// already include alpha and must not be multiplied by it a second time.
fn composite_over(background: Color32, foreground: Color32) -> Color32 {
    let inverse_alpha = 255_u16 - u16::from(foreground.a());
    let channel = |front: u8, back: u8| {
        let background_contribution = (u16::from(back) * inverse_alpha + 127) / 255;
        (u16::from(front) + background_contribution).min(255) as u8
    };
    Color32::from_rgb(
        channel(foreground.r(), background.r()),
        channel(foreground.g(), background.g()),
        channel(foreground.b(), background.b()),
    )
}

/// Surfaces on which ordinary UI text and state indicators can appear.
/// Includes Material surfaces and Liquid Glass surfaces composited over both
/// black and white backdrops, bounding the possible desktop/window underlay.
fn theme_surfaces(palette: ThemePalette) -> [Color32; 31] {
    let input_hover = mix(palette.input_bg, palette.accent, 0.10);
    let input_active = mix(palette.input_bg, palette.accent, 0.16);

    let black_window = composite_over(Color32::BLACK, palette.bg_dark);
    let black_panel = composite_over(black_window, palette.bg_panel);
    let black_row = composite_over(black_panel, palette.bg_row);
    let black_alternate_row = composite_over(black_panel, palette.bg_row_alt);
    let black_button = composite_over(black_panel, palette.button_bg);

    let white_window = composite_over(Color32::WHITE, palette.bg_dark);
    let white_panel = composite_over(white_window, palette.bg_panel);
    let white_row = composite_over(white_panel, palette.bg_row);
    let white_alternate_row = composite_over(white_panel, palette.bg_row_alt);
    let white_button = composite_over(white_panel, palette.button_bg);

    [
        palette.bg_selected,
        palette.bg_active,
        palette.bg_paused,
        palette.hovered,
        palette.input_bg,
        input_hover,
        input_active,
        black_window,
        black_panel,
        black_row,
        black_alternate_row,
        palette.bg_selected,
        palette.bg_active,
        palette.bg_paused,
        palette.hovered,
        black_button,
        palette.input_bg,
        input_hover,
        input_active,
        white_window,
        white_panel,
        white_row,
        white_alternate_row,
        palette.bg_selected,
        palette.bg_active,
        palette.bg_paused,
        palette.hovered,
        white_button,
        palette.input_bg,
        input_hover,
        input_active,
    ]
}

fn meets_theme_contrast(palette: ThemePalette, foreground: Color32, minimum: f32) -> bool {
    theme_surfaces(palette)
        .into_iter()
        .all(|background| contrast_ratio(foreground, background) >= minimum)
}

fn first_theme_color_meeting_contrast(
    palette: ThemePalette,
    candidates: impl IntoIterator<Item = Color32>,
    minimum: f32,
    fallback: Color32,
) -> Color32 {
    candidates
        .into_iter()
        .find(|candidate| meets_theme_contrast(palette, *candidate, minimum))
        .unwrap_or(fallback)
}

static ACTIVE_PALETTE: Lazy<RwLock<ThemePalette>> = Lazy::new(|| RwLock::new(ThemePalette::dark()));
static ACTIVE_FONT_SCALE: Lazy<RwLock<f32>> = Lazy::new(|| RwLock::new(1.0));

pub struct Theme;

impl Theme {
    fn palette() -> ThemePalette {
        *ACTIVE_PALETTE.read()
    }

    pub fn is_custom() -> bool {
        Self::palette().is_custom
    }

    /// Current text/Cue List scale factor (1.0 = 100%).
    pub fn font_scale() -> f32 {
        *ACTIVE_FONT_SCALE.read()
    }

    /// Scale an explicitly sized text run. RichText::size() bypasses the
    /// default TextStyle sizes, so explicit sizes use this helper.
    pub fn scaled_font_size(base_size: f32) -> f32 {
        base_size * Self::font_scale()
    }

    /// Scale event-row geometry using the same preference as typography.
    pub fn scaled_event_size(base_size: f32) -> f32 {
        base_size * Self::font_scale()
    }

    pub fn apply(ctx: &egui::Context, appearance: &AppearanceSettings) {
        let mut palette = ThemePalette::from_settings(appearance);
        let glass = appearance.design == UiDesign::LiquidGlass;
        if glass {
            palette.bg_dark = with_alpha(palette.bg_dark, 244);
            palette.bg_panel = with_alpha(palette.bg_panel, 236);
            palette.bg_row = with_alpha(palette.bg_row, 224);
            palette.bg_row_alt = with_alpha(palette.bg_row_alt, 218);
            palette.button_bg = with_alpha(palette.button_bg, 228);
        }
        *ACTIVE_PALETTE.write() = palette;

        // Scale typography only. Do not use Context::set_zoom_factor here:
        // toolbar buttons, icon textures, faders and other control geometry
        // must retain their established physical dimensions.
        let font_scale = appearance
            .ui_scale
            .factor(appearance.custom_ui_scale_percent);
        *ACTIVE_FONT_SCALE.write() = font_scale;

        let mut style = Style::default();
        for font_id in style.text_styles.values_mut() {
            font_id.size *= font_scale;
        }
        let radius = if glass { 12 } else { 4 };
        let control_radius = CornerRadius::same(radius);
        style.visuals.dark_mode = palette.dark_mode;
        style.visuals.window_corner_radius = CornerRadius::same(if glass { 14 } else { 8 });
        style.visuals.widgets.noninteractive.corner_radius = control_radius;
        style.visuals.widgets.inactive.corner_radius = control_radius;
        style.visuals.widgets.hovered.corner_radius = control_radius;
        style.visuals.widgets.active.corner_radius = control_radius;
        style.visuals.widgets.open.corner_radius = control_radius;

        let muted_text_color = if palette.is_custom {
            palette.text_dim
        } else {
            first_theme_color_meeting_contrast(
                palette,
                [palette.text_dim, palette.text],
                4.5,
                palette.text,
            )
        };
        let accent_text_color = if palette.is_custom {
            palette.accent
        } else {
            first_theme_color_meeting_contrast(
                palette,
                [
                    palette.accent,
                    Color32::from_rgb(176, 213, 255),
                    Color32::from_rgb(25, 75, 140),
                    palette.text,
                ],
                4.5,
                palette.text,
            )
        };
        let selection_outline_color = if palette.is_custom {
            palette.accent
        } else {
            first_theme_color_meeting_contrast(
                palette,
                [
                    palette.accent,
                    Color32::from_rgb(176, 213, 255),
                    Color32::from_rgb(25, 75, 140),
                    palette.text,
                    Color32::WHITE,
                    Color32::from_rgb(35, 40, 48),
                ],
                3.0,
                palette.text,
            )
        };

        style.visuals.panel_fill = palette.bg_panel;
        style.visuals.window_fill = palette.bg_dark;
        style.visuals.extreme_bg_color = palette.input_bg;
        style.visuals.faint_bg_color = palette.bg_row_alt;
        style.visuals.code_bg_color = palette.input_bg;
        style.visuals.override_text_color = Some(palette.text);
        style.visuals.window_shadow = Shadow::NONE;
        style.visuals.window_stroke = Stroke::new(
            if glass { 1.4_f32 } else { 1.0_f32 },
            if glass {
                with_alpha(palette.accent, 150)
            } else {
                palette.border
            },
        );
        style.visuals.hyperlink_color = accent_text_color;

        style.visuals.widgets.noninteractive.bg_fill = palette.bg_row;
        style.visuals.widgets.noninteractive.fg_stroke = Stroke::new(1.0_f32, muted_text_color);
        style.visuals.widgets.inactive.bg_fill = palette.button_bg;
        style.visuals.widgets.inactive.weak_bg_fill = palette.button_bg;
        style.visuals.widgets.inactive.fg_stroke = Stroke::new(1.0_f32, palette.text);
        style.visuals.widgets.hovered.bg_fill = palette.hovered;
        style.visuals.widgets.hovered.weak_bg_fill = palette.hovered;
        style.visuals.widgets.hovered.fg_stroke = Stroke::new(1.5_f32, accent_text_color);
        style.visuals.widgets.active.bg_fill = palette.bg_selected;
        style.visuals.widgets.active.weak_bg_fill = palette.bg_selected;
        style.visuals.widgets.active.fg_stroke = Stroke::new(1.5_f32, accent_text_color);
        style.visuals.widgets.open.bg_fill = palette.bg_panel;
        style.visuals.widgets.open.weak_bg_fill = palette.bg_panel;
        style.visuals.widgets.open.fg_stroke = Stroke::new(1.0_f32, palette.text);

        // Editable fields draw their own always-visible border via input_scope;
        // ordinary buttons retain the selected theme's normal widget outline.
        style.visuals.selection.bg_fill = palette.bg_selected;
        style.visuals.selection.stroke = Stroke::new(1.0_f32, selection_outline_color);

        style.spacing.item_spacing = egui::vec2(6.0, 4.0);
        style.spacing.button_padding = if glass {
            egui::vec2(12.0, 7.0)
        } else {
            egui::vec2(10.0, 5.0)
        };
        style.spacing.window_margin = egui::Margin::same(if glass { 12 } else { 8 });
        ctx.set_style(style);
    }

    pub fn bg_dark() -> Color32 {
        Self::palette().bg_dark
    }
    pub fn bg_panel() -> Color32 {
        Self::palette().bg_panel
    }
    pub fn bg_row() -> Color32 {
        Self::palette().bg_row
    }
    pub fn bg_row_alt() -> Color32 {
        Self::palette().bg_row_alt
    }
    pub fn bg_active() -> Color32 {
        Self::palette().bg_active
    }
    pub fn bg_paused() -> Color32 {
        Self::palette().bg_paused
    }
    pub fn accent() -> Color32 {
        Self::palette().accent
    }
    /// Accent color for small text labels. Built-in themes use a shade that
    /// keeps 4.5:1 contrast on every standard UI surface; Custom keeps its palette.
    pub fn accent_text() -> Color32 {
        let palette = Self::palette();
        if palette.is_custom {
            palette.accent
        } else {
            first_theme_color_meeting_contrast(
                palette,
                [
                    palette.accent,
                    Color32::from_rgb(176, 213, 255),
                    Color32::from_rgb(25, 75, 140),
                    palette.text,
                ],
                4.5,
                palette.text,
            )
        }
    }

    /// Secondary accent for small text labels such as Post-Wait values.
    pub fn accent2_text() -> Color32 {
        let palette = Self::palette();
        if palette.is_custom {
            palette.accent2
        } else {
            first_theme_color_meeting_contrast(
                palette,
                [
                    palette.accent2,
                    Color32::from_rgb(105, 255, 160),
                    Color32::from_rgb(0, 100, 60),
                    palette.text,
                ],
                4.5,
                palette.text,
            )
        }
    }

    pub fn selection_outline() -> Color32 {
        let palette = Self::palette();
        if palette.is_custom {
            palette.accent
        } else {
            first_theme_color_meeting_contrast(
                palette,
                [
                    palette.accent,
                    Color32::from_rgb(176, 213, 255),
                    Color32::from_rgb(25, 75, 140),
                    palette.text,
                    Color32::WHITE,
                    Color32::from_rgb(35, 40, 48),
                ],
                3.0,
                palette.text,
            )
        }
    }

    pub fn accent2() -> Color32 {
        Self::palette().accent2
    }
    pub fn text() -> Color32 {
        Self::palette().text
    }
    pub fn accessible_text() -> Color32 {
        let palette = Self::palette();
        if palette.is_custom || meets_theme_contrast(palette, palette.text, 4.5) {
            palette.text
        } else {
            first_theme_color_meeting_contrast(
                palette,
                [palette.text, Color32::WHITE, Color32::from_rgb(35, 40, 48)],
                4.5,
                palette.text,
            )
        }
    }
    pub fn text_dim() -> Color32 {
        let palette = Self::palette();
        if palette.is_custom {
            palette.text_dim
        } else {
            Self::accessible_muted_text()
        }
    }
    pub fn accessible_muted_text() -> Color32 {
        let palette = Self::palette();
        if palette.is_custom || meets_theme_contrast(palette, palette.text_dim, 4.5) {
            palette.text_dim
        } else {
            Self::accessible_text()
        }
    }
    pub fn text_active() -> Color32 {
        let palette = Self::palette();
        if palette.is_custom {
            palette.text_active
        } else {
            first_theme_color_meeting_contrast(
                palette,
                [
                    palette.text_active,
                    Color32::from_rgb(105, 255, 160),
                    Color32::from_rgb(0, 100, 60),
                    palette.text,
                ],
                4.5,
                palette.text,
            )
        }
    }
    pub fn border() -> Color32 {
        Self::palette().border
    }

    /// Error text uses a readable red on built-in themes; Custom retains its
    /// previous fixed error-red colour.
    pub fn error_text() -> Color32 {
        let palette = Self::palette();
        if palette.is_custom {
            Color32::from_rgb(235, 85, 85)
        } else {
            first_theme_color_meeting_contrast(
                palette,
                [
                    Color32::from_rgb(255, 190, 190),
                    Color32::from_rgb(180, 35, 24),
                    palette.text,
                ],
                4.5,
                palette.text,
            )
        }
    }

    pub fn error_border() -> Color32 {
        let palette = Self::palette();
        if palette.is_custom {
            Color32::from_rgb(220, 65, 65)
        } else {
            Self::error_text()
        }
    }

    pub fn pause_outline() -> Color32 {
        let palette = Self::palette();
        if palette.is_custom {
            palette.pause_btn
        } else {
            first_theme_color_meeting_contrast(
                palette,
                [
                    palette.pause_btn,
                    Color32::from_rgb(255, 215, 94),
                    Color32::from_rgb(133, 80, 0),
                    palette.text,
                ],
                3.0,
                palette.text,
            )
        }
    }

    pub fn group_outline() -> Color32 {
        let palette = Self::palette();
        if palette.is_custom || meets_theme_contrast(palette, palette.group_outline, 3.5) {
            palette.group_outline
        } else {
            first_theme_color_meeting_contrast(
                palette,
                [Color32::from_rgb(0, 100, 60), Self::selection_outline()],
                3.5,
                Self::selection_outline(),
            )
        }
    }

    /// Warning labels remain yellow on dark themes and use a dark amber on Light.
    pub fn warning_text() -> Color32 {
        let palette = Self::palette();
        if palette.is_custom {
            Color32::YELLOW
        } else if palette.dark_mode {
            Color32::from_rgb(255, 215, 94)
        } else {
            Color32::from_rgb(133, 80, 0)
        }
    }

    /// Paused/parked playhead indicator, with sufficient contrast on the waveform.
    pub fn playhead_color() -> Color32 {
        let palette = Self::palette();
        if palette.is_custom || palette.dark_mode {
            Color32::from_rgb(255, 205, 45)
        } else {
            Color32::from_rgb(133, 80, 0)
        }
    }

    /// Timeline playhead stays red; Light uses a darker red for stronger contrast.
    /// Custom keeps the previous bright-red indicator.
    pub fn timeline_playhead_color() -> Color32 {
        let palette = Self::palette();
        if palette.is_custom || palette.dark_mode {
            Color32::from_rgb(245, 75, 65)
        } else {
            Color32::from_rgb(180, 35, 24)
        }
    }

    pub fn meter_red() -> Color32 {
        let palette = Self::palette();
        if !palette.is_custom && !palette.dark_mode {
            Color32::from_rgb(180, 35, 24)
        } else {
            Color32::from_rgb(235, 75, 65)
        }
    }

    pub fn meter_yellow() -> Color32 {
        let palette = Self::palette();
        if !palette.is_custom && !palette.dark_mode {
            Color32::from_rgb(133, 80, 0)
        } else {
            Color32::from_rgb(230, 180, 65)
        }
    }

    pub fn meter_green() -> Color32 {
        let palette = Self::palette();
        if !palette.is_custom && !palette.dark_mode {
            Color32::from_rgb(0, 100, 60)
        } else {
            Color32::from_rgb(85, 190, 125)
        }
    }

    /// Keep a meaningful graphic outline at 3:1 against its actual background
    /// for built-in themes; Custom preserves the user's selected Cue colour.
    pub fn contrast_safe_graphic_color(foreground: Color32, background: Color32) -> Color32 {
        let palette = Self::palette();
        if palette.is_custom || contrast_ratio(foreground, background) >= 3.0 {
            foreground
        } else {
            Self::contrasting_text_color(background)
        }
    }

    /// Pick the higher-contrast black/white foreground for built-in UI surfaces.
    /// Custom theme keeps the existing luminance-based preference.
    pub fn contrasting_text_color(background: Color32) -> Color32 {
        let palette = Self::palette();
        if palette.is_custom {
            if luminance(background) >= 145.0 {
                Color32::BLACK
            } else {
                Color32::WHITE
            }
        } else {
            best_contrast_color([Color32::BLACK, Color32::WHITE], background)
        }
    }

    /// Stronger checkbox outline and glyph for Playback Speed/Pitch modes.
    /// The 2-point frame margin provides breathing room without changing other fields.
    pub fn contrast_checkbox(ui: &mut egui::Ui, checked: &mut bool, text: &str) -> egui::Response {
        egui::Frame::NONE
            .inner_margin(egui::Margin::same(2_i8))
            .show(ui, |ui| {
                ui.scope(|ui| {
                    let visuals = &mut ui.style_mut().visuals.widgets;
                    visuals.inactive.bg_stroke =
                        Stroke::new(1.6_f32, Self::accessible_muted_text());
                    visuals.inactive.fg_stroke = Stroke::new(1.8_f32, Self::accessible_text());
                    visuals.hovered.bg_stroke = Stroke::new(2.0_f32, Self::selection_outline());
                    visuals.hovered.fg_stroke = Stroke::new(2.0_f32, Self::selection_outline());
                    visuals.active.bg_stroke = Stroke::new(2.0_f32, Self::selection_outline());
                    visuals.active.fg_stroke = Stroke::new(2.0_f32, Self::selection_outline());
                    ui.checkbox(checked, text)
                })
                .inner
            })
            .inner
    }

    /// egui 0.31.1 TextEdit defaults to 4x2 points. `extra_padding` is added
    /// to all four sides: 1 for ordinary fields, 2 for time and dB readouts.
    pub fn text_edit_margin() -> egui::Margin {
        Self::text_edit_margin_with_padding(1_i8)
    }

    pub fn text_edit_margin_with_padding(extra_padding: i8) -> egui::Margin {
        let extra_padding = extra_padding.max(0);
        egui::Margin::symmetric(4_i8 + extra_padding, 2_i8 + extra_padding)
    }

    pub fn input_scope<R>(
        ui: &mut egui::Ui,
        add_contents: impl FnOnce(&mut egui::Ui) -> R,
    ) -> egui::InnerResponse<R> {
        let palette = Self::palette();
        let response = ui.scope(|ui| {
            // Increase only the standard theme padding by one point. Exact
            // baseline matching prevents nested input scopes from accumulating
            // padding and leaves compact custom control spacing untouched.
            let current_padding = ui.spacing().button_padding;
            if (current_padding.x - 10.0).abs() < 0.01 && (current_padding.y - 5.0).abs() < 0.01 {
                ui.spacing_mut().button_padding = egui::vec2(11.0, 6.0);
            } else if (current_padding.x - 12.0).abs() < 0.01
                && (current_padding.y - 7.0).abs() < 0.01
            {
                ui.spacing_mut().button_padding = egui::vec2(13.0, 8.0);
            }

            let input_text_color = if palette.is_custom {
                if luminance(palette.input_bg) < 145.0 {
                    Color32::WHITE
                } else {
                    Color32::BLACK
                }
            } else {
                best_contrast_color([Color32::BLACK, Color32::WHITE], palette.input_bg)
            };
            let visuals = &mut ui.style_mut().visuals;
            visuals.extreme_bg_color = palette.input_bg;
            visuals.window_fill = palette.input_bg;
            visuals.window_stroke = Stroke::new(1.0_f32, palette.field_border);
            visuals.override_text_color = Some(input_text_color);

            let hover_fill = mix(palette.input_bg, palette.accent, 0.10);
            let active_fill = mix(palette.input_bg, palette.accent, 0.16);

            // The enclosing input_scope paints one border around the actual
            // field; popup menu items therefore remain clean and unboxed.
            let no_inner_border = Stroke::NONE;
            let input_text = Stroke::new(1.0_f32, input_text_color);

            visuals.widgets.inactive.bg_fill = palette.input_bg;
            visuals.widgets.inactive.weak_bg_fill = palette.input_bg;
            visuals.widgets.inactive.bg_stroke = no_inner_border;
            visuals.widgets.inactive.fg_stroke = input_text;

            visuals.widgets.hovered.bg_fill = hover_fill;
            visuals.widgets.hovered.weak_bg_fill = hover_fill;
            visuals.widgets.hovered.bg_stroke = no_inner_border;
            visuals.widgets.hovered.fg_stroke = input_text;

            visuals.widgets.active.bg_fill = active_fill;
            visuals.widgets.active.weak_bg_fill = active_fill;
            visuals.widgets.active.bg_stroke = no_inner_border;
            visuals.widgets.active.fg_stroke = input_text;

            visuals.widgets.open.bg_fill = palette.input_bg;
            visuals.widgets.open.weak_bg_fill = palette.input_bg;
            visuals.widgets.open.bg_stroke = no_inner_border;
            visuals.widgets.open.fg_stroke = input_text;
            add_contents(ui)
        });

        if response.response.rect.width() > 0.0 && response.response.rect.height() > 0.0 {
            let corner_radius = ui.style().visuals.widgets.inactive.corner_radius;
            ui.painter().rect_stroke(
                response.response.rect,
                corner_radius,
                Stroke::new(1.0_f32, palette.field_border),
                egui::StrokeKind::Inside,
            );
        }
        response
    }

    pub fn button_bg() -> Color32 {
        Self::palette().button_bg
    }
    pub fn go_btn() -> Color32 {
        Self::palette().go_btn
    }
    pub fn stop_btn() -> Color32 {
        Self::palette().stop_btn
    }
    pub fn pause_btn() -> Color32 {
        Self::palette().pause_btn
    }
    pub fn wave_fill() -> Color32 {
        Self::palette().wave_fill
    }
    pub fn marker_start() -> Color32 {
        Self::palette().marker_start
    }
    pub fn marker_loop() -> Color32 {
        Self::palette().marker_loop
    }
    pub fn loop_region() -> Color32 {
        Self::palette().loop_region
    }
    pub fn volume_automation() -> Color32 {
        Self::palette().volume_automation
    }
    pub fn marker_end() -> Color32 {
        Self::palette().marker_end
    }

    /// Selected cues use a restrained 10%-opacity accent overlay.
    pub fn selected_overlay() -> Color32 {
        let accent = Self::accent();
        Color32::from_rgba_unmultiplied(accent.r(), accent.g(), accent.b(), 26)
    }

    /// Playing state uses a neutral outline with at least 3:1 contrast on all
    /// built-in row surfaces. Custom keeps its previous white outline.
    pub fn playing_outline() -> Color32 {
        let palette = Self::palette();
        if palette.is_custom {
            Color32::WHITE
        } else {
            first_theme_color_meeting_contrast(
                palette,
                [Color32::WHITE, Color32::from_rgb(35, 40, 48), palette.text],
                3.0,
                palette.text,
            )
        }
    }
}

fn relative_luminance(color: Color32) -> f32 {
    let channel = |value: u8| {
        let value = value as f32 / 255.0;
        if value <= 0.04045 {
            value / 12.92
        } else {
            ((value + 0.055) / 1.055).powf(2.4)
        }
    };
    0.2126 * channel(color.r()) + 0.7152 * channel(color.g()) + 0.0722 * channel(color.b())
}

fn contrast_ratio(foreground: Color32, background: Color32) -> f32 {
    let foreground = relative_luminance(foreground);
    let background = relative_luminance(background);
    (foreground.max(background) + 0.05) / (foreground.min(background) + 0.05)
}

fn best_contrast_color(
    candidates: impl IntoIterator<Item = Color32>,
    background: Color32,
) -> Color32 {
    candidates
        .into_iter()
        .max_by(|left, right| {
            contrast_ratio(*left, background).total_cmp(&contrast_ratio(*right, background))
        })
        .unwrap_or(Color32::WHITE)
}

#[cfg(test)]
mod ui_contrast_tests {
    use super::{
        best_contrast_color, composite_over, contrast_ratio, first_theme_color_meeting_contrast,
        meets_theme_contrast, Color32, ThemePalette,
    };

    fn glass_palette(mut palette: ThemePalette) -> ThemePalette {
        palette.bg_dark = super::with_alpha(palette.bg_dark, 244);
        palette.bg_panel = super::with_alpha(palette.bg_panel, 236);
        palette.bg_row = super::with_alpha(palette.bg_row, 224);
        palette.bg_row_alt = super::with_alpha(palette.bg_row_alt, 218);
        palette.button_bg = super::with_alpha(palette.button_bg, 228);
        palette
    }

    fn built_in_theme_variants() -> [ThemePalette; 6] {
        let dark = ThemePalette::dark();
        let light = ThemePalette::light();
        let black = ThemePalette::black();
        [
            dark,
            light,
            black,
            glass_palette(dark),
            glass_palette(light),
            glass_palette(black),
        ]
    }

    #[test]
    fn composite_over_respects_premultiplied_foreground_channels() {
        let foreground = super::with_alpha(Color32::from_rgb(90, 170, 255), 180);
        let composited = composite_over(Color32::BLACK, foreground);

        assert_eq!(
            composited,
            Color32::from_rgb(foreground.r(), foreground.g(), foreground.b())
        );
    }

    #[test]
    fn wcag_contrast_ratio_matches_the_black_white_reference() {
        assert!((contrast_ratio(Color32::WHITE, Color32::BLACK) - 21.0).abs() < 0.001);
    }

    #[test]
    fn built_in_theme_text_colors_meet_wcag_aa_on_material_and_glass_surfaces() {
        for palette in built_in_theme_variants() {
            assert!(meets_theme_contrast(palette, palette.text, 4.5));
            assert!(meets_theme_contrast(palette, palette.text_dim, 4.5));

            let accent_text = first_theme_color_meeting_contrast(
                palette,
                [
                    palette.accent,
                    Color32::from_rgb(176, 213, 255),
                    Color32::from_rgb(25, 75, 140),
                    palette.text,
                ],
                4.5,
                palette.text,
            );
            assert!(meets_theme_contrast(palette, accent_text, 4.5));

            let accent2_text = first_theme_color_meeting_contrast(
                palette,
                [
                    palette.accent2,
                    Color32::from_rgb(105, 255, 160),
                    Color32::from_rgb(0, 100, 60),
                    palette.text,
                ],
                4.5,
                palette.text,
            );
            assert!(meets_theme_contrast(palette, accent2_text, 4.5));

            let active_text = first_theme_color_meeting_contrast(
                palette,
                [
                    palette.text_active,
                    Color32::from_rgb(105, 255, 160),
                    Color32::from_rgb(0, 100, 60),
                    palette.text,
                ],
                4.5,
                palette.text,
            );
            assert!(meets_theme_contrast(palette, active_text, 4.5));

            let error_text = first_theme_color_meeting_contrast(
                palette,
                [
                    Color32::from_rgb(255, 190, 190),
                    Color32::from_rgb(180, 35, 24),
                    palette.text,
                ],
                4.5,
                palette.text,
            );
            assert!(meets_theme_contrast(palette, error_text, 4.5));

            let warning_text = if palette.dark_mode {
                Color32::from_rgb(255, 215, 94)
            } else {
                Color32::from_rgb(133, 80, 0)
            };
            assert!(meets_theme_contrast(palette, warning_text, 4.5));

            // GO / STOP / PAUSE text and glyphs use the higher-contrast black/white.
            for button_fill in [palette.go_btn, palette.stop_btn, palette.pause_btn] {
                let button_text = [Color32::BLACK, Color32::WHITE]
                    .into_iter()
                    .max_by(|left, right| {
                        contrast_ratio(*left, button_fill)
                            .total_cmp(&contrast_ratio(*right, button_fill))
                    })
                    .unwrap_or(Color32::WHITE);
                assert!(contrast_ratio(button_text, button_fill) >= 4.5);
            }

            // Input text chooses black or white according to actual WCAG contrast.
            let input_surfaces = [
                palette.input_bg,
                super::mix(palette.input_bg, palette.accent, 0.10),
                super::mix(palette.input_bg, palette.accent, 0.16),
            ];
            let input_text = [Color32::BLACK, Color32::WHITE]
                .into_iter()
                .max_by(|left, right| {
                    input_surfaces
                        .iter()
                        .map(|background| contrast_ratio(*left, *background))
                        .fold(f32::INFINITY, f32::min)
                        .total_cmp(
                            &input_surfaces
                                .iter()
                                .map(|background| contrast_ratio(*right, *background))
                                .fold(f32::INFINITY, f32::min),
                        )
                })
                .unwrap_or(Color32::WHITE);
            assert!(input_surfaces
                .into_iter()
                .all(|background| contrast_ratio(input_text, background) >= 4.5));
        }
    }

    #[test]
    fn built_in_theme_interactive_indicators_meet_wcag_non_text_contrast() {
        for palette in built_in_theme_variants() {
            assert!(contrast_ratio(palette.field_border, palette.input_bg) >= 3.0);
            for field_parent in [
                palette.bg_dark,
                palette.bg_panel,
                palette.bg_row,
                palette.bg_row_alt,
                palette.button_bg,
            ] {
                assert!(contrast_ratio(palette.field_border, field_parent) >= 3.0);
            }

            let selection = first_theme_color_meeting_contrast(
                palette,
                [
                    palette.accent,
                    Color32::from_rgb(176, 213, 255),
                    Color32::from_rgb(25, 75, 140),
                    palette.text,
                    Color32::WHITE,
                    Color32::from_rgb(35, 40, 48),
                ],
                3.0,
                palette.text,
            );
            assert!(meets_theme_contrast(palette, selection, 3.0));

            let pause = first_theme_color_meeting_contrast(
                palette,
                [
                    palette.pause_btn,
                    Color32::from_rgb(255, 215, 94),
                    Color32::from_rgb(133, 80, 0),
                    palette.text,
                ],
                3.0,
                palette.text,
            );
            assert!(meets_theme_contrast(palette, pause, 3.0));

            let error = first_theme_color_meeting_contrast(
                palette,
                [
                    Color32::from_rgb(255, 190, 190),
                    Color32::from_rgb(180, 35, 24),
                    palette.text,
                ],
                3.0,
                palette.text,
            );
            assert!(meets_theme_contrast(palette, error, 3.0));
            let group_outline = if meets_theme_contrast(palette, palette.group_outline, 3.5) {
                palette.group_outline
            } else {
                first_theme_color_meeting_contrast(
                    palette,
                    [Color32::from_rgb(0, 100, 60), selection],
                    3.5,
                    selection,
                )
            };
            assert!(meets_theme_contrast(palette, group_outline, 3.5));

            let playing = first_theme_color_meeting_contrast(
                palette,
                [Color32::WHITE, Color32::from_rgb(35, 40, 48), palette.text],
                3.0,
                palette.text,
            );
            assert!(meets_theme_contrast(palette, playing, 3.0));
        }
    }

    #[test]
    fn built_in_toolbar_timeline_and_drag_indicators_meet_contrast_targets() {
        for palette in [
            ThemePalette::dark(),
            ThemePalette::light(),
            ThemePalette::black(),
        ] {
            let (toolbar_fill, toolbar_glyph) = if palette.dark_mode {
                (
                    Color32::from_rgb(255, 255, 227),
                    Color32::from_rgb(24, 24, 24),
                )
            } else {
                (
                    Color32::from_rgb(108, 109, 109),
                    Color32::from_rgb(255, 255, 227),
                )
            };
            assert!(contrast_ratio(toolbar_glyph, toolbar_fill) >= 4.5);

            // Timeline's playhead is drawn over alternating dark/panel rows.
            let timeline_playhead = if palette.dark_mode {
                Color32::from_rgb(245, 75, 65)
            } else {
                Color32::from_rgb(180, 35, 24)
            };
            let glass_dark_backgrounds = [
                composite_over(Color32::BLACK, super::with_alpha(palette.bg_dark, 244)),
                composite_over(Color32::WHITE, super::with_alpha(palette.bg_dark, 244)),
            ];
            let glass_panel_backgrounds = [
                composite_over(
                    glass_dark_backgrounds[0],
                    super::with_alpha(palette.bg_panel, 236),
                ),
                composite_over(
                    glass_dark_backgrounds[1],
                    super::with_alpha(palette.bg_panel, 236),
                ),
            ];
            let timeline_backgrounds = [
                palette.bg_dark,
                palette.bg_panel,
                glass_dark_backgrounds[0],
                glass_dark_backgrounds[1],
                glass_panel_backgrounds[0],
                glass_panel_backgrounds[1],
            ];
            for background in timeline_backgrounds {
                assert!(contrast_ratio(timeline_playhead, background) >= 3.0);
            }

            // Drag-preview labels use black/white text over a translucent blue fill.
            let ghost_fill = Color32::from_rgb(90, 170, 255);
            let ghost_text = best_contrast_color([Color32::BLACK, Color32::WHITE], ghost_fill);
            for row_background in [
                palette.bg_dark,
                palette.bg_panel,
                glass_dark_backgrounds[0],
                glass_dark_backgrounds[1],
                glass_panel_backgrounds[0],
                glass_panel_backgrounds[1],
            ] {
                let ghost_background =
                    composite_over(row_background, super::with_alpha(ghost_fill, 180));
                assert!(contrast_ratio(ghost_text, ghost_background) >= 4.5);
            }
        }
    }

    #[test]
    fn built_in_waveform_markers_and_meter_colors_meet_their_contrast_targets() {
        for palette in [
            ThemePalette::dark(),
            ThemePalette::light(),
            ThemePalette::black(),
        ] {
            // Small marker labels use the text threshold; waveform and automation
            // traces use the non-text graphical-object threshold. Liquid Glass is
            // checked over both extreme backdrops to bound its translucent underlay.
            let waveform_backgrounds = [
                palette.bg_dark,
                composite_over(Color32::BLACK, super::with_alpha(palette.bg_dark, 244)),
                composite_over(Color32::WHITE, super::with_alpha(palette.bg_dark, 244)),
            ];
            let playhead = if palette.dark_mode {
                Color32::from_rgb(255, 205, 45)
            } else {
                Color32::from_rgb(133, 80, 0)
            };
            for background in waveform_backgrounds {
                assert!(contrast_ratio(palette.marker_start, background) >= 4.5);
                assert!(contrast_ratio(palette.marker_loop, background) >= 4.5);
                assert!(contrast_ratio(palette.marker_end, background) >= 4.5);
                assert!(contrast_ratio(playhead, background) >= 3.0);
                for graphic in [
                    palette.wave_fill,
                    composite_over(background, super::with_alpha(palette.loop_region, 225)),
                    palette.volume_automation,
                    palette.accent,
                    palette.accent2,
                ] {
                    assert!(contrast_ratio(graphic, background) >= 3.0);
                }
            }

            let (meter_red, meter_yellow, meter_green) = if palette.dark_mode {
                (
                    Color32::from_rgb(235, 75, 65),
                    Color32::from_rgb(230, 180, 65),
                    Color32::from_rgb(85, 190, 125),
                )
            } else {
                (
                    Color32::from_rgb(180, 35, 24),
                    Color32::from_rgb(133, 80, 0),
                    Color32::from_rgb(0, 100, 60),
                )
            };
            let panel_backgrounds = [
                palette.bg_panel,
                composite_over(
                    composite_over(Color32::BLACK, super::with_alpha(palette.bg_dark, 244)),
                    super::with_alpha(palette.bg_panel, 236),
                ),
                composite_over(
                    composite_over(Color32::WHITE, super::with_alpha(palette.bg_dark, 244)),
                    super::with_alpha(palette.bg_panel, 236),
                ),
            ];
            for meter_color in [meter_red, meter_yellow, meter_green] {
                for background in panel_backgrounds {
                    assert!(contrast_ratio(meter_color, background) >= 4.5);
                }
            }
        }
    }
}

#[cfg(test)]
mod ui_scale_tests {
    use super::{contrast_ratio, Color32, ThemePalette};
    use crate::config::{AppearanceSettings, ThemePreset, UiScalePreset};

    #[test]
    fn custom_editable_field_color_and_border_follow_the_custom_palette() {
        let mut appearance = AppearanceSettings::default();
        appearance.preset = ThemePreset::Custom;
        appearance.input_color = [238, 240, 244];
        appearance.window_color = [18, 18, 22];

        let light_field_palette = ThemePalette::from_settings(&appearance);
        assert_eq!(
            light_field_palette.input_bg,
            Color32::from_rgb(238, 240, 244)
        );
        assert_eq!(light_field_palette.field_border, Color32::BLACK);

        appearance.input_color = [18, 20, 25];
        appearance.window_color = [238, 240, 244];
        let dark_field_palette = ThemePalette::from_settings(&appearance);
        assert_eq!(dark_field_palette.input_bg, Color32::from_rgb(18, 20, 25));
        assert_eq!(dark_field_palette.field_border, Color32::WHITE);
    }

    #[test]
    fn built_in_theme_field_borders_use_one_contrasting_neutral_per_theme() {
        assert_eq!(ThemePalette::dark().field_border, Color32::WHITE);
        assert_eq!(ThemePalette::black().field_border, Color32::WHITE);
        assert_eq!(ThemePalette::light().field_border, Color32::BLACK);
        for palette in [
            ThemePalette::dark(),
            ThemePalette::black(),
            ThemePalette::light(),
        ] {
            for surface in [
                palette.bg_dark,
                palette.bg_panel,
                palette.bg_row,
                palette.bg_row_alt,
                palette.button_bg,
                palette.input_bg,
            ] {
                assert!(contrast_ratio(palette.field_border, surface) >= 3.0);
            }
        }
    }

    #[test]
    fn text_edit_padding_presets_add_the_requested_internal_margin() {
        assert_eq!(
            super::Theme::text_edit_margin_with_padding(1_i8),
            egui::Margin::symmetric(5_i8, 3_i8)
        );
        assert_eq!(
            super::Theme::text_edit_margin_with_padding(2_i8),
            egui::Margin::symmetric(6_i8, 4_i8)
        );
        assert_eq!(
            super::Theme::text_edit_margin(),
            egui::Margin::symmetric(5_i8, 3_i8)
        );
    }

    #[test]
    fn theme_scale_factor_matches_the_appearance_setting() {
        let mut appearance = AppearanceSettings::default();
        assert_eq!(
            appearance
                .ui_scale
                .factor(appearance.custom_ui_scale_percent),
            1.0
        );

        appearance.ui_scale = UiScalePreset::Large;
        assert_eq!(
            appearance
                .ui_scale
                .factor(appearance.custom_ui_scale_percent),
            1.25
        );

        appearance.ui_scale = UiScalePreset::Small;
        assert_eq!(
            appearance
                .ui_scale
                .factor(appearance.custom_ui_scale_percent),
            0.75
        );

        appearance.ui_scale = UiScalePreset::Custom;
        appearance.custom_ui_scale_percent = 115;
        assert_eq!(
            appearance
                .ui_scale
                .factor(appearance.custom_ui_scale_percent),
            1.15
        );
    }
}

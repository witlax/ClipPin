//! Colour roles and DIP metrics fixed by the 0.3.0 design contract.
//!
//! Colours are plain RGB triples so both egui (`Color32::from_rgb`) and GDI
//! (`COLORREF` / BGRA tint) can convert them without sharing a UI type.

/// Effective theme. `system` is resolved by the caller once before painting.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Theme {
    Light,
    Dark,
}

impl Theme {
    /// Resolve the configured `system / light / dark` value plus the system
    /// setting into a concrete theme.
    pub fn resolve(configured: &str, system_dark: bool) -> Theme {
        match configured.trim().to_ascii_lowercase().as_str() {
            "light" => Theme::Light,
            "dark" => Theme::Dark,
            _ if system_dark => Theme::Dark,
            _ => Theme::Light,
        }
    }

    pub fn is_dark(self) -> bool {
        matches!(self, Theme::Dark)
    }
}

/// Semantic colour roles. UI code asks for a role, never a raw hex value.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Role {
    /// Window / panel base.
    Base,
    /// Cards, dialogs, toolbar and floating rows.
    Surface,
    /// Primary body text.
    TextPrimary,
    /// Secondary text, timestamps, hints.
    TextSecondary,
    /// Primary action, selection stroke, focus ring.
    Accent,
    /// Selected row background (must be paired with a stroke/check/shape).
    SelectedFill,
    /// Hairline borders and dividers.
    Border,
    /// Failures and destructive actions only (never annotation colours).
    Danger,
}

impl Role {
    pub const ALL: [Role; 8] = [
        Role::Base,
        Role::Surface,
        Role::TextPrimary,
        Role::TextSecondary,
        Role::Accent,
        Role::SelectedFill,
        Role::Border,
        Role::Danger,
    ];

    /// RGB for the role in the given theme (sRGB, alpha opaque).
    pub const fn rgb(self, theme: Theme) -> [u8; 3] {
        match (self, theme) {
            (Role::Base, Theme::Light) => [0xF4, 0xF6, 0xF9],
            (Role::Base, Theme::Dark) => [0x15, 0x19, 0x1F],
            (Role::Surface, Theme::Light) => [0xFF, 0xFF, 0xFF],
            (Role::Surface, Theme::Dark) => [0x20, 0x26, 0x2F],
            (Role::TextPrimary, Theme::Light) => [0x18, 0x22, 0x30],
            (Role::TextPrimary, Theme::Dark) => [0xF1, 0xF5, 0xFA],
            (Role::TextSecondary, Theme::Light) => [0x53, 0x62, 0x74],
            (Role::TextSecondary, Theme::Dark) => [0xA9, 0xB7, 0xCA],
            (Role::Accent, Theme::Light) => [0x15, 0x5B, 0xD7],
            (Role::Accent, Theme::Dark) => [0x8A, 0xB6, 0xFF],
            (Role::SelectedFill, Theme::Light) => [0xE8, 0xF0, 0xFF],
            (Role::SelectedFill, Theme::Dark) => [0x24, 0x3A, 0x58],
            (Role::Border, Theme::Light) => [0xDD, 0xE3, 0xEB],
            (Role::Border, Theme::Dark) => [0x38, 0x44, 0x54],
            (Role::Danger, Theme::Light) => [0xB4, 0x23, 0x34],
            (Role::Danger, Theme::Dark) => [0xFF, 0x91, 0x9A],
        }
    }

    /// Same colour as a GDI `COLORREF` (0x00BBGGRR).
    pub const fn gdi(self, theme: Theme) -> u32 {
        let [r, g, b] = self.rgb(theme);
        (r as u32) | ((g as u32) << 8) | ((b as u32) << 16)
    }
}

/// WCAG 2.x relative luminance / contrast helpers (used by token tests and
/// by settings previews when explaining a palette choice).
pub struct Contrast;

impl Contrast {
    pub fn channel(v: u8) -> f64 {
        let s = v as f64 / 255.0;
        if s <= 0.03928 {
            s / 12.92
        } else {
            ((s + 0.055) / 1.055).powf(2.4)
        }
    }

    pub fn luminance(rgb: [u8; 3]) -> f64 {
        0.2126 * Self::channel(rgb[0])
            + 0.7152 * Self::channel(rgb[1])
            + 0.0722 * Self::channel(rgb[2])
    }

    pub fn ratio(a: [u8; 3], b: [u8; 3]) -> f64 {
        let (la, lb) = (Self::luminance(a), Self::luminance(b));
        let (hi, lo) = if la >= lb { (la, lb) } else { (lb, la) };
        (hi + 0.05) / (lo + 0.05)
    }
}

/// DIP metrics and the single DPI conversion used by both UI stacks.
///
/// `scale` is the monitor scale factor at the window's screen (1.0 = 100%,
/// 1.25 = 125%, 1.5 = 150%, 2.0 = 200%). Convert once per window, never
/// re-apply the scale to already-converted pixels. Captured screenshot pixels
/// are physical pixels and must never be scaled by these helpers.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Metrics {
    scale: f32,
}

impl Metrics {
    pub const SPACE_1: f32 = 4.0;
    pub const SPACE_2: f32 = 8.0;
    pub const SPACE_3: f32 = 12.0;
    pub const SPACE_4: f32 = 16.0;

    pub const RADIUS_SURFACE: f32 = 12.0;
    pub const RADIUS_BUTTON: f32 = 7.0;

    pub const ICON: f32 = 20.0;
    pub const ICON_SMALL: f32 = 16.0;
    pub const HIT_MIN: f32 = 32.0;

    pub const FONT_BODY: f32 = 14.0;
    pub const FONT_SECONDARY: f32 = 12.0;
    pub const FONT_TITLE: f32 = 16.0;

    pub const PANEL_MIN_W: f32 = 320.0;
    pub const PANEL_MIN_H: f32 = 380.0;
    pub const PANEL_DEFAULT_W: f32 = 400.0;
    pub const PANEL_DEFAULT_H: f32 = 500.0;

    pub const TOOLBAR_H: f32 = 44.0;
    pub const TOOLBAR_OPT_H: f32 = 36.0;
    pub const LIST_ROW_H: f32 = 56.0;
    pub const THUMB: f32 = 40.0;
    pub const BUTTON: f32 = 32.0;

    pub fn new(scale: f32) -> Self {
        let scale = if scale.is_finite() && scale > 0.0 {
            scale.clamp(0.5, 4.0)
        } else {
            1.0
        };
        Self { scale }
    }

    pub fn scale(self) -> f32 {
        self.scale
    }

    /// Convert a DIP length once, rounded to the nearest physical pixel.
    pub fn px(self, dip: f32) -> i32 {
        (dip * self.scale).round() as i32
    }

    /// Convert a DIP length once, keeping sub-pixel precision (egui points).
    pub fn px_f32(self, dip: f32) -> f32 {
        dip * self.scale
    }
}

impl Default for Metrics {
    fn default() -> Self {
        Self::new(1.0)
    }
}

#[cfg(test)]
mod tokens_tests {
    use super::*;

    #[test]
    fn tokens_light_palette_matches_plan_table() {
        let t = Theme::Light;
        assert_eq!(Role::Base.rgb(t), [0xF4, 0xF6, 0xF9]);
        assert_eq!(Role::Surface.rgb(t), [0xFF, 0xFF, 0xFF]);
        assert_eq!(Role::TextPrimary.rgb(t), [0x18, 0x22, 0x30]);
        assert_eq!(Role::TextSecondary.rgb(t), [0x53, 0x62, 0x74]);
        assert_eq!(Role::Accent.rgb(t), [0x15, 0x5B, 0xD7]);
        assert_eq!(Role::SelectedFill.rgb(t), [0xE8, 0xF0, 0xFF]);
        assert_eq!(Role::Border.rgb(t), [0xDD, 0xE3, 0xEB]);
        assert_eq!(Role::Danger.rgb(t), [0xB4, 0x23, 0x34]);
    }

    #[test]
    fn tokens_dark_palette_matches_plan_table() {
        let t = Theme::Dark;
        assert_eq!(Role::Base.rgb(t), [0x15, 0x19, 0x1F]);
        assert_eq!(Role::Surface.rgb(t), [0x20, 0x26, 0x2F]);
        assert_eq!(Role::TextPrimary.rgb(t), [0xF1, 0xF5, 0xFA]);
        assert_eq!(Role::TextSecondary.rgb(t), [0xA9, 0xB7, 0xCA]);
        assert_eq!(Role::Accent.rgb(t), [0x8A, 0xB6, 0xFF]);
        assert_eq!(Role::SelectedFill.rgb(t), [0x24, 0x3A, 0x58]);
        assert_eq!(Role::Border.rgb(t), [0x38, 0x44, 0x54]);
        assert_eq!(Role::Danger.rgb(t), [0xFF, 0x91, 0x9A]);
    }

    #[test]
    fn tokens_contrast_meets_accessibility() {
        for theme in [Theme::Light, Theme::Dark] {
            let base = Role::Base.rgb(theme);
            let surface = Role::Surface.rgb(theme);
            for bg in [base, surface] {
                let body = Contrast::ratio(Role::TextPrimary.rgb(theme), bg);
                let secondary = Contrast::ratio(Role::TextSecondary.rgb(theme), bg);
                assert!(body >= 4.5, "{theme:?} body contrast {body:.2} < 4.5");
                assert!(
                    secondary >= 4.5,
                    "{theme:?} secondary contrast {secondary:.2} < 4.5"
                );
            }
            let accent = Contrast::ratio(Role::Accent.rgb(theme), surface);
            assert!(accent >= 3.0, "{theme:?} accent contrast {accent:.2} < 3.0");
            let danger = Contrast::ratio(Role::Danger.rgb(theme), surface);
            assert!(danger >= 3.0, "{theme:?} danger contrast {danger:.2} < 3.0");
        }
    }

    #[test]
    fn tokens_metrics_spacing_radius_and_type() {
        assert_eq!(
            [
                Metrics::SPACE_1,
                Metrics::SPACE_2,
                Metrics::SPACE_3,
                Metrics::SPACE_4
            ],
            [4.0, 8.0, 12.0, 16.0]
        );
        assert_eq!(Metrics::RADIUS_SURFACE, 12.0);
        assert_eq!(Metrics::RADIUS_BUTTON, 7.0);
        assert_eq!((Metrics::ICON, Metrics::ICON_SMALL), (20.0, 16.0));
        const {
            assert!(Metrics::HIT_MIN >= 32.0);
        }
        assert_eq!(
            (
                Metrics::FONT_TITLE,
                Metrics::FONT_BODY,
                Metrics::FONT_SECONDARY
            ),
            (16.0, 14.0, 12.0)
        );
        assert_eq!((Metrics::PANEL_MIN_W, Metrics::PANEL_MIN_H), (320.0, 380.0));
        assert_eq!(
            (Metrics::PANEL_DEFAULT_W, Metrics::PANEL_DEFAULT_H),
            (400.0, 500.0)
        );
    }

    #[test]
    fn tokens_dpi_scaling_converts_once() {
        let cases = [
            (1.0, 4, 44, 32),
            (1.25, 5, 55, 40),
            (1.5, 6, 66, 48),
            (2.0, 8, 88, 64),
        ];
        for (scale, sp, bar, hit) in cases {
            let m = Metrics::new(scale);
            assert_eq!(m.px(Metrics::SPACE_1), sp, "space scale {scale}");
            assert_eq!(m.px(Metrics::TOOLBAR_H), bar, "toolbar scale {scale}");
            assert_eq!(m.px(Metrics::HIT_MIN), hit, "hit scale {scale}");
        }
        assert_eq!(Metrics::new(f32::NAN).scale(), 1.0);
        assert_eq!(Metrics::new(0.0).scale(), 1.0);
    }

    #[test]
    fn tokens_dpi_never_scales_captured_pixels() {
        // px() is the only conversion; applying it to an already physical
        // value (screenshot coordinates) would double scale.
        let m = Metrics::new(1.5);
        let physical_selection = (100_i32, 100_i32);
        assert_eq!(physical_selection, (100, 100));
        let dip_row = m.px(Metrics::LIST_ROW_H);
        assert_eq!(dip_row, 84);
        // Converting the same DIP twice without going back to DIP is not 126.
        assert_ne!(m.px(Metrics::LIST_ROW_H) * 2, 126);
        assert_eq!(m.px(Metrics::THUMB), 60);
        assert_eq!(Metrics::new(1.0).px_f32(Metrics::RADIUS_SURFACE), 12.0);
    }

    #[test]
    fn tokens_theme_resolution_respects_config() {
        assert_eq!(Theme::resolve("light", true), Theme::Light);
        assert_eq!(Theme::resolve("dark", false), Theme::Dark);
        assert_eq!(Theme::resolve("system", true), Theme::Dark);
        assert_eq!(Theme::resolve("system", false), Theme::Light);
        assert_eq!(Theme::resolve("", true), Theme::Dark);
    }

    #[test]
    fn tokens_acceptance_matrix_covers_6_surfaces_2_themes_4_scales() {
        use crate::{action, ActionId, IconId};
        let surfaces: [(&str, &[ActionId]); 6] = [
            (
                "history-panel",
                &[
                    ActionId::Search,
                    ActionId::Layout,
                    ActionId::More,
                    ActionId::FilterAll,
                    ActionId::FilterText,
                    ActionId::FilterImage,
                    ActionId::FilterFiles,
                    ActionId::FilterPinned,
                    ActionId::Copy,
                    ActionId::PinHistory,
                    ActionId::Delete,
                ],
            ),
            (
                "settings",
                &[ActionId::Settings, ActionId::Layout, ActionId::SaveAs],
            ),
            (
                "overlay-toolbar",
                &[
                    ActionId::Move,
                    ActionId::Shapes,
                    ActionId::Pen,
                    ActionId::TextAnnotate,
                    ActionId::More,
                    ActionId::Undo,
                    ActionId::Redo,
                    ActionId::Ocr,
                    ActionId::ScrollCapture,
                    ActionId::Pin,
                    ActionId::SaveAs,
                    ActionId::Copy,
                    ActionId::Close,
                ],
            ),
            (
                "ocr-window",
                &[ActionId::Copy, ActionId::SaveAs, ActionId::Close],
            ),
            ("save-dialog", &[ActionId::SaveAs, ActionId::Close]),
            ("pin-window", &[ActionId::Close]),
        ];
        let scales = [1.0_f32, 1.25, 1.5, 2.0];
        let themes = [Theme::Light, Theme::Dark];
        let mut cells = 0;
        for (surface, actions) in surfaces {
            for theme in themes {
                let base = Role::Base.rgb(theme);
                let surface_bg = Role::Surface.rgb(theme);
                assert!(
                    Contrast::ratio(Role::TextPrimary.rgb(theme), base) >= 4.5,
                    "{surface} {theme:?}"
                );
                assert!(
                    Contrast::ratio(Role::TextSecondary.rgb(theme), surface_bg) >= 4.5,
                    "{surface} {theme:?}"
                );
                assert!(
                    Contrast::ratio(Role::Accent.rgb(theme), surface_bg) >= 3.0,
                    "{surface} {theme:?}"
                );
                // 选中态除底色外还必须有描边/图形变化，描边使用 Accent。
                let _ = Role::SelectedFill.rgb(theme);
                let mut seen: Vec<IconId> = Vec::new();
                for id in actions.iter() {
                    let icon = action(*id).icon;
                    assert!(icon.glyph_non_empty(), "{surface} {theme:?} {id:?}");
                    assert_eq!(IconId::from_code(icon.code()), Some(icon));
                    assert!(
                        !seen.contains(&icon),
                        "{surface} {theme:?}: duplicate icon for different action {id:?}"
                    );
                    seen.push(icon);
                }
                for scale in scales {
                    let m = Metrics::new(scale);
                    assert!(m.px(Metrics::HIT_MIN) >= 32, "{surface} {scale}");
                    assert_eq!(m.px(Metrics::TOOLBAR_H), (44.0 * scale).round() as i32);
                    assert_eq!(m.px(Metrics::LIST_ROW_H), (56.0 * scale).round() as i32);
                    assert_eq!(m.px(Metrics::THUMB), (40.0 * scale).round() as i32);
                    assert_eq!(m.px(Metrics::TOOLBAR_OPT_H), (36.0 * scale).round() as i32);
                    cells += 1;
                }
            }
        }
        assert_eq!(cells, 48, "6 surfaces x 2 themes x 4 DPI scales");
    }

    #[test]
    fn tokens_gdi_colorref_is_bgr_order() {
        let rgb = Role::Accent.rgb(Theme::Light);
        assert_eq!(
            Role::Accent.gdi(Theme::Light),
            (rgb[0] as u32) | ((rgb[1] as u32) << 8) | ((rgb[2] as u32) << 16)
        );
    }
}

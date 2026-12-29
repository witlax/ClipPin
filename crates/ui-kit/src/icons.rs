//! Semantic icon ids backed by the embedded `ClipPin Icons` font.
//!
//! Every action maps to exactly one [`IconId`]. The generated manifest
//! (`src/generated.rs`) is produced by `tools/icons/build_font.py` together
//! with the TTF, so codepoints, glyph names, checksum and family stay in sync.

use crate::generated::{GLYPHS, ICON_CODES, ICON_FAMILY};

/// Offline-embedded icon font (TTF). Loaded by GDI via AddFontMemResourceEx
/// and registered in egui under [`ICON_FAMILY`].
pub const ICON_FONT: &[u8] = include_bytes!("../assets/icons.ttf");

/// Font family name stored in the TTF `name` table.
pub const FAMILY: &str = ICON_FAMILY;

/// One variant per glyph in the generated manifest, in the same order.
#[allow(non_camel_case_types)]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[repr(usize)]
pub enum IconId {
    Move = 0,
    Shapes,
    Pen,
    Highlight,
    Mosaic,
    Text,
    Number,
    Picker,
    Palette,
    Undo,
    Redo,
    Copy,
    Save,
    Ocr,
    Smile,
    Pin,
    PinFilled,
    PinWindow,
    Star,
    StarOutline,
    Scroll,
    Close,
    Search,
    Layout,
    More,
    Settings,
    Paste,
    Delete,
    Image,
    Files,
    FolderOpen,
    Grip,
    Plus,
    Minus,
    ChevronDown,
    ChevronUp,
    ChevronRight,
    ArrowLeft,
    ArrowUpRight,
    ArrowDownUp,
    Check,
    CheckCircle,
    Camera,
    Keyboard,
    Display,
    Database,
    Tools,
    Reload,
    Record,
    Sun,
    Moon,
    Half,
    Warn,
    Info,
    Power,
    Scissors,
    Crop,
    Fullscreen,
    Mouse,
    TextCursor,
    Window,
    BoundingBox,
    ZoomIn,
    Download,
    Clock,
    Tag,
    Translate,
    GripDots,
    Rect,
    Ellipse,
    Arrow,
    Eraser,
    Spotlight,
    Blur,
}

impl IconId {
    pub const ALL: [IconId; 74] = [
        IconId::Move,
        IconId::Shapes,
        IconId::Pen,
        IconId::Highlight,
        IconId::Mosaic,
        IconId::Text,
        IconId::Number,
        IconId::Picker,
        IconId::Palette,
        IconId::Undo,
        IconId::Redo,
        IconId::Copy,
        IconId::Save,
        IconId::Ocr,
        IconId::Smile,
        IconId::Pin,
        IconId::PinFilled,
        IconId::PinWindow,
        IconId::Star,
        IconId::StarOutline,
        IconId::Scroll,
        IconId::Close,
        IconId::Search,
        IconId::Layout,
        IconId::More,
        IconId::Settings,
        IconId::Paste,
        IconId::Delete,
        IconId::Image,
        IconId::Files,
        IconId::FolderOpen,
        IconId::Grip,
        IconId::Plus,
        IconId::Minus,
        IconId::ChevronDown,
        IconId::ChevronUp,
        IconId::ChevronRight,
        IconId::ArrowLeft,
        IconId::ArrowUpRight,
        IconId::ArrowDownUp,
        IconId::Check,
        IconId::CheckCircle,
        IconId::Camera,
        IconId::Keyboard,
        IconId::Display,
        IconId::Database,
        IconId::Tools,
        IconId::Reload,
        IconId::Record,
        IconId::Sun,
        IconId::Moon,
        IconId::Half,
        IconId::Warn,
        IconId::Info,
        IconId::Power,
        IconId::Scissors,
        IconId::Crop,
        IconId::Fullscreen,
        IconId::Mouse,
        IconId::TextCursor,
        IconId::Window,
        IconId::BoundingBox,
        IconId::ZoomIn,
        IconId::Download,
        IconId::Clock,
        IconId::Tag,
        IconId::Translate,
        IconId::GripDots,
        IconId::Rect,
        IconId::Ellipse,
        IconId::Arrow,
        IconId::Eraser,
        IconId::Spotlight,
        IconId::Blur,
    ];

    pub const fn index(self) -> usize {
        self as usize
    }

    /// Private-use codepoint in the embedded font.
    pub const fn code(self) -> char {
        ICON_CODES[self as usize]
    }

    /// Reverse mapping shared by egui text, GDI glyph tables and tests.
    pub fn from_code(code: char) -> Option<IconId> {
        let n = (code as u32).checked_sub(ICON_CODES[0] as u32)? as usize;
        IconId::ALL.get(n).copied().filter(|id| id.code() == code)
    }

    /// Variant name as recorded in the generated manifest.
    pub fn name(self) -> &'static str {
        GLYPHS[self as usize].0
    }

    /// Chinese semantic description from the manifest.
    pub fn description(self) -> &'static str {
        GLYPHS[self as usize].2
    }

    pub fn glyph_non_empty(self) -> bool {
        GLYPHS[self as usize].3
    }
}

/// FNV-1a 64-bit checksum used by the runtime integrity test (the manifest
/// also stores a SHA-256 for release provenance).
pub fn font_fnv1a64(bytes: &[u8]) -> u64 {
    let mut h: u64 = 0xCBF2_9CE4_8422_2325;
    for &b in bytes {
        h ^= b as u64;
        h = h.wrapping_mul(0x0000_0100_0000_01B3);
    }
    h
}

#[cfg(test)]
mod icons_tests {
    use super::*;
    use crate::generated::{
        ICON_FONT_BYTES_LEN, ICON_FONT_FNV1A64, ICON_FONT_SHA256, ICON_GLYPH_COUNT,
        ICON_SET_VERSION,
    };

    fn contains_utf16be(haystack: &[u8], needle: &str) -> bool {
        let mut pat = Vec::new();
        for unit in needle.encode_utf16() {
            pat.extend_from_slice(&unit.to_be_bytes());
        }
        haystack.windows(pat.len()).any(|w| w == pat.as_slice())
    }

    #[test]
    fn icons_manifest_matches_embedded_font() {
        assert_eq!(ICON_FONT.len(), ICON_FONT_BYTES_LEN);
        assert_eq!(font_fnv1a64(ICON_FONT), ICON_FONT_FNV1A64);
        assert_eq!(ICON_FONT_SHA256.len(), 64);
        assert!(ICON_SET_VERSION.starts_with("clippin-icon-set "));
        // TrueType sfnt magic.
        assert_eq!(&ICON_FONT[0..4], &[0x00, 0x01, 0x00, 0x00]);
        assert_eq!(FAMILY, "ClipPin Icons");
        assert!(
            contains_utf16be(ICON_FONT, FAMILY),
            "family name must be present in the name table"
        );
        assert!(ICON_FONT.len() > 8_000);
    }

    #[test]
    fn icons_codepoints_unique_and_glyphs_non_empty() {
        assert_eq!(IconId::ALL.len(), ICON_GLYPH_COUNT);
        assert_eq!(GLYPHS.len(), ICON_GLYPH_COUNT);
        let mut codes: Vec<char> = IconId::ALL.iter().map(|i| i.code()).collect();
        codes.sort_unstable();
        codes.dedup();
        assert_eq!(codes.len(), IconId::ALL.len(), "duplicate codepoints");
        for (idx, icon) in IconId::ALL.iter().enumerate() {
            assert!(icon.glyph_non_empty(), "{} glyph is empty", icon.name());
            assert_eq!(icon.index(), idx);
            assert_eq!(GLYPHS[idx].0, icon.name());
            assert_eq!(GLYPHS[idx].1, icon.code());
            assert!(!icon.description().is_empty());
        }
    }

    #[test]
    fn icons_both_ends_map_same() {
        for icon in IconId::ALL {
            let code = icon.code();
            assert_eq!(IconId::from_code(code), Some(icon));
            assert_eq!(IconId::from_code(code).unwrap().name(), icon.name());
        }
        assert_eq!(IconId::from_code('\u{F9999}'), None);
        assert_eq!(IconId::from_code('A'), None);
    }

    #[test]
    fn icons_semantics_follow_action_table() {
        use crate::{ActionId, ACTIONS};
        for entry in ACTIONS {
            assert!(
                IconId::ALL.contains(&entry.icon),
                "action {:?} uses unknown icon",
                entry.id
            );
            assert!(!entry.zh.is_empty());
            assert!(!entry.tip.is_empty());
            assert!(entry.icon.glyph_non_empty());
        }
        let mut ids: Vec<_> = ACTIONS.iter().map(|a| a.id).collect();
        let before = ids.len();
        ids.sort_by_key(|id| *id as usize);
        ids.dedup();
        assert_eq!(ids.len(), before, "duplicate action id in table");
        assert_eq!(crate::action(ActionId::Copy).icon, IconId::Copy);
        assert_eq!(crate::action(ActionId::Pin).icon, IconId::PinWindow);
        assert_eq!(crate::action(ActionId::Ocr).icon, IconId::Ocr);
        assert_eq!(crate::action(ActionId::PinHistory).icon, IconId::PinFilled);
        assert_eq!(crate::action(ActionId::Collect).icon, IconId::Star);
    }
}

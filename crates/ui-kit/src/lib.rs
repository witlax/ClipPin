//! Shared, UI-framework-free design tokens, icon ids and action labels.
//!
//! This crate has no dependency on egui, windows-sys or any runtime UI stack:
//! the panel (egui) and the overlay/save/ocr/pin windows (GDI) both convert the
//! same [`Role`] colours, [`Metrics`] DIP values, [`IconId`] glyphs and
//! [`ActionLabel`] entries into their own units at the edge. The daemon never
//! depends on this crate.

#![forbid(unsafe_code)]

mod actions;
mod generated;
mod icons;
mod tokens;

pub use actions::{action, ActionId, ActionLabel, ACTIONS};
pub use generated::{
    ICON_FAMILY, ICON_FONT_BYTES_LEN, ICON_FONT_FNV1A64, ICON_FONT_SHA256, ICON_GLYPH_COUNT,
    ICON_SET_VERSION,
};
pub use icons::{font_fnv1a64, IconId, FAMILY, ICON_FONT};
pub use tokens::{Contrast, Metrics, Role, Theme};

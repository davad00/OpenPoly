//! Design tokens (colours, sizes) used across the UI.
#![allow(dead_code)]

use gpui::{Hsla, Rgba, rgb, rgba};

pub const SURFACE_PRIMARY: u32 = 0x090A0C;
pub const SURFACE_1: u32 = 0x121316;
pub const SURFACE_2: u32 = 0x1B1C1F;
pub const SURFACE_3: u32 = 0x232528;
pub const SURFACE_4: u32 = 0x333539;
pub const ACCENT: u32 = 0x6F57FF;
pub const ACCENT_LIGHT: u32 = 0x9E8EFF;
pub const ACCENT_FILL: u32 = 0x9887FF;
pub const TEXT_INVERTED: u32 = 0x090A0C;

pub const TOPBAR_HEIGHT: f32 = 58.;
pub const SIDEBAR_WIDTH: f32 = 78.;
pub const NAV_WIDTH: f32 = 220.;
pub const DETAILS_WIDTH: f32 = 300.;
pub const CARD_WIDTH: f32 = 240.;
pub const CARD_GAP: f32 = 8.;
pub const CARD_IMAGE: f32 = 224.;
pub const ROW_HEIGHT: f32 = 296.;

pub fn bg(c: u32) -> Rgba {
    rgb(c)
}
/// `#EFF4FD` at alpha 1.
pub fn text() -> Rgba {
    rgba(0xEFF4FDFF)
}
/// `#EFF4FD` at alpha 0.8.
pub fn text_secondary() -> Rgba {
    rgba(0xEFF4FDCC)
}
/// `#EFF4FD` at alpha 0.48.
pub fn text_tertiary() -> Rgba {
    rgba(0xEFF4FD7A)
}
/// Hover overlay and border: `#EFF4FD` at 0.08.
pub fn hover() -> Rgba {
    rgba(0xEFF4FD14)
}
pub fn border() -> Rgba {
    rgba(0xEFF4FD14)
}
pub fn border_heavy() -> Rgba {
    rgba(0xEFF4FD7A)
}
/// Accent at 0.6 alpha (selection).
pub fn selection() -> Rgba {
    rgba(0x6F57FF99)
}
pub fn accent() -> Rgba {
    rgb(ACCENT)
}
pub fn error_text() -> Rgba {
    rgb(0xFF99A3)
}
pub fn negative_fade() -> Rgba {
    rgba(0xDB46463D)
}
pub fn overlay() -> Hsla {
    gpui::hsla(0., 0., 0., 0.6)
}

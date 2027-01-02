//! Colors, as hex values for [`gpui::rgb`].
//!
//! Dark, muted tones of a palette of navy, slate, lavender and fawn.

pub const BACKGROUND: u32 = 0x1b2230;
pub const SIDEBAR_BACKGROUND: u32 = 0x151b27;
pub const SELECTED: u32 = 0x2a384a;
pub const HOVERED: u32 = 0x3b4f60;
pub const TOOLTIP_BACKGROUND: u32 = 0x3b4f60;
pub const TEXT: u32 = 0xdfdbe4;
pub const MUTED_TEXT: u32 = 0xa7adbb;
pub const BORDER: u32 = 0x2a384a;
pub const POPOVER_BACKGROUND: u32 = 0x151b27;
pub const STATUS_ENABLED: u32 = 0xa6e3a1;
pub const STATUS_IDLE: u32 = 0xf9e2af;
pub const STATUS_DISABLED: u32 = 0xf38ba8;
pub const ERROR: u32 = 0xf38ba8;
/// Active filters and the ends of a date range.
pub const ACCENT: u32 = 0xd7b377;
pub const ACCENT_TEXT: u32 = 0x1b2230;
/// Counts next to an entry of the sidebar, such as of notifications.
pub const BADGE: u32 = ACCENT;
pub const BADGE_TEXT: u32 = ACCENT_TEXT;

/// Colors to choose from when creating a tag.
pub const TAG_COLORS: [u32; 10] = [
    0xf38ba8, 0xfab387, 0xf9e2af, 0xa6e3a1, 0x94e2d5, 0x89dceb, 0x89b4fa, 0xcba6f7, 0xf5c2e7,
    0x9399b2,
];

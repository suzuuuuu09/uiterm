//! Internal defaults shared by launch, VT replay, and rendering.

use ghostty_vt::render::CursorVisualStyle;

pub const DEFAULT_SCROLLBACK_LINES: usize = 2_000;
pub const MIN_SCROLLBACK_LINES: usize = 100;
pub const MAX_SCROLLBACK_LINES: usize = 50_000;
pub const DEFAULT_SCROLLBACK_MAX_BYTES: usize = 10 * 1024 * 1024;

#[derive(Clone, Copy, Debug)]
pub struct TerminalTheme {
    pub foreground: u32,
    pub background: u32,
    pub cursor: u32,
    pub selection_rgba: u32,
    pub ansi: [u32; 16],
}

pub const DEFAULT_THEME: TerminalTheme = TerminalTheme {
    foreground: 0xf4f4f5,
    background: 0x09090b,
    cursor: 0xe4e4e7,
    selection_rgba: 0x60a5fa4d,
    ansi: [
        0x18181b, 0xef4444, 0x22c55e, 0xeab308, 0x3b82f6, 0xc084fc, 0x06b6d4, 0xe4e4e7, 0x52525b,
        0xf87171, 0x4ade80, 0xfacc15, 0x60a5fa, 0xd8b4fe, 0x22d3ee, 0xffffff,
    ],
};

#[derive(Clone, Copy, Debug)]
pub struct VtSettings {
    pub scrollback_lines: usize,
    pub theme: TerminalTheme,
    // None follows the VT application (DECSCUSR and DECSET 12).
    pub cursor_style: Option<CursorVisualStyle>,
    pub cursor_blink: Option<bool>,
    pub mac_option_as_meta: bool,
    pub suppress_auto_replies: bool,
}

impl Default for VtSettings {
    fn default() -> Self {
        Self {
            scrollback_lines: DEFAULT_SCROLLBACK_LINES,
            theme: DEFAULT_THEME,
            cursor_style: None,
            cursor_blink: None,
            mac_option_as_meta: true,
            suppress_auto_replies: false,
        }
    }
}

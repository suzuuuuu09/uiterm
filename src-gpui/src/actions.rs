use ghostty_vt::render::CursorVisualStyle;
use gpui::{Action, KeyBinding, KeyContext};

use crate::{fonts::FontPreset, locale::Locale};

#[derive(Action, Clone, Copy, Debug, PartialEq)]
#[action(namespace = uiterm, no_json)]
pub enum TerminalAction {
    Restart,
    Reconnect,
    Copy,
    Paste,
    SelectAll,
    ClearSelection,
    ZoomIn,
    ZoomOut,
    ZoomReset,
    CycleFont,
    SetFontPreset(FontPreset),
    ToggleNerdFallback,
    SetCursor {
        style: Option<CursorVisualStyle>,
        blink: Option<bool>,
    },
    SetLocale(Locale),
    #[cfg(target_os = "macos")]
    ToggleRenderCache,
    #[cfg(target_os = "macos")]
    Quit,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ActionMessage {
    Starting,
    Composing,
    Unfocused,
    NoSelection,
    NoConnection,
    CannotReconnect,
    CannotRestartPersistentSession,
    EmptyClipboard,
    PasteFailed,
    ReconnectFailed,
    RestartFailed,
    NerdFontOn,
    NerdFontOff,
}

impl ActionMessage {
    pub fn text(self, locale: Locale) -> &'static str {
        use ActionMessage::*;
        match self {
            Starting => locale.label("Starting terminal…", "端末を起動中です"),
            Composing => locale.label("IME composition is active", "IME変換中です"),
            Unfocused => locale.label("Terminal is not focused", "端末にフォーカスがありません"),
            NoSelection => locale.label("No text selected", "テキストが選択されていません"),
            NoConnection => locale.label("Terminal is disconnected", "端末が接続されていません"),
            CannotReconnect => locale.label(
                "No session to reconnect",
                "再接続できるセッションがありません",
            ),
            CannotRestartPersistentSession => locale.label(
                "Restart is unavailable for persistent sessions",
                "永続セッションでは再起動できません",
            ),
            EmptyClipboard => {
                locale.label("No clipboard text", "クリップボードにテキストがありません")
            }
            PasteFailed => locale.label("Paste failed", "貼り付けに失敗しました"),
            ReconnectFailed => locale.label("Reconnect failed", "再接続に失敗しました"),
            RestartFailed => locale.label("Terminal startup failed", "端末の起動に失敗しました"),
            NerdFontOn => locale.label("Nerd Font: on", "Nerd Font: 有効"),
            NerdFontOff => locale.label("Nerd Font: off", "Nerd Font: 無効"),
        }
    }
}

#[derive(Clone, Copy)]
pub struct ActionState {
    pub focused: bool,
    pub composing: bool,
    pub starting: bool,
    pub has_selection: bool,
    pub connected: bool,
    pub reconnectable: bool,
}

impl ActionState {
    pub fn check(self, action: TerminalAction, shortcut: bool) -> Result<(), ActionMessage> {
        use ActionMessage::*;
        use TerminalAction::*;

        if shortcut && !self.focused {
            return Err(Unfocused);
        }
        if self.composing {
            return Err(Composing);
        }
        #[cfg(target_os = "macos")]
        if action == Quit {
            return Ok(());
        }
        if self.starting {
            return Err(Starting);
        }
        match action {
            Copy | ClearSelection if !self.has_selection => Err(NoSelection),
            Paste if !self.connected => Err(NoConnection),
            Reconnect if !self.reconnectable => Err(CannotReconnect),
            _ => Ok(()),
        }
    }

    pub fn key_context(self) -> KeyContext {
        let mut context = KeyContext::default();
        for action in [
            TerminalAction::SelectAll,
            TerminalAction::Copy,
            TerminalAction::Paste,
            #[cfg(target_os = "macos")]
            TerminalAction::Quit,
        ] {
            if self.check(action, true).is_ok() {
                context.add(action.key_context());
            }
        }
        context
    }
}

impl TerminalAction {
    fn key_context(self) -> &'static str {
        match self {
            Self::Copy => "UitermCopy",
            Self::Paste => "UitermPaste",
            #[cfg(target_os = "macos")]
            Self::Quit => "UitermQuit",
            _ => "UitermReady",
        }
    }

    pub fn title(self, locale: Locale) -> &'static str {
        use TerminalAction::*;
        match self {
            Restart => locale.label("Restart", "再起動"),
            Reconnect => locale.label("Reconnect", "再接続"),
            Copy => locale.label("Copy", "コピー"),
            Paste => locale.label("Paste", "貼り付け"),
            SelectAll => locale.label("Select all", "全選択"),
            ClearSelection => locale.label("Clear selection", "選択解除"),
            ZoomIn => locale.label("Zoom in", "拡大"),
            ZoomOut => locale.label("Zoom out", "縮小"),
            ZoomReset => locale.label("Reset zoom", "ズームをリセット"),
            CycleFont | SetFontPreset(_) => locale.label("Font preset", "フォントプリセット"),
            ToggleNerdFallback => locale.label("Toggle Nerd Font", "Nerd Font切替"),
            SetCursor { .. } => locale.label("Cursor blink", "カーソル点滅"),
            SetLocale(_) => locale.label("Language", "言語"),
            #[cfg(target_os = "macos")]
            ToggleRenderCache => locale.label("Toggle render cache", "描画キャッシュ切替"),
            #[cfg(target_os = "macos")]
            Quit => locale.label("Quit", "終了"),
        }
    }
}

pub fn default_bindings() -> impl Iterator<Item = KeyBinding> {
    use TerminalAction::*;

    #[cfg(target_os = "macos")]
    let keys = [
        ("cmd-c", Copy),
        ("cmd-v", Paste),
        ("cmd-a", SelectAll),
        ("cmd-=", ZoomIn),
        ("cmd-+", ZoomIn),
        ("cmd-shift-=", ZoomIn),
        ("cmd-shift-+", ZoomIn),
        ("cmd--", ZoomOut),
        ("cmd-0", ZoomReset),
        ("cmd-shift-f", CycleFont),
        ("cmd-shift-n", ToggleNerdFallback),
        ("cmd-shift-r", Restart),
        ("cmd-shift-c", ToggleRenderCache),
        ("cmd-q", Quit),
    ];
    #[cfg(not(target_os = "macos"))]
    let keys = [
        ("ctrl-shift-c", Copy),
        ("ctrl-shift-v", Paste),
        ("ctrl-shift-a", SelectAll),
        ("ctrl-shift-f", CycleFont),
        ("ctrl-shift-n", ToggleNerdFallback),
        ("ctrl-shift-r", Restart),
    ];

    keys.into_iter()
        .map(|(key, action)| KeyBinding::new(key, action, Some(action.key_context())))
}

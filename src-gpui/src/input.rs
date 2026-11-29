//! Keyboard mapping after GPUI action dispatch for the GPUI live terminal.
//!
//! Guarantees:
//! - Never sends Option-as-Meta or raw PTY writes while IME composition is active.
//! - Lets unmodified / Shift-only printable keys and Space propagate to GPUI's platform
//!   `NSTextInputContext` (or Wayland text-input) so English typing and Japanese IME / macSKK
//!   both work natively through `EntityInputHandler`.
//! - Leaves `Ctrl+C`, `Ctrl+D`, `Ctrl+U`, `Ctrl+R`, `Ctrl+A`, `Ctrl+E`, `Ctrl+[`, `Escape`,
//!   `Tab`, and `Shift+Tab` unhijacked for shells, Neovim, and Codex.

use ghostty_vt::key::{Key, Mods};
use gpui::Keystroke;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum KeyDispatchDecision {
    /// Let `NSTextInputContext` / `InputHandler` handle this keystroke (e.g. printable keys, IME).
    PassToIme,
    /// Suppress without forwarding to PTY (e.g. IME composing fallback).
    ConsumeNoPty,
    /// Encode key through `libghostty-vt` key encoder and send to PTY.
    SendToTerminal {
        key: Key,
        mods: Mods,
        utf8: Option<String>,
        unshifted_codepoint: Option<char>,
    },
}

/// Evaluates how a `KeyDownEvent` should be routed, respecting IME composition and shortcuts.
pub fn classify_keydown(
    keystroke: &Keystroke,
    is_composing: bool,
    mac_option_as_meta: bool,
) -> KeyDispatchDecision {
    if is_composing {
        // GPUI lets the platform IME handle composition before dispatching fallback
        // commands. Leave cancellation and platform shortcuts to the OS.
        if keystroke.modifiers.platform || keystroke.key == "escape" {
            return KeyDispatchDecision::PassToIme;
        }
        return KeyDispatchDecision::ConsumeNoPty;
    }

    // Ignore bare modifier keysyms if any arrive
    if matches!(
        keystroke.key.as_str(),
        "shift" | "control" | "alt" | "platform" | "function" | "capslock"
    ) {
        return KeyDispatchDecision::ConsumeNoPty;
    }

    // Never swallow Command/Super shortcuts that reach this fallback (let OS handle Cmd+H, Cmd+Tab, etc.)
    if keystroke.modifiers.platform {
        return KeyDispatchDecision::PassToIme;
    }

    // Unmodified or Shift-only printable keys + Space go through NSTextInputContext / IME so
    // macOS IME / macSKK can intercept romaji/kana, dead keys, and layouts cleanly.
    let no_ctrl_alt_fn =
        !keystroke.modifiers.control && !keystroke.modifiers.alt && !keystroke.modifiers.function;
    if no_ctrl_alt_fn && is_ime_text_candidate(keystroke) {
        return KeyDispatchDecision::PassToIme;
    }

    // If Option-as-Meta is disabled on macOS and only Alt(+Shift) is pressed on a printable key,
    // allow NSTextInputContext to produce the composed Option character (e.g. Option+3 -> £).
    if cfg!(target_os = "macos")
        && !mac_option_as_meta
        && keystroke.modifiers.alt
        && !keystroke.modifiers.control
        && !keystroke.modifiers.platform
        && !keystroke.modifiers.function
        && is_ime_text_candidate(keystroke)
    {
        return KeyDispatchDecision::PassToIme;
    }

    let key = gpui_key_to_ghostty(&keystroke.key);
    // GPUI discards the base key for shifted punctuation on macOS and Linux.
    // Use the reported symbol for Kitty too, since a US base key would mislabel JIS input.
    let unshifted_codepoint = logical_codepoint(&keystroke.key);
    if key == Key::Unidentified && unshifted_codepoint.is_none() && keystroke.key_char.is_none() {
        return KeyDispatchDecision::PassToIme;
    }

    let mods = gpui_mods_to_ghostty(&keystroke.modifiers);
    // GPUI reports the layout's symbol and removes Shift for punctuation. Passing
    // that symbol as printable UTF-8 lets Ghostty encode Ctrl+@ independently of
    // the physical key. Option-as-Meta uses the logical key, without Option's text.
    let utf8 = if keystroke.modifiers.function || is_non_printing_named_key(&keystroke.key) {
        None
    } else if keystroke.modifiers.control || keystroke.modifiers.alt {
        unshifted_codepoint.map(|ch| {
            if keystroke.modifiers.shift {
                ch.to_ascii_uppercase().to_string()
            } else {
                ch.to_string()
            }
        })
    } else {
        keystroke.key_char.clone().filter(|s| {
            !s.is_empty()
                && s.chars()
                    .all(|ch| !ch.is_control() && !(0xF700..=0xF8FF).contains(&(ch as u32)))
        })
    };

    KeyDispatchDecision::SendToTerminal {
        key,
        mods,
        utf8,
        unshifted_codepoint,
    }
}

fn is_non_printing_named_key(key: &str) -> bool {
    matches!(
        key,
        "enter"
            | "tab"
            | "backspace"
            | "delete"
            | "escape"
            | "up"
            | "down"
            | "left"
            | "right"
            | "home"
            | "end"
            | "pageup"
            | "pagedown"
            | "insert"
            | "f1"
            | "f2"
            | "f3"
            | "f4"
            | "f5"
            | "f6"
            | "f7"
            | "f8"
            | "f9"
            | "f10"
            | "f11"
            | "f12"
            | "f13"
            | "f14"
            | "f15"
            | "f16"
            | "f17"
            | "f18"
            | "f19"
            | "f20"
            | "f21"
            | "f22"
            | "f23"
            | "f24"
    )
}

fn is_ime_text_candidate(keystroke: &Keystroke) -> bool {
    if is_non_printing_named_key(&keystroke.key) {
        return false;
    }
    keystroke.key == "space" || keystroke.key_char.is_some() || keystroke.key.chars().count() == 1
}

pub fn gpui_mods_to_ghostty(mods: &gpui::Modifiers) -> Mods {
    let mut out = Mods::empty();
    if mods.shift {
        out |= Mods::SHIFT;
    }
    if mods.alt {
        out |= Mods::ALT;
    }
    if mods.control {
        out |= Mods::CTRL;
    }
    if mods.platform {
        out |= Mods::SUPER;
    }
    out
}

pub fn gpui_key_to_ghostty(key: &str) -> Key {
    match key {
        "a" => Key::A,
        "b" => Key::B,
        "c" => Key::C,
        "d" => Key::D,
        "e" => Key::E,
        "f" => Key::F,
        "g" => Key::G,
        "h" => Key::H,
        "i" => Key::I,
        "j" => Key::J,
        "k" => Key::K,
        "l" => Key::L,
        "m" => Key::M,
        "n" => Key::N,
        "o" => Key::O,
        "p" => Key::P,
        "q" => Key::Q,
        "r" => Key::R,
        "s" => Key::S,
        "t" => Key::T,
        "u" => Key::U,
        "v" => Key::V,
        "w" => Key::W,
        "x" => Key::X,
        "y" => Key::Y,
        "z" => Key::Z,
        "0" => Key::Digit0,
        "1" => Key::Digit1,
        "2" => Key::Digit2,
        "3" => Key::Digit3,
        "4" => Key::Digit4,
        "5" => Key::Digit5,
        "6" => Key::Digit6,
        "7" => Key::Digit7,
        "8" => Key::Digit8,
        "9" => Key::Digit9,
        "`" => Key::Backquote,
        "-" => Key::Minus,
        "=" => Key::Equal,
        "[" => Key::BracketLeft,
        "]" => Key::BracketRight,
        "\\" => Key::Backslash,
        ";" => Key::Semicolon,
        "'" => Key::Quote,
        "," => Key::Comma,
        "." => Key::Period,
        "/" => Key::Slash,
        "space" | " " => Key::Space,
        "enter" => Key::Enter,
        "tab" => Key::Tab,
        "backspace" => Key::Backspace,
        "delete" => Key::Delete,
        "escape" => Key::Escape,
        "up" => Key::ArrowUp,
        "down" => Key::ArrowDown,
        "left" => Key::ArrowLeft,
        "right" => Key::ArrowRight,
        "home" => Key::Home,
        "end" => Key::End,
        "pageup" => Key::PageUp,
        "pagedown" => Key::PageDown,
        "insert" => Key::Insert,
        "f1" => Key::F1,
        "f2" => Key::F2,
        "f3" => Key::F3,
        "f4" => Key::F4,
        "f5" => Key::F5,
        "f6" => Key::F6,
        "f7" => Key::F7,
        "f8" => Key::F8,
        "f9" => Key::F9,
        "f10" => Key::F10,
        "f11" => Key::F11,
        "f12" => Key::F12,
        "f13" => Key::F13,
        "f14" => Key::F14,
        "f15" => Key::F15,
        "f16" => Key::F16,
        "f17" => Key::F17,
        "f18" => Key::F18,
        "f19" => Key::F19,
        "f20" => Key::F20,
        "f21" => Key::F21,
        "f22" => Key::F22,
        "f23" => Key::F23,
        "f24" => Key::F24,
        _ => Key::Unidentified,
    }
}

fn logical_codepoint(key: &str) -> Option<char> {
    if key == "space" {
        return Some(' ');
    }

    let mut chars = key.chars();
    let ch = chars.next()?;
    (chars.next().is_none() && !ch.is_control()).then_some(ch)
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::Modifiers;

    #[test]
    fn printable_keys_pass_to_ime_while_ctrl_alt_and_special_keys_encode() {
        let plain_a = Keystroke {
            modifiers: Modifiers::none(),
            key: "a".into(),
            key_char: Some("a".into()),
        };
        assert_eq!(
            classify_keydown(&plain_a, false, true),
            KeyDispatchDecision::PassToIme
        );

        let shift_j = Keystroke {
            modifiers: Modifiers {
                shift: true,
                ..Modifiers::none()
            },
            key: "j".into(),
            key_char: Some("J".into()),
        };
        assert_eq!(
            classify_keydown(&shift_j, false, true),
            KeyDispatchDecision::PassToIme
        );

        let ctrl_c = Keystroke {
            modifiers: Modifiers {
                control: true,
                ..Modifiers::none()
            },
            key: "c".into(),
            key_char: None,
        };
        assert!(matches!(
            classify_keydown(&ctrl_c, false, true),
            KeyDispatchDecision::SendToTerminal {
                key: Key::C,
                mods,
                ..
            } if mods == Mods::CTRL
        ));

        let opt_b = Keystroke {
            modifiers: Modifiers {
                alt: true,
                ..Modifiers::none()
            },
            key: "b".into(),
            key_char: Some("∫".into()),
        };
        assert!(matches!(
            classify_keydown(&opt_b, false, true),
            KeyDispatchDecision::SendToTerminal {
                key: Key::B,
                mods,
                utf8: Some(ref text),
                ..
            } if mods == Mods::ALT && text == "b"
        ));
    }

    #[test]
    fn modified_punctuation_uses_the_layout_symbol_on_the_wire() {
        let mut vt = crate::vt::VtTerminal::new(
            80,
            24,
            crate::settings::VtSettings {
                scrollback_lines: 0,
                ..Default::default()
            },
        )
        .unwrap();
        for (symbol, expected) in [
            ("@", b"\0".as_slice()),
            (":", b"\x1b[58;5u".as_slice()),
            ("-", b"\x1f".as_slice()),
            ("^", b"\x1e".as_slice()),
            ("_", b"\x1f".as_slice()),
        ] {
            let keystroke = Keystroke {
                modifiers: Modifiers {
                    control: true,
                    ..Modifiers::none()
                },
                key: symbol.into(),
                key_char: None,
            };
            let KeyDispatchDecision::SendToTerminal {
                key,
                mods,
                utf8,
                unshifted_codepoint,
            } = classify_keydown(&keystroke, false, true)
            else {
                panic!("Ctrl+{symbol} did not reach the terminal");
            };
            assert_eq!(
                vt.encode_key(key, mods, utf8.as_deref(), unshifted_codepoint),
                expected
            );
        }

        for (shift, symbol, expected) in [
            (false, "@", b"\x1b@".as_slice()),
            (true, "b", b"\x1bB".as_slice()),
        ] {
            let keystroke = Keystroke {
                modifiers: Modifiers {
                    alt: true,
                    shift,
                    ..Modifiers::none()
                },
                key: symbol.into(),
                key_char: None,
            };
            let KeyDispatchDecision::SendToTerminal {
                key,
                mods,
                utf8,
                unshifted_codepoint,
            } = classify_keydown(&keystroke, false, true)
            else {
                panic!("Alt+{symbol} did not reach the terminal");
            };
            assert_eq!(
                vt.encode_key(key, mods, utf8.as_deref(), unshifted_codepoint),
                expected
            );
        }

        vt.feed(b"\x1b[>1u");
        let ctrl_minus = Keystroke {
            modifiers: Modifiers {
                control: true,
                ..Modifiers::none()
            },
            key: "-".into(),
            key_char: None,
        };
        let KeyDispatchDecision::SendToTerminal {
            key,
            mods,
            utf8,
            unshifted_codepoint,
        } = classify_keydown(&ctrl_minus, false, true)
        else {
            panic!("Ctrl+- did not reach the terminal in Kitty mode");
        };
        assert_eq!(
            vt.encode_key(key, mods, utf8.as_deref(), unshifted_codepoint),
            b"\x1b[45;5u"
        );
    }

    #[test]
    fn gpui_logical_punctuation_encodes_without_inventing_a_physical_layout() {
        for (kitty, cases) in [
            (false, [b"\x1b@".as_slice(), b"\x1b:".as_slice()]),
            (true, [b"\x1b[64;3u".as_slice(), b"\x1b[58;3u".as_slice()]),
        ] {
            let mut vt = crate::vt::VtTerminal::new(
                80,
                24,
                crate::settings::VtSettings {
                    scrollback_lines: 0,
                    ..Default::default()
                },
            )
            .unwrap();
            if kitty {
                vt.feed(b"\x1b[>5u");
            }
            // GPUI clears Shift for punctuation. US Shift+2 and unshifted
            // JIS @ arrive identically for Meta; : likewise has no base key.
            for (symbol, expected) in ["@", ":"].into_iter().zip(cases) {
                let stroke = Keystroke {
                    modifiers: Modifiers {
                        alt: true,
                        ..Modifiers::none()
                    },
                    key: symbol.into(),
                    key_char: None,
                };
                let KeyDispatchDecision::SendToTerminal {
                    key,
                    mods,
                    utf8,
                    unshifted_codepoint,
                } = classify_keydown(&stroke, false, true)
                else {
                    panic!("layout symbol must reach the terminal");
                };
                assert_eq!(
                    vt.encode_key(key, mods, utf8.as_deref(), unshifted_codepoint),
                    expected
                );
            }
        }
    }

    #[test]
    fn composing_leaves_platform_shortcuts_and_escape_to_ime_and_blocks_enter() {
        let cmd_c = Keystroke {
            modifiers: Modifiers {
                platform: true,
                ..Modifiers::none()
            },
            key: "c".into(),
            key_char: None,
        };
        assert_eq!(
            classify_keydown(&cmd_c, true, true),
            KeyDispatchDecision::PassToIme
        );

        let enter = Keystroke {
            modifiers: Modifiers::none(),
            key: "enter".into(),
            key_char: Some("\n".into()),
        };
        assert_eq!(
            classify_keydown(&enter, true, true),
            KeyDispatchDecision::ConsumeNoPty
        );

        let escape = Keystroke {
            modifiers: Modifiers::none(),
            key: "escape".into(),
            key_char: None,
        };
        assert_eq!(
            classify_keydown(&escape, true, true),
            KeyDispatchDecision::PassToIme
        );
    }
}

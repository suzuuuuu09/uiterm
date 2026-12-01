use super::*;

fn terminal_window(
    cx: &mut gpui::TestAppContext,
) -> (Entity<LiveTerminalView>, &mut gpui::VisualTestContext) {
    cx.update(|cx| cx.bind_keys(actions::default_bindings()));
    cx.add_window_view(|window, cx| {
        window.activate_window();
        let config = CliConfig::parse(&["uiterm".into(), "--font-size".into(), "19".into()]);
        let style = RenderStyleConfig::new(config.font.clone());
        let metrics = measure_cell_metrics(window.text_system(), &style);
        LiveTerminalView::new_idle(config, style, metrics, ShutdownState::default(), window, cx)
    })
}

fn propagates(key: &str, window: &mut Window, cx: &mut App) -> bool {
    !window.dispatch_keystroke(gpui::Keystroke::parse(key).unwrap(), cx)
}

#[gpui::test]
fn key_dispatch_preserves_copy_ime_and_pty_fallbacks(cx: &mut gpui::TestAppContext) {
    let (view, cx) = terminal_window(cx);
    let (handle, mut rx) = HerdrHandle::test_writer();
    cx.update(|window, cx| {
        assert!(window.is_window_active());
        cx.write_to_clipboard(ClipboardItem::new_string("sentinel".into()));
        view.update(cx, |view, cx| {
            view.herdr_handle = Some(handle);
            view.vt.feed(b"selected");
            cx.notify();
        });
        window.draw(cx).clear();

        let copy = if cfg!(target_os = "macos") {
            "cmd-c"
        } else {
            "ctrl-shift-c"
        };
        let select_all = if cfg!(target_os = "macos") {
            "cmd-a"
        } else {
            "ctrl-shift-a"
        };
        let paste = if cfg!(target_os = "macos") {
            "cmd-v"
        } else {
            "ctrl-shift-v"
        };

        assert_eq!(propagates(copy, window, cx), cfg!(target_os = "macos"));
        if !cfg!(target_os = "macos") {
            assert_eq!(
                rx.try_recv().unwrap(),
                [herdr::Frame::data(1, b"\x1b[99;6u".to_vec())]
            );
        }
        assert_eq!(
            cx.read_from_clipboard().unwrap().text().as_deref(),
            Some("sentinel")
        );
        assert!(!propagates(select_all, window, cx));
        assert!(!propagates(copy, window, cx));
        assert_eq!(
            cx.read_from_clipboard().unwrap().text().unwrap().trim(),
            "selected"
        );

        // Keep the rendered binding, but start preedit before the next dispatch.
        window.draw(cx).clear();
        view.update(cx, |view, _| {
            view.ime.replace_and_mark_text_in_range(None, "かな", None)
        });
        assert_eq!(propagates(copy, window, cx), cfg!(target_os = "macos"));
        assert!(view.read(cx).ime.is_composing());
        assert!(view.read(cx).action_error.is_none());
        assert!(rx.try_recv().is_err());

        view.update(cx, |view, cx| {
            view.ime.unmark_text();
            cx.notify();
        });
        view.update(cx, |view, cx| {
            view.invoke_action(TerminalAction::ClearSelection, false, window, cx);
            assert!(!view.vt.has_selection());
            view.vt.feed(b"\x1b[?2004h");
        });
        window.draw(cx).clear();
        view.update(cx, |view, _| {
            view.session_error = Some("writer queue full".into())
        });
        cx.write_to_clipboard(ClipboardItem::new_string("日本語".into()));
        assert!(!propagates(paste, window, cx));
        assert!(view.read(cx).session_error.is_none());
        assert_eq!(
            rx.try_recv().unwrap(),
            [herdr::Frame::data(
                1,
                "\x1b[200~日本語\x1b[201~".as_bytes().to_vec()
            )],
        );

        assert!(!propagates("ctrl-shift-c", window, cx));
        assert_eq!(
            rx.try_recv().unwrap(),
            [herdr::Frame::data(1, b"\x1b[99;6u".to_vec())]
        );
        assert!(!propagates("ctrl-c", window, cx));
        assert_eq!(rx.try_recv().unwrap(), [herdr::Frame::data(1, vec![3])]);
        assert!(!propagates("a", window, cx));
        assert_eq!(
            rx.try_recv().unwrap(),
            [herdr::Frame::data(1, b"a".to_vec())]
        );
    });
}

#[gpui::test]
fn persistent_terminal_restart_explains_why_it_is_unavailable(cx: &mut gpui::TestAppContext) {
    let (view, cx) = terminal_window(cx);
    cx.update(|window, cx| {
        view.update(cx, |view, cx| {
            view.config.persistent = Some(Selection {
                profile: "test".into(),
                operation: "terminal".into(),
            });
            view.invoke_action(TerminalAction::Restart, false, window, cx);
            let (_, message, _) = view.action_error.as_ref().expect("restart feedback");
            assert_eq!(
                message.text(locale::Locale::Japanese),
                "永続セッションでは再起動できません"
            );
        });
    });
}

#[gpui::test]
fn shortcuts_do_not_execute_while_starting_or_when_terminal_loses_focus(
    cx: &mut gpui::TestAppContext,
) {
    let (view, cx) = terminal_window(cx);
    let select_all = if cfg!(target_os = "macos") {
        "cmd-a"
    } else {
        "ctrl-shift-a"
    };
    cx.update(|window, cx| {
        view.update(cx, |view, cx| {
            view.vt.feed(b"available after startup");
            view.startup_task = Some(cx.spawn(async |_, _| std::future::pending().await));
            cx.notify();
        });
        assert!(!propagates(select_all, window, cx));
        assert!(!view.read(cx).vt.has_selection());

        view.update(cx, |view, cx| {
            view.invoke_action(TerminalAction::Restart, false, window, cx);
            assert_eq!(
                view.action_error,
                Some((TerminalAction::Restart, ActionMessage::Starting, None))
            );
            view.startup_task = None;
            cx.notify();
        });
        window.blur();
        propagates(select_all, window, cx);
        assert!(!view.read(cx).vt.has_selection());
    });
}

#[gpui::test]
fn action_updates_render_preferences_and_zoom_resets_to_launch_size(cx: &mut gpui::TestAppContext) {
    use TerminalAction::*;
    let (view, cx) = terminal_window(cx);
    let (handle, mut rx) = HerdrHandle::test_writer();
    cx.update(|window, cx| {
        view.update(cx, |view, cx| {
            view.herdr_handle = Some(handle);
            for action in [
                ZoomIn,
                SetFontPreset(FontPreset::Default),
                ToggleNerdFallback,
            ] {
                view.invoke_action(action, false, window, cx);
            }
            assert_eq!(view.style.settings.font_size, 20.0);
            assert!(!view.style.settings.nerd_font_fallback);
        });
        window.draw(cx).clear();
        assert_eq!(view.read(cx).presented_ime_font.1, 20.0);
        let resized = view.read(cx);
        assert_eq!(
            rx.try_recv().unwrap(),
            [herdr::Frame::resize(
                1,
                resized.vt.cols(),
                resized.vt.rows()
            )]
        );

        view.update(cx, |view, cx| {
            for action in [
                ZoomReset,
                SetCursor {
                    style: Some(CursorVisualStyle::Bar),
                    blink: Some(false),
                },
                SetLocale(locale::Locale::Japanese),
            ] {
                view.invoke_action(action, false, window, cx);
            }
            assert_eq!(view.config.font.font_size, 19.0);
            assert_eq!(view.style.settings.font_size, 19.0);
            assert_eq!(view.locale, locale::Locale::Japanese);
            let cursor = view.vt.snapshot().unwrap().cursor;
            assert_eq!(cursor.visual_style, CursorVisualStyle::Bar);
            assert!(!cursor.blinking);

            let mut replay =
                VtTerminal::new(view.vt.cols(), view.vt.rows(), view.config.terminal).unwrap();
            replay.feed(b"\x1b[1 q");
            let cursor = replay.snapshot().unwrap().cursor;
            assert_eq!(cursor.visual_style, CursorVisualStyle::Bar);
            assert!(!cursor.blinking);
        });
        window.draw(cx).clear();
        let view = view.read(cx);
        let frame = view.presented_frame.as_ref().unwrap();
        assert_eq!(view.presented_ime_font.1, 19.0);
        assert_eq!(
            view.vt.cell_pixel_size(),
            Some((
                f32::from(frame.metrics.cell_width).round() as u32,
                f32::from(frame.metrics.row_height).round() as u32,
            ))
        );
    });
}

#[cfg(target_os = "macos")]
#[gpui::test]
fn macos_zoom_cache_and_quit_keep_their_default_keys(cx: &mut gpui::TestAppContext) {
    let (view, cx) = terminal_window(cx);
    let (handle, _rx) = HerdrHandle::test_writer();
    cx.update(|window, cx| {
        for (key, expected_size) in [
            ("cmd-=", 20.0),
            ("cmd-+", 21.0),
            ("cmd-shift-=", 22.0),
            ("cmd--", 21.0),
            ("cmd-0", 19.0),
        ] {
            assert!(!propagates(key, window, cx), "{key}");
            assert_eq!(view.read(cx).style.settings.font_size, expected_size);
        }

        let previous_cache = view.read(cx).cache.mode;
        assert!(!propagates("cmd-shift-c", window, cx));
        assert!(view.read(cx).cache.mode != previous_cache);

        view.update(cx, |view, cx| {
            view.herdr_handle = Some(handle);
            view.ime.replace_and_mark_text_in_range(None, "かな", None);
            cx.notify();
        });
        assert!(propagates("cmd-q", window, cx));
        assert!(view.read(cx).herdr_handle.is_some());

        view.update(cx, |view, cx| {
            view.ime.unmark_text();
            view.startup_task = Some(cx.spawn(async |_, _| std::future::pending().await));
            cx.notify();
        });
        assert!(!propagates("cmd-q", window, cx));
        assert!(view.read(cx).herdr_handle.is_some());
        assert!(view.read(cx).startup_task.is_some());
        assert!(view.read(cx).shutdown_state.quitting.get());
    });
}

#[cfg(debug_assertions)]
#[gpui::test]
fn toolbar_copy_feedback_keeps_the_pty_grid(cx: &mut gpui::TestAppContext) {
    let (view, cx) = terminal_window(cx);
    let (handle, mut rx) = HerdrHandle::test_writer();
    let grid = cx.update(|window, cx| {
        view.update(cx, |view, cx| {
            view.locale = locale::Locale::English;
            view.herdr_handle = Some(handle);
            cx.notify();
        });
        window.draw(cx).clear();
        let view = view.read(cx);
        (view.vt.cols(), view.vt.rows())
    });
    while rx.try_recv().is_ok() {}

    let copy = cx.debug_bounds("Copy").expect("copy button").center();
    cx.simulate_click(copy, gpui::Modifiers::none());
    cx.update(|window, cx| {
        window.draw(cx).clear();
        let view = view.read(cx);
        assert_eq!(
            view.action_error,
            Some((TerminalAction::Copy, ActionMessage::NoSelection, None))
        );
        assert_eq!((view.vt.cols(), view.vt.rows()), grid);
        assert!(rx.try_recv().is_err());
    });
    for mods in [
        gpui::Modifiers {
            shift: true,
            ..Default::default()
        },
        gpui::Modifiers::none(),
    ] {
        cx.simulate_modifiers_change(mods);
    }
    cx.update(|_, cx| assert!(view.read(cx).action_error.is_some()));

    cx.update(|window, cx| {
        view.update(cx, |view, cx| {
            view.vt.feed(b"\x1b[?1000h");
            cx.notify();
        });
        window.draw(cx).clear();
    });
    let toast = cx
        .debug_bounds("terminal-action-feedback")
        .unwrap()
        .center();
    cx.simulate_click(toast, gpui::Modifiers::none());
    assert!(rx.try_recv().is_err());

    cx.simulate_input("a");
    cx.update(|_, cx| assert!(view.read(cx).action_error.is_none()));
}

#[gpui::test]
#[ignore = "requires a built uiterm and isolated herdr-core"]
fn reconnect_action_uses_updated_typography_before_next_draw(cx: &mut gpui::TestAppContext) {
    let (view, cx) = terminal_window(cx);
    let binary = std::env::var_os("UITERM_TEST_BIN").expect("path to built uiterm");
    let options = HerdrStartOptions {
        argv: Some(vec!["/bin/cat".into()]),
        wrap_iutf8: false,
        ..HerdrStartOptions::default()
    };
    let (guard, _, _) = HerdrGuard::start_with_executable(options, binary.as_ref()).unwrap();

    cx.update(|window, cx| {
        window.draw(cx).clear();
        view.update(cx, |view, cx| {
            let before = view.vt.cell_pixel_size().unwrap();
            let before_grid = (view.vt.cols(), view.vt.rows());
            view.herdr_guard = Some(guard);
            view.session_closed = Some(CloseInfo {
                reason: "disconnected".into(),
                exit_code: None,
                signal: None,
            });
            for _ in 0..4 {
                view.invoke_action(TerminalAction::ZoomIn, false, window, cx);
            }
            view.invoke_action(
                TerminalAction::SetCursor {
                    style: Some(CursorVisualStyle::Bar),
                    blink: Some(false),
                },
                false,
                window,
                cx,
            );
            view.invoke_action(TerminalAction::Reconnect, true, window, cx);

            assert!(view.action_error.is_none());
            assert!(view.session_closed.is_none());
            assert_ne!(view.vt.cell_pixel_size(), Some(before));
            assert_eq!(view.presented_ime_font.1, 23.0);
            assert!(view.last_ime_anchor.is_none());
            assert!(view.vt.cols() < before_grid.0 && view.vt.rows() < before_grid.1);
            let cursor = view.vt.snapshot().unwrap().cursor;
            assert_eq!(cursor.visual_style, CursorVisualStyle::Bar);
            assert!(!cursor.blinking);
        });
    });
}

#[gpui::test]
fn toolbar_keeps_requested_rows_in_a_narrow_window(cx: &mut gpui::TestAppContext) {
    let (view, cx) = terminal_window(cx);
    let viewport = cx.update(|window, cx| {
        let view = view.read(cx);
        let mut config = view.config.clone();
        config.cols = 25;
        config.rows = 10;
        live_window_size(
            &config,
            &measure_cell_metrics(window.text_system(), &view.style),
        )
    });
    cx.simulate_resize(viewport);
    cx.update(|window, cx| {
        window.draw(cx).clear();
        assert_eq!(view.read(cx).vt.rows(), 10);
    });
}

#[gpui::test]
fn closed_resize_writer_notifies_once(cx: &mut gpui::TestAppContext) {
    let (view, cx) = terminal_window(cx);
    let (handle, receiver) = HerdrHandle::test_writer();
    drop(receiver);
    let notifications = std::rc::Rc::new(std::cell::Cell::new(0));

    let observer = cx.update(|window, cx| {
        window.draw(cx).clear();
        view.update(cx, |view, _| {
            view.herdr_handle = Some(handle);
            view.style.settings.font_size += 4.0;
        });
        let notifications = notifications.clone();
        cx.observe(&view, move |_, _| {
            notifications.set(notifications.get() + 1)
        })
    });

    cx.update(|window, cx| window.draw(cx).clear());
    assert_eq!(notifications.get(), 1);
    cx.update(|window, cx| window.draw(cx).clear());
    assert_eq!(notifications.get(), 1);
    drop(observer);
}

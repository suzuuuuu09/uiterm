use super::*;
use raw_window_handle::{HasWindowHandle, RawWindowHandle};

pub(super) fn open(
    cx: &mut App,
    options: WindowOptions,
    terminal: impl FnOnce(&mut Window, &mut App) -> Entity<LiveTerminalView>,
    initial: std::ffi::OsString,
) {
    #[cfg(target_os = "macos")]
    let initial = match initial.to_str().and_then(mac::local_url) {
        Some(url) => {
            mac::bind_keys(cx);
            url
        }
        None => {
            eprintln!(
                "browser-poc: UITERM_BROWSER_POC_URL must be an HTTP URL on 127.0.0.1; terminal only"
            );
            cx.open_window(options, terminal)
                .expect("open live GPUI terminal window");
            return;
        }
    };
    cx.open_window(options, |window, cx| {
        let terminal = terminal(window, cx);
        let handle = window.window_handle().expect("native GPUI window");
        #[cfg(not(target_os = "macos"))]
        let _ = initial;
        let view: gpui::AnyView = match handle.as_raw() {
            #[cfg(target_os = "macos")]
            RawWindowHandle::AppKit(_) => cx.new(|_| mac::Browser::new(terminal, initial)).into(),
            RawWindowHandle::Wayland(_) => {
                eprintln!("browser-poc: native Wayland handle has no GTK container; terminal only");
                terminal.into()
            }
            _ => {
                eprintln!("browser-poc: unsupported native handle; terminal only");
                terminal.into()
            }
        };
        cx.new(|_| BrowserRoot(view))
    })
    .expect("open browser PoC");
}

struct BrowserRoot(gpui::AnyView);

impl Render for BrowserRoot {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        self.0.clone()
    }
}

#[cfg(target_os = "macos")]
mod mac {
    use super::*;
    use block2::RcBlock;
    use objc2::{MainThreadMarker, rc::Retained, runtime::AnyObject, sel};
    use objc2_app_kit::{NSEvent, NSEventMask, NSEventModifierFlags, NSView};
    use std::ptr::NonNull;
    use url::Url;
    use wry::dpi::{LogicalPosition, LogicalSize};
    use wry::{NewWindowResponse, PermissionResponse, WebView, WebViewExtMacOS};

    pub(super) fn local_url(text: &str) -> Option<Url> {
        let url = Url::parse(text.trim()).ok()?;
        (url.scheme() == "http"
            && url.host_str() == Some("127.0.0.1")
            && url.username().is_empty()
            && url.password().is_none())
        .then_some(url)
    }

    fn same_origin(text: &str, initial: &Url) -> Option<Url> {
        local_url(text).filter(|url| url.origin() == initial.origin())
    }

    pub(super) struct Browser {
        terminal: Entity<LiveTerminalView>,
        initial: Url,
        key_monitor: Option<KeyMonitor>,
        web: Option<Rc<WebView>>,
        visible: bool,
        last_bounds: Rc<Cell<Option<Bounds<Pixels>>>>,
        status: &'static str,
    }

    impl Browser {
        pub(super) fn new(terminal: Entity<LiveTerminalView>, initial: Url) -> Self {
            Self {
                terminal,
                initial,
                key_monitor: None,
                web: None,
                visible: false,
                last_bounds: Rc::default(),
                status: "",
            }
        }

        fn create(&mut self, window: &Window) -> wry::Result<WebView> {
            let initial = self.initial.clone();
            let started = Instant::now();
            wry::WebViewBuilder::new()
                .with_incognito(true)
                .with_focused(false)
                .with_visible(false)
                .with_url(self.initial.as_str())
                .with_navigation_handler(move |url| same_origin(&url, &initial).is_some())
                .with_new_window_req_handler(|_, _| NewWindowResponse::Deny)
                .with_permission_handler(|_| PermissionResponse::Deny)
                .with_download_started_handler(|_, _| false)
                .with_on_page_load_handler(move |event, _| {
                    if matches!(event, wry::PageLoadEvent::Finished) {
                        println!(
                            "browser-poc: load finished {:.2} ms",
                            started.elapsed().as_secs_f64() * 1000.0
                        );
                    }
                })
                .build_as_child(window)
        }

        fn terminal_focus(&self, window: &mut Window, cx: &mut App) -> wry::Result<()> {
            if let Some(web) = &self.web {
                web.focus_parent()?;
            }
            window.focus(&self.terminal.read(cx).focus_handle);
            Ok(())
        }

        fn command(&mut self, command: Command, window: &mut Window, cx: &mut Context<Self>) {
            self.status = "";
            if let Err(error) = self.run(command, window, cx) {
                eprintln!("browser-poc: {error}");
                self.status = "操作に失敗";
            }
            cx.notify();
        }

        fn run(&mut self, command: Command, window: &mut Window, cx: &mut App) -> wry::Result<()> {
            match command {
                Command::Show => {
                    if self.web.is_none() {
                        let web = Rc::new(self.create(window)?);
                        let Some(monitor) = KeyMonitor::new(&web, &self.terminal, window, cx)
                        else {
                            self.status = "フォーカス処理を初期化できません";
                            return Ok(());
                        };
                        self.key_monitor = Some(monitor);
                        self.web = Some(web);
                    }
                    self.last_bounds.set(None);
                    self.visible = true;
                }
                Command::Hide | Command::Destroy => {
                    self.terminal_focus(window, cx)?;
                    if let Some(web) = &self.web {
                        web.set_visible(false)?;
                    }
                    self.visible = false;
                    if matches!(command, Command::Destroy) {
                        self.key_monitor = None;
                        self.web = None;
                    }
                }
                Command::Terminal => self.terminal_focus(window, cx)?,
                _ => {
                    let Some(web) = self.web.as_ref().filter(|_| self.visible) else {
                        return Ok(());
                    };
                    match command {
                        Command::Page => {
                            window.blur();
                            web.focus()?;
                        }
                        Command::Url => {
                            // shortcut: clipboard URL input, replace with a text field if adopted.
                            if let Some(url) = cx
                                .read_from_clipboard()
                                .and_then(|item| item.text())
                                .and_then(|text| same_origin(&text, &self.initial))
                            {
                                web.load_url(url.as_str())?;
                            } else {
                                self.status = "起動時と同じオリジンのURLをコピーしてください";
                            }
                        }
                        Command::Back => web.evaluate_script("history.back()")?,
                        Command::Forward => web.evaluate_script("history.forward()")?,
                        Command::Reload => web.reload()?,
                        _ => unreachable!(),
                    }
                }
            }
            Ok(())
        }
    }

    struct KeyMonitor(Retained<AnyObject>);

    impl KeyMonitor {
        fn new(
            web: &Rc<WebView>,
            terminal: &Entity<LiveTerminalView>,
            window: &Window,
            cx: &App,
        ) -> Option<Self> {
            let terminal = terminal.read(cx);
            let shutdown_state = terminal.shutdown_state.clone();
            let focus = terminal.focus_handle.clone();
            let handle = window.window_handle();
            let app = cx.to_async();
            let web = Rc::downgrade(web);
            let block = RcBlock::new(move |event: NonNull<NSEvent>| {
                // AppKit invokes the monitor on the main thread with a live event.
                let key = unsafe { event.as_ref() };
                let Some(web) = web.upgrade() else {
                    return event.as_ptr();
                };
                let native = web.webview();
                let mtm = MainThreadMarker::new().expect("AppKit event on main thread");
                let Some(responder) = key
                    .window(mtm)
                    .filter(|window| Some(window) == native.window().as_ref())
                    .and_then(|window| window.firstResponder())
                    .and_then(|responder| responder.downcast::<NSView>().ok())
                    .filter(|responder| responder.isDescendantOf(&native))
                else {
                    return event.as_ptr();
                };

                let flags = key.modifierFlags() & NSEventModifierFlags::DeviceIndependentFlagsMask;
                let command_key = (flags == NSEventModifierFlags::Command)
                    .then(|| {
                        key.charactersIgnoringModifiers()
                            .map(|value| value.to_string())
                    })
                    .flatten();
                // Quit is app-wide even while AppKit owns the browser's keyboard focus.
                if command_key.as_deref() == Some("q") {
                    let _ = app.update(|cx| shutdown_state.request_quit(cx));
                    return std::ptr::null_mut();
                }

                let return_to_terminal = key.keyCode() == 21
                    && flags == (NSEventModifierFlags::Control | NSEventModifierFlags::Option);
                let handled = app
                    .update(|cx| {
                        handle
                            .update(cx, |_, window, _| {
                                if return_to_terminal && web.focus_parent().is_ok() {
                                    window.focus(&focus);
                                    return true;
                                }
                                if focus.is_focused(window) {
                                    window.blur();
                                }
                                false
                            })
                            .unwrap_or(false)
                    })
                    .unwrap_or(false);
                if handled {
                    return std::ptr::null_mut();
                }

                // Child Wry views decline AppKit key equivalents. Deliver Command
                // combinations to the focused WebKit responder before GPUI sees them.
                if flags.contains(NSEventModifierFlags::Command) {
                    let edit = match command_key.as_deref() {
                        Some("a") => Some(sel!(selectAll:)),
                        Some("c") => Some(sel!(copy:)),
                        Some("v") => Some(sel!(paste:)),
                        Some("x") => Some(sel!(cut:)),
                        _ => None,
                    };
                    if let Some(edit) = edit {
                        // These selectors use the standard AppKit action signature.
                        unsafe { responder.tryToPerform_with(edit, None) };
                    } else {
                        responder.keyDown(key);
                    }
                    return std::ptr::null_mut();
                }
                event.as_ptr()
            });
            // The monitor either returns the same live event or consumes it with null.
            unsafe {
                NSEvent::addLocalMonitorForEventsMatchingMask_handler(NSEventMask::KeyDown, &block)
            }
            .map(Self)
        }
    }

    impl Drop for KeyMonitor {
        fn drop(&mut self) {
            // The token belongs to this monitor and is removed on the GPUI thread.
            unsafe { NSEvent::removeMonitor(&self.0) };
        }
    }

    #[derive(Clone, Copy, Debug, PartialEq, gpui::Action)]
    #[action(no_json)]
    enum Command {
        Show,
        Hide,
        Destroy,
        Terminal,
        Page,
        Url,
        Back,
        Forward,
        Reload,
    }

    const COMMANDS: [(&str, Command); 9] = [
        ("表示", Command::Show),
        ("非表示", Command::Hide),
        ("破棄", Command::Destroy),
        ("端末", Command::Terminal),
        ("ページ", Command::Page),
        ("URL貼付", Command::Url),
        ("戻る", Command::Back),
        ("進む", Command::Forward),
        ("再読込", Command::Reload),
    ];

    pub(super) fn bind_keys(cx: &mut App) {
        cx.bind_keys(COMMANDS.iter().enumerate().map(|(i, (_, command))| {
            KeyBinding::new(&format!("ctrl-alt-{}", i + 1), *command, Some("BrowserPoc"))
        }));
    }

    impl Render for Browser {
        fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            let web = self.web.clone().filter(|_| self.visible);
            let last_bounds = self.last_bounds.clone();
            div()
                .id("browser-poc")
                .key_context("BrowserPoc")
                .on_action(cx.listener(|this, command: &Command, window, cx| {
                    this.command(*command, window, cx);
                }))
                .flex()
                .flex_col()
                .size_full()
                .bg(rgb(BG_SURFACE))
                .text_color(rgb(FG_PRIMARY))
                .child(
                    div()
                        .flex()
                        .h(px(30.0))
                        .flex_none()
                        .items_center()
                        .gap_1()
                        .children(COMMANDS.into_iter().map(|(label, command)| {
                            div()
                                .id(label)
                                .w(px(76.0))
                                .text_center()
                                .cursor_pointer()
                                .hover(|style| style.bg(rgb(BORDER_SUBTLE)))
                                .on_click(cx.listener(move |this, _, window, cx| {
                                    this.command(command, window, cx);
                                }))
                                .child(label)
                        }))
                        .child(self.status),
                )
                .child(
                    div()
                        .flex()
                        .flex_1()
                        .min_h_0()
                        .child(
                            div()
                                .w(if self.visible {
                                    gpui::relative(0.5)
                                } else {
                                    gpui::relative(1.0)
                                })
                                .overflow_hidden()
                                .child(self.terminal.clone()),
                        )
                        .when_some(web, |row, web| {
                            row.child(
                                gpui::canvas(
                                    move |bounds, _, _| {
                                        if last_bounds.get() == Some(bounds) {
                                            return;
                                        }
                                        let result = web
                                            .set_bounds(wry::Rect {
                                                position: LogicalPosition::new(
                                                    f32::from(bounds.origin.x),
                                                    f32::from(bounds.origin.y),
                                                )
                                                .into(),
                                                size: LogicalSize::new(
                                                    f32::from(bounds.size.width),
                                                    f32::from(bounds.size.height),
                                                )
                                                .into(),
                                            })
                                            .and_then(|_| web.set_visible(true));
                                        match result {
                                            Ok(()) => last_bounds.set(Some(bounds)),
                                            Err(error) => eprintln!("browser-poc: {error}"),
                                        }
                                    },
                                    |_, _, _, _| {},
                                )
                                .flex_1()
                                .h_full(),
                            )
                        }),
                )
        }
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        #[test]
        fn accepts_only_the_configured_loopback_origin() {
            let initial = local_url("http://127.0.0.1:8765/").unwrap();
            assert!(same_origin("http://127.0.0.1:8765/next?x=1", &initial).is_some());
            let default = local_url("http://127.0.0.1:80/").unwrap();
            assert!(same_origin("http://127.0.0.1/next", &default).is_some());
            assert!(same_origin("http://127.0.0.1:8765/", &default).is_none());
            assert!(same_origin("http://user:pass@127.0.0.1/", &default).is_none());
            for denied in [
                "http://127.0.0.1:8766/",
                "https://127.0.0.1:8765/",
                "http://127.0.0.1:8765@example.org/",
                "http://user@127.0.0.1:8765/",
                "file:///etc/hosts",
                "javascript:void(0)",
            ] {
                assert!(same_origin(denied, &initial).is_none(), "{denied}");
            }
        }
    }
}

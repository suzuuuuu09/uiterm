#[cfg(test)]
mod action_tests;
mod actions;
#[cfg(feature = "browser-poc")]
#[path = "../../poc/browser/view.rs"]
mod browser_poc;
mod diagnostics;
mod fonts;

use actions::{ActionMessage, ActionState, TerminalAction};
use diagnostics::GpuiPocView;
pub(crate) use uiterm::{herdr, os, settings, vt};
mod ime;
mod input;
mod locale;
mod renderer;

use std::cell::{Cell, RefCell};
use std::future::Future;
use std::ops::Range;
use std::rc::Rc;
use std::sync::{
    Arc,
    atomic::{AtomicI32, Ordering},
};
use std::time::{Duration, Instant};

use fonts::{
    FontPreset, FontSettings, MAX_FONT_FAMILY_LENGTH, clamp_font_size, clamp_line_height,
    layout_cells, string_cell_width,
};
use ghostty_vt::key::{Key as VtKey, Mods as VtMods};
use ghostty_vt::mouse::{
    Action as VtMouseAction, Button as VtMouseButton, EncoderSize as VtMouseSize,
};
use ghostty_vt::render::CursorVisualStyle;
use ghostty_vt::screen::Screen;
use ghostty_vt::terminal::ScrollViewport;
use gpui::{
    App, Application, Bounds, ClipboardItem, Context, Element, ElementId, ElementInputHandler,
    Entity, EntityInputHandler, FocusHandle, Focusable, Font, GlobalElementId, HitboxBehavior,
    InputHandler, InspectorElementId, IntoElement, KeyBinding, KeyDownEvent, LayoutId, MouseButton,
    MouseDownEvent, MouseMoveEvent, MouseUpEvent, PaintQuad, Pixels, Point, Render,
    ScrollWheelEvent, ShapedLine, SharedString, Style, TextRun, UTF16Selection, UnderlineStyle,
    WeakEntity, Window, WindowBounds, WindowOptions, actions, div, fill, hsla, point, prelude::*,
    px, rgb, rgba, size,
};
use herdr::{
    CloseInfo, DirCleanupGuard, HerdrGuard, HerdrHandle, HerdrOutputStream, HerdrStartOptions,
    HerdrStartupResult, SessionOutput,
};
use ime::{ImeBuffer, TerminalImeState};
use input::{KeyDispatchDecision, classify_keydown};
use renderer::{
    CellMetrics, ImeOverlayState, PreparedTerminalFrame, RenderCacheMode, RenderStyleConfig,
    RowShapeCache, measure_cell_metrics, paint_terminal_frame,
};
use settings::{DEFAULT_THEME, MAX_SCROLLBACK_LINES, MIN_SCROLLBACK_LINES, VtSettings};
use uiterm::persistent::{self, Selection};
use vt::{MAX_GRID_DIMENSION, VtTerminal, current_rss_mib, make_10k_payload};

actions!(
    gpui_poc,
    [
        ImeBackspace,
        ImeEnter,
        ImeEscape,
        FontZoomIn,
        FontZoomOut,
        FontZoomReset,
        QuitPoc
    ]
);

const BG_PRIMARY: u32 = DEFAULT_THEME.background;
const BG_SURFACE: u32 = 0x18181b;
const BORDER_SUBTLE: u32 = 0x27272a;
const FG_PRIMARY: u32 = DEFAULT_THEME.foreground;
const FG_MUTED: u32 = 0xa1a1aa;
const ACCENT_BLUE: u32 = 0x3b82f6;
const ACCENT_GREEN: u32 = 0x22c55e;
const ACCENT_RED: u32 = 0xef4444;
const ACCENT_YELLOW: u32 = 0xeab308;
const ACCENT_CYAN: u32 = 0x06b6d4;
const FAINT_BG: u32 = 0x406090;

const LIVE_TOOLBAR_HEIGHT: f32 = 30.0;
const TERM_PAD_X: f32 = 8.0;
const TERM_PAD_Y: f32 = 6.0;
const SYNC_HOLD_TIMEOUT: Duration = Duration::from_millis(100);
const CURSOR_BLINK_INTERVAL: Duration = Duration::from_millis(530);

fn install_signal_cleanup_watcher(
    runtime: &tokio::runtime::Runtime,
    exit_signal: Arc<AtomicI32>,
) -> std::io::Result<tokio::task::JoinHandle<()>> {
    use tokio::signal::unix::{SignalKind, signal};

    let _entered = runtime.enter();
    let mut terminate = signal(SignalKind::terminate())?;
    let mut interrupt = signal(SignalKind::interrupt())?;
    Ok(runtime.spawn(async move {
        let signal = tokio::select! {
            _ = terminate.recv() => libc::SIGTERM,
            _ = interrupt.recv() => libc::SIGINT,
        };
        exit_signal.store(signal, Ordering::Relaxed);
    }))
}

#[derive(Clone, Default)]
struct ShutdownState {
    views: Rc<RefCell<Vec<WeakEntity<LiveTerminalView>>>>,
    completions: Rc<RefCell<Vec<tokio::sync::watch::Receiver<()>>>>,
    quitting: Rc<Cell<bool>>,
}

impl ShutdownState {
    fn stop_view(&self, cx: &mut App, view: &WeakEntity<LiveTerminalView>) {
        let result = view.update(cx, |view, cx| view.start_shutdown(cx.background_executor()));
        if let Ok(Some(completion)) = result {
            self.completions.borrow_mut().push(completion);
        }
    }

    fn begin(&self, cx: &mut App) {
        let views = self.views.borrow().clone();
        for view in views {
            self.stop_view(cx, &view);
        }
    }

    fn wait(&self, phase: &'static str) -> impl Future<Output = ()> + use<> {
        let completions = self.completions.borrow().clone();
        async move {
            if std::env::var_os("UITERM_TEST_SHUTDOWN_TRACE").is_some()
                && completions
                    .iter()
                    .any(|completion| completion.has_changed().is_ok())
            {
                eprintln!("uiterm: {phase} shutdown wait");
            }
            for mut completion in completions {
                let _ = completion.changed().await;
            }
        }
    }

    fn request_quit(&self, cx: &mut App) {
        if self.quitting.replace(true) {
            return;
        }

        let state = self.clone();
        cx.defer(move |cx| {
            state.begin(cx);
            let stopped = state.wait("app");
            cx.spawn(async move |cx| {
                stopped.await;
                let _ = cx.update(|cx| cx.quit());
            })
            .detach();
        });
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum RunMode {
    LiveTerminal,
    ProbeUi,
    ProbeFonts,
    BenchWindow,
    BenchVt,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum BenchScenario {
    ScrollStream,
    SingleRow,
    ScrollHistory1,
    ScrollHistory6,
    NvimCtrlDu,
    Burst5MiB,
    InputLatency,
}

impl BenchScenario {
    fn from_str(s: &str) -> Self {
        match s.trim().to_ascii_lowercase().as_str() {
            "single-row" => Self::SingleRow,
            "scroll-history" | "scroll-history-1" => Self::ScrollHistory1,
            "scroll-history-6" => Self::ScrollHistory6,
            "nvim-ctrl-du" => Self::NvimCtrlDu,
            "burst-5mib" => Self::Burst5MiB,
            "input-latency" => Self::InputLatency,
            _ => Self::ScrollStream,
        }
    }

    fn label(self) -> &'static str {
        match self {
            Self::ScrollStream => "scroll-stream",
            Self::SingleRow => "single-row",
            Self::ScrollHistory1 => "scroll-history-1",
            Self::ScrollHistory6 => "scroll-history-6",
            Self::NvimCtrlDu => "nvim-ctrl-du",
            Self::Burst5MiB => "burst-5mib",
            Self::InputLatency => "input-latency",
        }
    }
}

#[derive(Debug, Clone)]
struct CliConfig {
    mode: RunMode,
    cols: u16,
    rows: u16,
    font: FontSettings,
    terminal: VtSettings,
    cwd: Option<String>,
    render_mode: RenderCacheMode,
    minimal: bool,
    wrap_iutf8: bool,
    cmd_argv: Option<Vec<String>>,
    scenario: BenchScenario,
    persistent: Option<Selection>,
}

impl CliConfig {
    fn parse(args: &[String]) -> Self {
        let mut mode = RunMode::LiveTerminal;
        let mut cols = 106u16;
        let mut rows = 32u16;
        let mut font = FontSettings::default();
        let mut terminal = VtSettings::default();
        let mut cwd = None;
        let mut render_mode = RenderCacheMode::DirtyRowCache;
        let mut minimal = false;
        let mut wrap_iutf8 = true;
        let mut cmd_argv: Option<Vec<String>> = None;
        let mut scenario = BenchScenario::ScrollStream;
        let mut persistent = None;

        let mut i = 1usize;
        while i < args.len() {
            match args[i].as_str() {
                "--persistent-session" => {
                    if let Some([profile, operation]) = args.get(i + 1..i + 3) {
                        persistent = Some(Selection {
                            profile: profile.clone(),
                            operation: operation.clone(),
                        });
                        i += 2;
                    } else {
                        eprintln!("uiterm: --persistent-session requires PROFILE and NAME");
                        std::process::exit(2);
                    }
                }
                "--probe-fonts" => mode = RunMode::ProbeFonts,
                "--probe-ui" => mode = RunMode::ProbeUi,
                "--bench-window" => mode = RunMode::BenchWindow,
                "--bench-vt" => mode = RunMode::BenchVt,
                "--minimal" => minimal = true,
                "--no-iutf8-wrap" => wrap_iutf8 = false,
                "--cols" => {
                    if let Some(v) = args.get(i + 1).and_then(|s| s.parse::<u16>().ok()) {
                        cols = v.clamp(1, MAX_GRID_DIMENSION);
                        i += 1;
                    }
                }
                "--rows" => {
                    if let Some(v) = args.get(i + 1).and_then(|s| s.parse::<u16>().ok()) {
                        rows = v.clamp(1, MAX_GRID_DIMENSION);
                        i += 1;
                    }
                }
                "--font-size" => {
                    if let Some(v) = args
                        .get(i + 1)
                        .and_then(|s| s.parse::<f32>().ok())
                        .filter(|size| size.is_finite())
                    {
                        font.font_size = clamp_font_size(v);
                        i += 1;
                    }
                }
                "--font-preset" => {
                    if let Some(v) = args.get(i + 1).and_then(|s| FontPreset::from_cli_name(s)) {
                        font.preset = v;
                        font.family = None;
                        i += 1;
                    }
                }
                "--font-family" => {
                    if let Some(family) = args.get(i + 1).map(|s| s.trim()).filter(|s| {
                        !s.is_empty()
                            && !s.starts_with("--")
                            && s.encode_utf16().count() <= MAX_FONT_FAMILY_LENGTH
                    }) {
                        font.family = Some(family.to_owned());
                        i += 1;
                    }
                }
                "--line-height" => {
                    if let Some(height) = args
                        .get(i + 1)
                        .and_then(|s| s.parse::<f32>().ok())
                        .filter(|height| height.is_finite())
                    {
                        font.line_height = clamp_line_height(height);
                        i += 1;
                    }
                }
                "--no-nerd-font-fallback" => font.nerd_font_fallback = false,
                "--no-mac-option-as-meta" => terminal.mac_option_as_meta = false,
                "--suppress-auto-replies" => terminal.suppress_auto_replies = true,
                "--cursor-style" => {
                    if let Some(style) = args.get(i + 1).and_then(|s| match s.as_str() {
                        "auto" => Some(None),
                        "block" => Some(Some(CursorVisualStyle::Block)),
                        "bar" => Some(Some(CursorVisualStyle::Bar)),
                        "underline" => Some(Some(CursorVisualStyle::Underline)),
                        _ => None,
                    }) {
                        terminal.cursor_style = style;
                        i += 1;
                    }
                }
                "--cursor-blink" => {
                    if let Some(blink) = args.get(i + 1).and_then(|s| match s.as_str() {
                        "auto" => Some(None),
                        "on" => Some(Some(true)),
                        "off" => Some(Some(false)),
                        _ => None,
                    }) {
                        terminal.cursor_blink = blink;
                        i += 1;
                    }
                }
                "--cwd" => {
                    if let Some(path) = args
                        .get(i + 1)
                        .filter(|path| !path.is_empty() && !path.starts_with("--"))
                    {
                        cwd = Some(path.clone());
                        i += 1;
                    }
                }
                "--scrollback-lines" => {
                    if let Some(v) = args.get(i + 1).and_then(|s| s.parse::<usize>().ok()) {
                        terminal.scrollback_lines =
                            v.clamp(MIN_SCROLLBACK_LINES, MAX_SCROLLBACK_LINES);
                        i += 1;
                    }
                }
                "--render-mode" => {
                    if let Some(v) = args.get(i + 1) {
                        render_mode = if v == "uncached" {
                            RenderCacheMode::Uncached
                        } else {
                            RenderCacheMode::DirtyRowCache
                        };
                        i += 1;
                    }
                }
                "--scenario" => {
                    if let Some(v) = args.get(i + 1) {
                        scenario = BenchScenario::from_str(v);
                        i += 1;
                    }
                }
                "--shell" => {
                    if let Some(v) = args.get(i + 1) {
                        let argv = if os::supports_login_flag(v) {
                            vec![v.clone(), "-l".to_string()]
                        } else {
                            vec![v.clone()]
                        };
                        cmd_argv = Some(argv);
                        i += 1;
                    }
                }
                "--cmd" if i + 1 < args.len() => {
                    cmd_argv = Some(args[i + 1..].to_vec());
                    break;
                }
                _ => {}
            }
            i += 1;
        }

        Self {
            mode,
            cols,
            rows,
            font,
            terminal,
            cwd,
            render_mode,
            minimal,
            wrap_iutf8,
            cmd_argv,
            scenario,
            persistent,
        }
    }
}

// ---------------------------------------------------------------------------
// Live Interactive Terminal View
// ---------------------------------------------------------------------------

struct LiveTerminalView {
    shutdown_state: ShutdownState,
    shutting_down: bool,
    config: CliConfig,
    focus_handle: FocusHandle,
    style: RenderStyleConfig,
    vt: VtTerminal,
    cache: RowShapeCache,
    presented_frame: Option<std::rc::Rc<PreparedTerminalFrame>>,
    ime: TerminalImeState,
    herdr_guard: Option<HerdrGuard>,
    herdr_handle: Option<HerdrHandle>,
    session_closed: Option<CloseInfo>,
    locale: locale::Locale,
    session_error: Option<String>,
    action_error: Option<(TerminalAction, ActionMessage, Option<String>)>,
    action_error_timer: Option<gpui::Task<()>>,
    window_active: bool,
    cursor_blink_on: bool,
    cursor_blink_armed: bool,
    sync_timer_armed: bool,
    pending_title: Option<String>,
    last_content_bounds: Option<Bounds<Pixels>>,
    last_requested_grid: Option<(u16, u16)>,
    mouse_presses: Vec<(MouseButton, bool)>,
    last_cell_w: f32,
    last_row_h: f32,
    presented_ime_font: (Font, f32),
    last_ime_anchor: Option<Bounds<Pixels>>,
    last_ime_overlay: Option<(Bounds<Pixels>, ShapedLine)>,
    scroll_px_accum: f32,
    startup_worker: Option<gpui::Task<HerdrStartupResult>>,
    startup_task: Option<gpui::Task<()>>,
    _output_task: Option<gpui::Task<()>>,
}

impl LiveTerminalView {
    fn new(
        config: CliConfig,
        style: RenderStyleConfig,
        metrics: CellMetrics,
        shutdown_state: ShutdownState,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let mut view = Self::new_idle(config, style, metrics, shutdown_state.clone(), window, cx);
        shutdown_state.views.borrow_mut().push(cx.weak_entity());
        view.start_session(false, cx);

        cx.observe_window_activation(window, |this, window, cx| {
            let active = window.is_window_active();
            if this.window_active != active {
                this.window_active = active;
                if active {
                    this.ime.on_window_focus();
                    this.cursor_blink_on = true;
                } else {
                    this.ime.on_window_blur();
                }
                if let Some(handle) = &this.herdr_handle
                    && let Err(error) = handle.try_send_focus(active)
                {
                    this.session_error = Some(error);
                }
                cx.notify();
            }
        })
        .detach();

        let view_weak = cx.weak_entity();
        let close_shutdowns = shutdown_state.clone();
        window.on_window_should_close(cx, move |_window, cx| {
            close_shutdowns.stop_view(cx, &view_weak);
            close_shutdowns
                .views
                .borrow_mut()
                .retain(|view| view != &view_weak);
            true
        });

        view
    }

    fn new_idle(
        config: CliConfig,
        style: RenderStyleConfig,
        metrics: CellMetrics,
        shutdown_state: ShutdownState,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let focus_handle = cx.focus_handle();
        window.focus(&focus_handle);

        let vt =
            VtTerminal::new(config.cols, config.rows, config.terminal).expect("create VtTerminal");
        let cache = RowShapeCache::new(config.render_mode);

        Self {
            shutdown_state,
            shutting_down: false,
            presented_ime_font: (style.fonts.regular.clone(), style.settings.font_size),
            config,
            focus_handle,
            style,
            vt,
            cache,
            presented_frame: None,
            ime: TerminalImeState::new(),
            herdr_guard: None,
            herdr_handle: None,
            session_closed: None,
            locale: locale::Locale::system(),
            session_error: None,
            action_error: None,
            action_error_timer: None,
            window_active: window.is_window_active(),
            cursor_blink_on: true,
            cursor_blink_armed: false,
            sync_timer_armed: false,
            pending_title: Some("uiterm".to_string()),
            last_content_bounds: None,
            last_requested_grid: None,
            mouse_presses: Vec::new(),
            last_cell_w: f32::from(metrics.cell_width),
            last_row_h: f32::from(metrics.row_height),
            last_ime_anchor: None,
            last_ime_overlay: None,
            scroll_px_accum: 0.0,
            startup_worker: None,
            startup_task: None,
            _output_task: None,
        }
    }

    fn start_session(&mut self, restarted: bool, cx: &mut Context<Self>) {
        self.mouse_presses.clear();
        self.shutdown_blocking(cx);
        self.session_closed = None;
        self.session_error = None;
        self.vt = VtTerminal::new(self.vt.cols(), self.vt.rows(), self.config.terminal)
            .expect("recreate VtTerminal");
        self.cache.clear();
        self.presented_frame = None;
        self.last_requested_grid = None;

        let argv = self
            .config
            .cmd_argv
            .clone()
            .unwrap_or_else(os::default_shell_argv);
        let shell = argv.first().map(String::as_str);
        let env = os::build_child_shell_env(shell);
        let opts = HerdrStartOptions {
            argv: Some(argv),
            cwd: self.config.cwd.clone(),
            env,
            cols: self.vt.cols(),
            rows: self.vt.rows(),
            history_lines: self.config.terminal.scrollback_lines,
            wrap_iutf8: self.config.wrap_iutf8,
        };

        let (ready_tx, ready_rx) = tokio::sync::oneshot::channel();
        let persistent = self.config.persistent.clone();
        self.startup_worker = Some(cx.background_executor().spawn(async move {
            let result = match persistent {
                Some(selection) => HerdrGuard::attach_persistent(opts, selection),
                None => HerdrGuard::start_live(opts),
            };
            let _ = ready_tx.send(());
            result
        }));
        self.startup_task = Some(cx.spawn(async move |this, cx| {
            let _ = ready_rx.await;
            let _ = this.update(cx, |view, cx| {
                view.startup_task = None;
                let Some(worker) = view.startup_worker.take() else {
                    return;
                };
                let result = cx.background_executor().block(worker);
                match result {
                    Ok((guard, handle, stream)) => {
                        view.herdr_guard = Some(guard);
                        view.start_output_pump(handle, stream, cx);
                    }
                    Err(error) => {
                        let mut message = error.to_string();
                        if error.code == "herdr_core_not_found" || error.code == "invalid_core_path" {
                            message.push(' ');
                            message.push_str(view.locale.label(
                                "Run inside nix develop or set HERDR_CORE_BIN to an absolute path.",
                                "nix develop で起動するか、HERDR_CORE_BIN に絶対パスを指定してください。",
                            ));
                        }
                        view.session_error = Some(message);
                        if restarted {
                            view.show_action_error(
                                TerminalAction::Restart,
                                ActionMessage::RestartFailed,
                                None,
                                cx,
                            );
                        }
                    }
                }
                cx.notify();
            });
        }));
    }

    fn start_output_pump(
        &mut self,
        handle: HerdrHandle,
        mut stream: HerdrOutputStream,
        cx: &mut Context<Self>,
    ) {
        let geometry_error = if self.vt.cell_pixel_size().is_none() {
            self.vt
                .initialize_cell_size(self.last_cell_w, self.last_row_h)
                .err()
        } else {
            None
        };
        let focus_error = handle.try_send_focus(self.window_active).err();
        self.session_error = geometry_error.or(focus_error);
        self.herdr_handle = Some(handle);
        self._output_task = Some(cx.spawn(async move |this, cx| {
            Self::pump_pty_output(this, &mut stream, cx).await;
        }));
    }

    fn reattach(&mut self, window: &Window, cx: &mut Context<Self>) -> Result<(), String> {
        let metrics = measure_cell_metrics(window.text_system(), &self.style);
        let cell_w = f32::from(metrics.cell_width);
        let row_h = f32::from(metrics.row_height);
        let (cols, rows) = self
            .last_content_bounds
            .map_or((self.vt.cols(), self.vt.rows()), |bounds| {
                terminal_grid(bounds, cell_w, row_h)
            });
        let mut vt = VtTerminal::new(cols, rows, self.config.terminal)?;
        vt.initialize_cell_size(cell_w, row_h)?;

        let guard = self
            .herdr_guard
            .as_mut()
            .expect("checked reconnect availability");
        self._output_task = None;
        self.herdr_handle = None;
        let opts = HerdrStartOptions {
            cols,
            rows,
            history_lines: self.config.terminal.scrollback_lines,
            ..HerdrStartOptions::default()
        };
        let (handle, stream) = guard.reattach(opts)?;

        self.mouse_presses.clear();
        self.vt = vt;
        self.last_cell_w = cell_w;
        self.last_row_h = row_h;
        self.cache.clear();
        self.presented_frame = None;
        self.presented_ime_font = (
            self.style.fonts.regular.clone(),
            self.style.settings.font_size,
        );
        self.last_ime_anchor = None;
        self.last_ime_overlay = None;
        self.last_requested_grid = None;
        self.start_output_pump(handle, stream, cx);
        self.session_closed = None;
        Ok(())
    }

    async fn pump_pty_output(
        this: gpui::WeakEntity<Self>,
        stream: &mut HerdrOutputStream,
        cx: &mut gpui::AsyncApp,
    ) {
        const MAX_BATCH_BYTES: usize = 256 * 1024;
        let mut pending = None;
        loop {
            let first = match pending.take() {
                Some(event) => event,
                None => match stream.recv_uncredited().await {
                    Some(event) => event,
                    None => break,
                },
            };

            let mut data_buf = Vec::new();
            let mut resize = None;
            let mut closed = None;
            match first {
                SessionOutput::Data(bytes) => {
                    data_buf = bytes;
                    while data_buf.len() < MAX_BATCH_BYTES {
                        match stream.try_recv_uncredited() {
                            Some(SessionOutput::Data(bytes)) => data_buf.extend_from_slice(&bytes),
                            event => {
                                pending = event;
                                break;
                            }
                        }
                    }
                }
                SessionOutput::Resize { cols, rows } => resize = Some((cols, rows)),
                SessionOutput::Closed(info) => closed = Some(info),
            }

            let Ok(replies) = this.update(cx, |view, cx| {
                let mut replies = Vec::new();
                if !data_buf.is_empty() {
                    let events = view.vt.feed(&data_buf);
                    replies = events.pty_writes;
                    if let Some(title) = events.title_changed
                        && !title.is_empty()
                    {
                        view.pending_title = Some(title);
                    }
                    if view.vt.is_sync_held() {
                        view.arm_sync_hold_timer(cx);
                    } else {
                        cx.notify();
                    }
                }
                if let Some((cols, rows)) = resize
                    && (cols, rows) != (view.vt.cols(), view.vt.rows())
                {
                    let cell_w = (view.last_cell_w.round() as u32).max(1);
                    let row_h = (view.last_row_h.round() as u32).max(1);
                    match view.vt.resize(cols, rows, cell_w, row_h) {
                        Ok(reports) => {
                            replies = reports;
                            view.cache.clear();
                        }
                        Err(error) => view.session_error = Some(error),
                    }
                    cx.notify();
                }
                if let Some(info) = closed {
                    view.herdr_handle = None;
                    view.session_error = None;
                    view.session_closed = Some(info);
                    cx.notify();
                }
                replies
            }) else {
                break;
            };
            if (!data_buf.is_empty() || !replies.is_empty())
                && let Err(error) = stream.acknowledge(data_buf.len() as u32, replies).await
            {
                let _ = this.update(cx, |view, cx| {
                    view.session_error = Some(error);
                    cx.notify();
                });
            }
            if stream_closed(&this, cx) {
                break;
            }
        }
    }

    fn arm_sync_hold_timer(&mut self, cx: &mut Context<Self>) {
        if self.sync_timer_armed {
            return;
        }
        let Some(remaining) = self.vt.sync_hold_remaining(SYNC_HOLD_TIMEOUT) else {
            return;
        };
        self.sync_timer_armed = true;
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(remaining).await;
            let _ = this.update(cx, |view, cx| {
                view.sync_timer_armed = false;
                if view.vt.release_expired_sync_hold(SYNC_HOLD_TIMEOUT) {
                    cx.notify();
                } else {
                    view.arm_sync_hold_timer(cx);
                }
            });
        })
        .detach();
    }

    fn maybe_arm_cursor_blink(&mut self, should_blink: bool, cx: &mut Context<Self>) {
        if !should_blink || !self.window_active || self.session_closed.is_some() {
            return;
        }
        if self.cursor_blink_armed {
            return;
        }
        self.cursor_blink_armed = true;
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(CURSOR_BLINK_INTERVAL).await;
            let _ = this.update(cx, |view, cx| {
                view.cursor_blink_armed = false;
                if view.window_active && view.session_closed.is_none() {
                    view.cursor_blink_on = !view.cursor_blink_on;
                    cx.notify();
                }
            });
        })
        .detach();
    }

    fn shutdown_blocking(&mut self, cx: &App) {
        let executor = cx.background_executor();
        executor.block(executor.spawn(self.stop_session()));
    }

    fn stop_session(&mut self) -> impl Future<Output = ()> + use<> {
        self.startup_task = None;
        self._output_task = None;
        self.herdr_handle = None;

        let startup = self.startup_worker.take();
        let guard = self.herdr_guard.take();
        async move {
            if let Some(startup) = startup
                && let Ok((mut guard, _, _)) = startup.await
            {
                guard.stop_blocking();
            }
            if let Some(mut guard) = guard {
                guard.stop_blocking();
            }
        }
    }

    fn start_shutdown(
        &mut self,
        executor: &gpui::BackgroundExecutor,
    ) -> Option<tokio::sync::watch::Receiver<()>> {
        if self.shutting_down {
            return None;
        }
        self.shutting_down = true;

        let stop = self.stop_session();
        let (done, completion) = tokio::sync::watch::channel(());
        executor
            .spawn(async move {
                stop.await;
                drop(done);
            })
            .detach();
        Some(completion)
    }

    fn send_user_bytes(&mut self, bytes: Vec<u8>) {
        if let Some(result) = self.try_send_user_bytes(bytes) {
            self.session_error = result.err();
        }
    }

    fn try_send_user_bytes(&mut self, bytes: Vec<u8>) -> Option<Result<(), String>> {
        if bytes.is_empty() {
            return None;
        }
        self.cursor_blink_on = true;
        self.herdr_handle
            .as_ref()
            .map(|handle| handle.try_send_user(bytes))
    }

    fn update_font(&mut self, update: impl FnOnce(&mut RenderStyleConfig)) {
        update(&mut self.style);
        self.cache.clear();
        self.last_ime_overlay = None;
    }

    fn action_state(&self, window: &Window) -> ActionState {
        ActionState {
            focused: self.focus_handle.is_focused(window) && window.is_window_active(),
            composing: self.ime.is_composing(),
            starting: self.startup_task.is_some()
                || self.shutting_down
                || self.shutdown_state.quitting.get(),
            has_selection: self.vt.has_selection(),
            connected: self.herdr_handle.is_some(),
            reconnectable: self.herdr_guard.is_some()
                && self
                    .session_closed
                    .as_ref()
                    .is_some_and(|info| info.reason == "disconnected"),
        }
    }

    fn apply_action(
        &mut self,
        action: TerminalAction,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Result<(), (ActionMessage, Option<String>)> {
        use TerminalAction::*;

        match action {
            Restart if self.config.persistent.is_some() => {
                return Err((ActionMessage::CannotRestartPersistentSession, None));
            }
            Restart => self.start_session(true, cx),
            Reconnect => self
                .reattach(window, cx)
                .map_err(|error| (ActionMessage::ReconnectFailed, Some(error)))?,
            Copy => {
                let text = self
                    .vt
                    .selected_text()
                    .ok_or((ActionMessage::NoSelection, None))?;
                cx.write_to_clipboard(ClipboardItem::new_string(text));
            }
            Paste => {
                let text = cx
                    .read_from_clipboard()
                    .and_then(|item| item.text())
                    .filter(|text| !text.is_empty())
                    .ok_or((ActionMessage::EmptyClipboard, None))?;
                let bytes = self.vt.encode_paste(&text);
                if bytes.is_empty() {
                    return Err((ActionMessage::EmptyClipboard, None));
                }
                self.try_send_user_bytes(bytes)
                    .ok_or((ActionMessage::NoConnection, None))?
                    .map_err(|error| (ActionMessage::PasteFailed, Some(error)))?;
                self.session_error = None;
                self.vt.clear_selection();
            }
            SelectAll => self.vt.select_all(),
            ClearSelection => self.vt.clear_selection(),
            ZoomIn => self.update_font(|style| {
                style.settings.font_size = clamp_font_size(style.settings.font_size + 1.0);
            }),
            ZoomOut => self.update_font(|style| {
                style.settings.font_size = clamp_font_size(style.settings.font_size - 1.0);
            }),
            ZoomReset => {
                let size = self.config.font.font_size;
                self.update_font(|style| style.settings.font_size = size);
            }
            CycleFont => self.update_font(|style| style.set_preset(style.settings.preset.next())),
            SetFontPreset(preset) => self.update_font(|style| style.set_preset(preset)),
            ToggleNerdFallback => self.update_font(RenderStyleConfig::toggle_nerd_fallback),
            SetCursor { style, blink } => {
                self.config.terminal.cursor_style = style;
                self.config.terminal.cursor_blink = blink;
                self.vt.set_cursor_preferences(self.config.terminal);
                self.cursor_blink_on = true;
            }
            SetLocale(locale) => self.locale = locale,
            #[cfg(target_os = "macos")]
            ToggleRenderCache => {
                self.cache.mode = match self.cache.mode {
                    RenderCacheMode::DirtyRowCache => RenderCacheMode::Uncached,
                    RenderCacheMode::Uncached => RenderCacheMode::DirtyRowCache,
                };
                self.cache.clear();
            }
            #[cfg(target_os = "macos")]
            Quit => self.shutdown_state.request_quit(cx),
        }
        window.focus(&self.focus_handle);
        Ok(())
    }

    fn invoke_action(
        &mut self,
        action: TerminalAction,
        shortcut: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let result = match self.action_state(window).check(action, shortcut) {
            Ok(()) => self.apply_action(action, window, cx),
            // GPUI stops a matched Action by default. A stale frame's binding
            // must let the original keystroke reach the IME/PTY fallback.
            Err(_) if shortcut => {
                cx.propagate();
                return;
            }
            Err(reason) => Err((reason, None)),
        };
        if let Err((reason, detail)) = result {
            self.show_action_error(action, reason, detail, cx);
        } else {
            self.clear_action_error();
        }
        cx.notify();
    }

    fn show_action_error(
        &mut self,
        action: TerminalAction,
        reason: ActionMessage,
        detail: Option<String>,
        cx: &mut Context<Self>,
    ) {
        self.action_error = Some((action, reason, detail));
        self.action_error_timer = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(Duration::from_secs(4)).await;
            let _ = this.update(cx, |view, cx| {
                view.action_error = None;
                cx.notify();
            });
        }));
    }

    fn clear_action_error(&mut self) {
        self.action_error = None;
        self.action_error_timer = None;
    }

    fn action_button(
        &self,
        id: impl Into<ElementId>,
        label: Option<&'static str>,
        action: TerminalAction,
        color: u32,
        window: &Window,
        cx: &Context<Self>,
    ) -> gpui::Stateful<gpui::Div> {
        let label = label.unwrap_or_else(|| action.title(self.locale));
        div()
            .id(id)
            .debug_selector(|| label.to_owned())
            .flex_none()
            .px_2()
            .py_0p5()
            .rounded_sm()
            .cursor_pointer()
            .bg(rgb(color))
            .when(
                self.action_state(window).check(action, false).is_err(),
                |button| button.opacity(0.55),
            )
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |this, _, window, cx| {
                    this.invoke_action(action, false, window, cx);
                    cx.stop_propagation();
                }),
            )
            .child(label)
    }

    fn on_key_down(&mut self, event: &KeyDownEvent, _window: &mut Window, cx: &mut Context<Self>) {
        if self.action_error.is_some() {
            self.clear_action_error();
            cx.notify();
        }
        if self.startup_task.is_some() {
            cx.stop_propagation();
            return;
        }
        let is_composing = self.ime.is_composing();
        let has_selection = self.vt.has_selection();
        match classify_keydown(&event.keystroke, is_composing, self.vt.mac_option_as_meta()) {
            KeyDispatchDecision::PassToIme => {
                // Propagate to NSTextInputContext -> EntityInputHandler
            }
            KeyDispatchDecision::ConsumeNoPty => {
                cx.stop_propagation();
            }
            KeyDispatchDecision::SendToTerminal {
                key,
                mods,
                utf8,
                unshifted_codepoint,
            } => {
                if has_selection {
                    self.vt.clear_selection();
                }
                let seq = self
                    .vt
                    .encode_key(key, mods, utf8.as_deref(), unshifted_codepoint);
                self.send_user_bytes(seq);
                cx.stop_propagation();
                cx.notify();
            }
        }
    }

    fn pointer_to_grid(&self, pos: Point<Pixels>) -> (u16, u16, f64, f64) {
        let origin = self
            .last_content_bounds
            .map(|b| b.origin)
            .unwrap_or_else(|| point(px(0.0), px(0.0)));
        let local_x = (f32::from(pos.x - origin.x)).max(0.0);
        let local_y = (f32::from(pos.y - origin.y)).max(0.0);
        let cw = self.last_cell_w.max(1.0);
        let rh = self.last_row_h.max(1.0);
        let (cols, rows) = self.presented_grid();
        let col = ((local_x / cw).floor() as u16).min(cols.saturating_sub(1));
        let row = ((local_y / rh).floor() as u16).min(rows.saturating_sub(1));
        (col, row, local_x as f64, local_y as f64)
    }

    fn presented_grid(&self) -> (u16, u16) {
        self.presented_frame
            .as_ref()
            .map_or((self.vt.cols(), self.vt.rows()), |frame| {
                (frame.meta.cols, frame.meta.rows)
            })
    }

    fn mouse_encoder_position(&self, x: f64, y: f64) -> (f32, f32) {
        self.vt.mouse_encoder_position(
            x as f32,
            y as f32,
            self.last_cell_w,
            self.last_row_h,
            self.mouse_encoder_size(),
        )
    }

    fn mouse_encoder_size(&self) -> VtMouseSize {
        let (w, h) = self
            .last_content_bounds
            .map(|b| {
                (
                    f32::from(b.size.width).round() as u32,
                    f32::from(b.size.height).round() as u32,
                )
            })
            .unwrap_or((800, 500));
        let cell_width = (self.last_cell_w.round() as u32).max(1);
        let cell_height = (self.last_row_h.round() as u32).max(1);
        let (screen_width, screen_height) = if self.vt.uses_pixel_mouse_coordinates() {
            (w.max(1), h.max(1))
        } else {
            let (cols, rows) = self.presented_grid();
            (u32::from(cols) * cell_width, u32::from(rows) * cell_height)
        };
        VtMouseSize {
            screen_width,
            screen_height,
            cell_width,
            cell_height,
            padding_top: 0,
            padding_bottom: 0,
            padding_right: 0,
            padding_left: 0,
        }
    }

    fn on_mouse_down(
        &mut self,
        event: &MouseDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        window.focus(&self.focus_handle);
        let (col, row, lx, ly) = self.pointer_to_grid(event.position);

        let to_pty = self.vt.is_mouse_tracking() && !event.modifiers.shift;
        self.mouse_presses
            .retain(|(button, _)| *button != event.button);
        if to_pty {
            let (x, y) = self.mouse_encoder_position(lx, ly);
            if let Some(btn) = gpui_button_to_vt(event.button) {
                let bytes = self.vt.encode_mouse(
                    VtMouseAction::Press,
                    Some(btn),
                    input::gpui_mods_to_ghostty(&event.modifiers),
                    x,
                    y,
                    true,
                    self.mouse_encoder_size(),
                );
                if !bytes.is_empty() && self.herdr_handle.is_some() {
                    self.send_user_bytes(bytes);
                    if self.session_error.is_none() {
                        self.mouse_presses.push((event.button, true));
                    }
                }
            }
            return;
        }

        if event.button == MouseButton::Left && !self.vt.is_sync_held() {
            self.mouse_presses.push((event.button, false));
            self.vt.selection_press(col, row, lx, ly, self.last_cell_w);
            cx.notify();
        }
    }

    fn on_mouse_move(
        &mut self,
        event: &MouseMoveEvent,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let (col, row, lx, ly) = self.pointer_to_grid(event.position);
        let to_pty = should_route_mouse_move_to_pty(
            event.pressed_button,
            &self.mouse_presses,
            self.vt.is_mouse_tracking(),
            event.modifiers.shift,
            self.last_content_bounds,
            event.position,
        );
        if to_pty {
            let (x, y) = self.mouse_encoder_position(lx, ly);
            let btn = event.pressed_button.and_then(gpui_button_to_vt);
            let bytes = self.vt.encode_mouse(
                VtMouseAction::Motion,
                btn,
                input::gpui_mods_to_ghostty(&event.modifiers),
                x,
                y,
                btn.is_some(),
                self.mouse_encoder_size(),
            );
            self.send_user_bytes(bytes);
            return;
        }

        if event.pressed_button == Some(MouseButton::Left)
            && self.mouse_presses.contains(&(MouseButton::Left, false))
            && !self.vt.is_sync_held()
        {
            let bounds = self.last_content_bounds.unwrap_or_default();
            self.vt.selection_drag(
                col,
                row,
                (lx, ly),
                event.modifiers.alt,
                self.last_cell_w,
                (f32::from(bounds.size.height).round() as u32).max(1),
            );
            cx.notify();
        }
    }

    fn on_mouse_up(&mut self, event: &MouseUpEvent, _window: &mut Window, cx: &mut Context<Self>) {
        let (col, row, lx, ly) = self.pointer_to_grid(event.position);
        let Some(index) = self
            .mouse_presses
            .iter()
            .position(|(button, _)| *button == event.button)
        else {
            return;
        };
        let (_, to_pty) = self.mouse_presses.swap_remove(index);
        if to_pty {
            let (x, y) = self.mouse_encoder_position(lx, ly);
            if let Some(btn) = gpui_button_to_vt(event.button) {
                let bytes = self.vt.encode_mouse(
                    VtMouseAction::Release,
                    Some(btn),
                    input::gpui_mods_to_ghostty(&event.modifiers),
                    x,
                    y,
                    false,
                    self.mouse_encoder_size(),
                );
                self.send_user_bytes(bytes);
            }
            return;
        }

        if event.button == MouseButton::Left {
            let cell = (!self.vt.is_sync_held()).then_some((col, row));
            self.vt.selection_release(cell);
            cx.notify();
        }
    }

    fn on_scroll_wheel(
        &mut self,
        event: &ScrollWheelEvent,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let (_, _, lx, ly) = self.pointer_to_grid(event.position);
        let delta_px = f32::from(event.delta.pixel_delta(px(self.last_row_h)).y);
        self.scroll_px_accum += delta_px;
        let step_px = self.last_row_h.max(1.0);
        let lines = (self.scroll_px_accum / step_px).trunc() as isize;
        if lines == 0 {
            return;
        }
        self.scroll_px_accum -= lines as f32 * step_px;

        if self.vt.is_mouse_tracking() && !event.modifiers.shift {
            let (x, y) = self.mouse_encoder_position(lx, ly);
            let btn = if lines > 0 {
                VtMouseButton::Four
            } else {
                VtMouseButton::Five
            };
            let count = lines.unsigned_abs().min(10);
            let mods = input::gpui_mods_to_ghostty(&event.modifiers);
            let sz = self.mouse_encoder_size();
            for _ in 0..count {
                let bytes =
                    self.vt
                        .encode_mouse(VtMouseAction::Press, Some(btn), mods, x, y, false, sz);
                self.send_user_bytes(bytes);
            }
            return;
        }

        if self.vt.active_screen() == Screen::Alternate && self.vt.is_alternate_scroll_enabled() {
            let key = if lines > 0 {
                VtKey::ArrowUp
            } else {
                VtKey::ArrowDown
            };
            let count = lines.unsigned_abs().min(10);
            for _ in 0..count {
                let seq = self.vt.encode_key(key, VtMods::empty(), None, None);
                self.send_user_bytes(seq);
            }
            return;
        }

        // Positive pixel delta (scroll up on macOS) -> negative Ghostty ScrollViewport::Delta
        self.vt.scroll_viewport(ScrollViewport::Delta(-lines));
        cx.notify();
    }

    fn sync_resize_if_needed(
        &mut self,
        content_bounds: Bounds<Pixels>,
        cell_w: f32,
        row_h: f32,
    ) -> Result<bool, String> {
        if self.startup_task.is_some() {
            return Ok(true);
        }
        let cell_w_u32 = (cell_w.round() as u32).max(1);
        let cell_h_u32 = (row_h.round() as u32).max(1);

        let grid = terminal_grid(content_bounds, cell_w, row_h);
        let current = (self.vt.cols(), self.vt.rows());
        // Only a new local layout request may override the core's grid. Pixel
        // metrics still need to reach VT even if the core's grid stays unchanged.
        let pty_grid = (self.last_requested_grid != Some(grid) && grid != current).then_some(grid);
        if pty_grid.is_none() && self.vt.cell_pixel_size() == Some((cell_w_u32, cell_h_u32)) {
            self.last_requested_grid = Some(grid);
            return Ok(true);
        }

        let (cols, rows) = pty_grid.unwrap_or(current);
        let mut resize = || self.vt.resize(cols, rows, cell_w_u32, cell_h_u32);
        let result = match &self.herdr_handle {
            Some(handle) => handle.try_update_size_with_reports(pty_grid, resize),
            None => resize().map(|_| true),
        };
        if result? {
            self.last_requested_grid = Some(grid);
            if pty_grid.is_some() {
                self.cache.clear();
            }
            return Ok(true);
        }
        Ok(false)
    }
}

fn stream_closed(this: &gpui::WeakEntity<LiveTerminalView>, cx: &mut gpui::AsyncApp) -> bool {
    this.read_with(cx, |view, _| view.session_closed.is_some())
        .unwrap_or(true)
}

fn should_route_mouse_move_to_pty(
    pressed_button: Option<MouseButton>,
    mouse_presses: &[(MouseButton, bool)],
    mouse_tracking: bool,
    shift: bool,
    content_bounds: Option<Bounds<Pixels>>,
    position: Point<Pixels>,
) -> bool {
    match pressed_button {
        Some(button) => mouse_presses.contains(&(button, true)),
        None => {
            mouse_tracking
                && !shift
                && content_bounds.is_some_and(|bounds| bounds.contains(&position))
        }
    }
}

fn gpui_button_to_vt(btn: MouseButton) -> Option<VtMouseButton> {
    match btn {
        MouseButton::Left => Some(VtMouseButton::Left),
        MouseButton::Right => Some(VtMouseButton::Right),
        MouseButton::Middle => Some(VtMouseButton::Middle),
        _ => None,
    }
}

impl Focusable for LiveTerminalView {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl EntityInputHandler for LiveTerminalView {
    fn text_for_range(
        &mut self,
        range_utf16: Range<usize>,
        actual_range: &mut Option<Range<usize>>,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<String> {
        let (text, adjusted) = self.ime.text_for_range_utf16(range_utf16);
        *actual_range = Some(adjusted);
        text
    }

    fn selected_text_range(
        &mut self,
        _ignore_disabled_input: bool,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<UTF16Selection> {
        Some(UTF16Selection {
            range: self.ime.selected_range_utf16(),
            reversed: false,
        })
    }

    fn marked_text_range(
        &self,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<Range<usize>> {
        self.ime.marked_range_utf16()
    }

    fn unmark_text(&mut self, _window: &mut Window, cx: &mut Context<Self>) {
        self.ime.unmark_text();
        cx.notify();
    }

    fn replace_text_in_range(
        &mut self,
        range_utf16: Option<Range<usize>>,
        text: &str,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(committed) = self.ime.replace_text_in_range(range_utf16, text) {
            if self.vt.has_selection() {
                self.vt.clear_selection();
            }
            self.send_user_bytes(committed.into_bytes());
        }
        cx.notify();
    }

    fn replace_and_mark_text_in_range(
        &mut self,
        range_utf16: Option<Range<usize>>,
        new_text: &str,
        new_selected_range_utf16: Option<Range<usize>>,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.ime
            .replace_and_mark_text_in_range(range_utf16, new_text, new_selected_range_utf16);
        cx.notify();
    }

    fn bounds_for_range(
        &mut self,
        range_utf16: Range<usize>,
        element_bounds: Bounds<Pixels>,
        window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<Bounds<Pixels>> {
        let anchor = self.last_ime_anchor.unwrap_or(element_bounds);
        let row_h = px(self.last_row_h.max(1.0));
        let preedit = self.ime.preedit_text();
        if !preedit.is_empty() {
            let fresh_line;
            let (line, left) = if let Some((overlay, line)) = self.last_ime_overlay.as_ref()
                && line.text.as_ref() == preedit
            {
                (line, overlay.left())
            } else {
                fresh_line = window.text_system().shape_line(
                    SharedString::from(preedit.to_owned()),
                    px(self.presented_ime_font.1),
                    &[TextRun {
                        len: preedit.len(),
                        font: self.presented_ime_font.0.clone(),
                        color: rgb(FG_PRIMARY).into(),
                        background_color: None,
                        underline: None,
                        strikethrough: None,
                    }],
                    None,
                );
                let left = self.last_content_bounds.map_or(anchor.left(), |bounds| {
                    anchor
                        .left()
                        .min((bounds.right() - fresh_line.width - px(4.0)).max(bounds.left()))
                });
                (&fresh_line, left)
            };
            let range = self.ime.range_from_utf16(&range_utf16);
            let start_x = line.x_for_index(range.start);
            let end_x = line.x_for_index(range.end);
            return Some(Bounds::from_corners(
                point(left + start_x, anchor.top()),
                point(left + end_x.max(start_x + px(2.0)), anchor.top() + row_h),
            ));
        }
        Some(Bounds::new(
            anchor.origin,
            size(anchor.size.width.max(px(2.0)), row_h),
        ))
    }

    fn character_index_for_point(
        &mut self,
        point: Point<Pixels>,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<usize> {
        let (anchor, line) = self
            .last_ime_overlay
            .as_ref()
            .filter(|(_, line)| line.text.as_ref() == self.ime.preedit_text())?;
        let local_x = (point.x - anchor.left()).max(px(0.0));
        let utf8_idx = line.closest_index_for_x(local_x);
        Some(self.ime.offset_to_utf16(utf8_idx))
    }
}

/// Custom GPUI `InputHandler` wrapper opting out of macOS press-and-hold accent picker
/// so key repeats (e.g. `j`/`k` in Neovim) work natively like Ghostty/iTerm2.
struct TerminalInputHandler {
    inner: ElementInputHandler<LiveTerminalView>,
}

impl InputHandler for TerminalInputHandler {
    fn selected_text_range(
        &mut self,
        ignore_disabled_input: bool,
        window: &mut Window,
        cx: &mut App,
    ) -> Option<UTF16Selection> {
        self.inner
            .selected_text_range(ignore_disabled_input, window, cx)
    }

    fn marked_text_range(&mut self, window: &mut Window, cx: &mut App) -> Option<Range<usize>> {
        self.inner.marked_text_range(window, cx)
    }

    fn text_for_range(
        &mut self,
        range_utf16: Range<usize>,
        adjusted_range: &mut Option<Range<usize>>,
        window: &mut Window,
        cx: &mut App,
    ) -> Option<String> {
        self.inner
            .text_for_range(range_utf16, adjusted_range, window, cx)
    }

    fn replace_text_in_range(
        &mut self,
        replacement_range: Option<Range<usize>>,
        text: &str,
        window: &mut Window,
        cx: &mut App,
    ) {
        self.inner
            .replace_text_in_range(replacement_range, text, window, cx);
    }

    fn replace_and_mark_text_in_range(
        &mut self,
        range_utf16: Option<Range<usize>>,
        new_text: &str,
        new_selected_range: Option<Range<usize>>,
        window: &mut Window,
        cx: &mut App,
    ) {
        self.inner.replace_and_mark_text_in_range(
            range_utf16,
            new_text,
            new_selected_range,
            window,
            cx,
        );
    }

    fn unmark_text(&mut self, window: &mut Window, cx: &mut App) {
        self.inner.unmark_text(window, cx);
    }

    fn bounds_for_range(
        &mut self,
        range_utf16: Range<usize>,
        window: &mut Window,
        cx: &mut App,
    ) -> Option<Bounds<Pixels>> {
        self.inner.bounds_for_range(range_utf16, window, cx)
    }

    fn character_index_for_point(
        &mut self,
        point: Point<Pixels>,
        window: &mut Window,
        cx: &mut App,
    ) -> Option<usize> {
        self.inner.character_index_for_point(point, window, cx)
    }

    fn apple_press_and_hold_enabled(&mut self) -> bool {
        false
    }
}

struct LiveTerminalElement {
    view: Entity<LiveTerminalView>,
}

struct LiveTerminalPrepaint {
    prepared: Option<std::rc::Rc<PreparedTerminalFrame>>,
    content_bounds: Bounds<Pixels>,
    hitbox: gpui::Hitbox,
}

impl IntoElement for LiveTerminalElement {
    type Element = Self;
    fn into_element(self) -> Self::Element {
        self
    }
}

impl Element for LiveTerminalElement {
    type RequestLayoutState = ();
    type PrepaintState = LiveTerminalPrepaint;

    fn id(&self) -> Option<ElementId> {
        Some(ElementId::Name("live-terminal-element".into()))
    }

    fn source_location(&self) -> Option<&'static core::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, Self::RequestLayoutState) {
        let mut style = Style::default();
        style.size.width = gpui::relative(1.0).into();
        style.size.height = gpui::relative(1.0).into();
        (window.request_layout(style, [], cx), ())
    }

    fn prepaint(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        _request_layout: &mut Self::RequestLayoutState,
        window: &mut Window,
        cx: &mut App,
    ) -> Self::PrepaintState {
        let hitbox = window.insert_hitbox(bounds, HitboxBehavior::Normal);
        let content_bounds = Bounds::new(
            point(
                bounds.left() + px(TERM_PAD_X),
                bounds.top() + px(TERM_PAD_Y),
            ),
            size(
                (bounds.size.width - px(TERM_PAD_X * 2.0)).max(px(16.0)),
                (bounds.size.height - px(TERM_PAD_Y * 2.0)).max(px(18.0)),
            ),
        );

        let scale_factor = window.scale_factor();
        let metrics = measure_cell_metrics(window.text_system(), &self.view.read(cx).style);
        let cell_w = f32::from(metrics.cell_width);
        let row_h = f32::from(metrics.row_height);

        let prepared = self.view.update(cx, |view, cx| {
            view.last_content_bounds = Some(content_bounds);
            // Keep the previous frame and IME metrics while a synchronized update
            // is held or until the resize can be queued with its automatic replies.
            let geometry_ready = if view.vt.is_sync_held() {
                false
            } else {
                match view.sync_resize_if_needed(content_bounds, cell_w, row_h) {
                    Ok(true) => true,
                    Ok(false) => {
                        let view = self.view.downgrade();
                        window.on_next_frame(move |_, cx| {
                            let _ = view.update(cx, |_, cx| cx.notify());
                        });
                        false
                    }
                    Err(error) => {
                        // Show a new resize error without retrying a closed writer every frame.
                        if view.session_error.as_ref() != Some(&error) {
                            view.session_error = Some(error);
                            cx.defer_in(window, |_, _, cx| cx.notify());
                        }
                        false
                    }
                }
            };
            if geometry_ready
                && let Ok(frame) = view.cache.prepare_frame(
                    &mut view.vt,
                    &view.style,
                    scale_factor,
                    window.text_system(),
                )
            {
                view.last_cell_w = f32::from(frame.metrics.cell_width);
                view.last_row_h = f32::from(frame.metrics.row_height);
                view.presented_ime_font = (
                    view.style.fonts.regular.clone(),
                    view.style.settings.font_size,
                );
                view.presented_frame = Some(std::rc::Rc::new(frame));
            }
            view.presented_frame.clone()
        });

        LiveTerminalPrepaint {
            prepared,
            content_bounds,
            hitbox,
        }
    }

    fn paint(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        _bounds: Bounds<Pixels>,
        _request_layout: &mut Self::RequestLayoutState,
        prepaint: &mut Self::PrepaintState,
        window: &mut Window,
        cx: &mut App,
    ) {
        let (
            focus_handle,
            window_active,
            cursor_blink_on,
            is_mouse_tracking,
            ime_preedit,
            ime_marked,
            ime_selected,
            ime_font,
            ime_font_size,
        ) = {
            let v = self.view.read(cx);
            (
                v.focus_handle.clone(),
                v.window_active,
                v.cursor_blink_on,
                v.vt.is_mouse_tracking(),
                v.ime.preedit_text().to_string(),
                v.ime.marked_range.clone(),
                v.ime.selected_range.clone(),
                v.presented_ime_font.0.clone(),
                v.presented_ime_font.1,
            )
        };

        window.set_cursor_style(
            if is_mouse_tracking {
                gpui::CursorStyle::Arrow
            } else {
                gpui::CursorStyle::IBeam
            },
            &prepaint.hitbox,
        );

        let inner_handler = ElementInputHandler::new(prepaint.content_bounds, self.view.clone());
        window.handle_input(
            &focus_handle,
            TerminalInputHandler {
                inner: inner_handler,
            },
            cx,
        );

        let Some(frame) = prepaint.prepared.as_ref() else {
            return;
        };
        let ime_overlay = if ime_preedit.is_empty() {
            None
        } else {
            Some(ImeOverlayState {
                preedit: &ime_preedit,
                marked_range: ime_marked,
                selected_range: ime_selected,
                font: ime_font,
                font_size: ime_font_size,
            })
        };

        let (cursor_anchor, ime_overlay) = paint_terminal_frame(
            frame,
            prepaint.content_bounds,
            window_active,
            cursor_blink_on,
            ime_overlay,
            window,
            cx,
        );

        let cursor_blinking = frame.meta.cursor.visible && frame.meta.cursor.blinking;
        self.view.update(cx, |view, cx| {
            view.last_ime_anchor = Some(cursor_anchor);
            view.last_ime_overlay = ime_overlay;
            view.maybe_arm_cursor_blink(cursor_blinking, cx);
        });
    }
}

impl Render for LiveTerminalView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if let Some(title) = self.pending_title.take() {
            window.set_window_title(&title);
        }

        let mut root = div()
            .id("live-terminal-root")
            .track_focus(&self.focus_handle)
            .key_context(self.action_state(window).key_context())
            .on_action(cx.listener(|this, action: &TerminalAction, window, cx| {
                this.invoke_action(*action, true, window, cx);
            }))
            .on_key_down(cx.listener(Self::on_key_down))
            .on_mouse_move(cx.listener(Self::on_mouse_move))
            .capture_any_mouse_up(cx.listener(Self::on_mouse_up))
            .flex()
            .flex_col()
            .size_full()
            .bg(rgb(BG_PRIMARY))
            .text_color(rgb(FG_PRIMARY));

        if !self.config.minimal {
            root = root.child(
                div()
                    .id("live-terminal-toolbar")
                    .flex()
                    .flex_none()
                    .h(px(LIVE_TOOLBAR_HEIGHT))
                    .overflow_x_scroll()
                    .items_center()
                    .gap_2()
                    .px_3()
                    .py_1()
                    .bg(rgb(BG_SURFACE))
                    .border_b_1()
                    .border_color(rgb(BORDER_SUBTLE))
                    .text_size(px(11.5))
                    .children(FontPreset::ALL.into_iter().map(|preset| {
                        let selected = self.style.settings.family.is_none()
                            && self.style.settings.preset == preset;
                        self.action_button(
                            SharedString::from(format!("live-preset-{}", preset.label())),
                            Some(preset.label()),
                            TerminalAction::SetFontPreset(preset),
                            if selected { ACCENT_BLUE } else { BORDER_SUBTLE },
                            window,
                            cx,
                        )
                    }))
                    .children(
                        [
                            ("zoom-out", TerminalAction::ZoomOut),
                            ("zoom-reset", TerminalAction::ZoomReset),
                            ("zoom-in", TerminalAction::ZoomIn),
                            ("copy", TerminalAction::Copy),
                            ("paste", TerminalAction::Paste),
                            ("select-all", TerminalAction::SelectAll),
                            ("clear-selection", TerminalAction::ClearSelection),
                            ("restart", TerminalAction::Restart),
                            (
                                "cursor",
                                TerminalAction::SetCursor {
                                    style: self.config.terminal.cursor_style,
                                    blink: match self.config.terminal.cursor_blink {
                                        None => Some(true),
                                        Some(true) => Some(false),
                                        Some(false) => None,
                                    },
                                },
                            ),
                            (
                                "locale",
                                TerminalAction::SetLocale(match self.locale {
                                    locale::Locale::English => locale::Locale::Japanese,
                                    locale::Locale::Japanese => locale::Locale::English,
                                }),
                            ),
                        ]
                        .map(|(id, action)| {
                            self.action_button(id, None, action, BORDER_SUBTLE, window, cx)
                        }),
                    )
                    .child(self.action_button(
                        "live-toggle-nf",
                        Some(if self.style.settings.nerd_font_fallback {
                            ActionMessage::NerdFontOn.text(self.locale)
                        } else {
                            ActionMessage::NerdFontOff.text(self.locale)
                        }),
                        TerminalAction::ToggleNerdFallback,
                        if self.style.settings.nerd_font_fallback {
                            ACCENT_GREEN
                        } else {
                            BORDER_SUBTLE
                        },
                        window,
                        cx,
                    )),
            );
        }

        let action_feedback = self.action_error.as_ref().map(|(action, reason, detail)| {
            let mut message = format!(
                "{} — {}",
                action.title(self.locale),
                reason.text(self.locale)
            );
            if let Some(detail) = detail {
                message.push_str(" — ");
                message.push_str(detail);
            }
            // Feedback must not resize the PTY.
            div()
                .id("terminal-action-feedback")
                .debug_selector(|| "terminal-action-feedback".into())
                .on_any_mouse_down(|_, _, cx| cx.stop_propagation())
                .absolute()
                .bottom_0()
                .left_0()
                .max_w_full()
                .bg(rgb(BG_SURFACE))
                .px_3()
                .py_1()
                .text_size(px(12.0))
                .child(message)
        });

        root = root.child(
            div()
                .flex_1()
                .w_full()
                .min_h_0()
                .relative()
                .on_mouse_down(MouseButton::Left, cx.listener(Self::on_mouse_down))
                .on_mouse_down(MouseButton::Right, cx.listener(Self::on_mouse_down))
                .on_mouse_down(MouseButton::Middle, cx.listener(Self::on_mouse_down))
                .on_scroll_wheel(cx.listener(Self::on_scroll_wheel))
                .child(LiveTerminalElement {
                    view: cx.entity().clone(),
                })
                .children(action_feedback),
        );

        let restart_button = || {
            self.action_button(
                "live-restart-btn",
                None,
                TerminalAction::Restart,
                ACCENT_BLUE,
                window,
                cx,
            )
        };
        if let Some(info) = &self.session_closed {
            let can_reconnect = self.action_state(window).reconnectable;
            let summary = info.summary(self.locale == locale::Locale::Japanese);
            let closed_label = if info.reason == "disconnected" {
                self.locale.label("Connection lost", "接続切断")
            } else {
                self.locale.label("Session closed", "セッション終了")
            };
            root = root.child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap_3()
                    .px_3()
                    .py_1p5()
                    .bg(rgb(BG_SURFACE))
                    .border_t_1()
                    .border_color(rgb(ACCENT_RED))
                    .text_size(px(12.0))
                    .child(format!("{closed_label}: {summary}"))
                    .when(can_reconnect, |row| {
                        row.child(self.action_button(
                            "live-reconnect-btn",
                            None,
                            TerminalAction::Reconnect,
                            ACCENT_BLUE,
                            window,
                            cx,
                        ))
                    })
                    .when(self.config.persistent.is_none(), |row| {
                        row.child(restart_button())
                    }),
            );
        }
        if self.startup_task.is_some() {
            root = root.child(
                div()
                    .px_3()
                    .py_1p5()
                    .text_size(px(12.0))
                    .child(self.locale.label(
                        "Starting terminal… Input is unavailable.",
                        "端末を起動中です。起動が完了すると入力できます。",
                    )),
            );
        }
        if let Some(err) = &self.session_error {
            root = root.child(
                div()
                    .px_3()
                    .py_1p5()
                    .bg(rgb(BG_SURFACE))
                    .border_t_1()
                    .border_color(rgb(ACCENT_RED))
                    .text_size(px(12.0))
                    .child(format!(
                        "{}: {err}",
                        self.locale.label("herdr-core error", "herdr-core エラー")
                    ))
                    .when(
                        self.config.persistent.is_none()
                            && self.session_closed.is_none()
                            && self.herdr_guard.is_none(),
                        |row| row.child(restart_button()),
                    ),
            );
        }

        root
    }
}

// ---------------------------------------------------------------------------
// Stage 1/2 Probe UI + Stage 2/3 Window Benchmarks (shared RenderStyle/Cache)
// ---------------------------------------------------------------------------

fn terminal_grid(bounds: Bounds<Pixels>, cell_w: f32, row_h: f32) -> (u16, u16) {
    let cols = (f32::from(bounds.size.width) / cell_w).floor() as u16;
    let rows = (f32::from(bounds.size.height) / row_h).floor() as u16;
    (
        cols.clamp(1, MAX_GRID_DIMENSION),
        rows.clamp(1, MAX_GRID_DIMENSION),
    )
}

fn live_window_size(config: &CliConfig, metrics: &CellMetrics) -> gpui::Size<Pixels> {
    let toolbar_h = if config.minimal {
        0.0
    } else {
        LIVE_TOOLBAR_HEIGHT
    };
    let width = f32::from(metrics.cell_width) * f32::from(config.cols) + TERM_PAD_X * 2.0;
    let height =
        f32::from(metrics.row_height) * f32::from(config.rows) + TERM_PAD_Y * 2.0 + toolbar_h;
    size(px(width.ceil()), px(height.ceil()))
}

fn main() {
    let raw_os_args: Vec<std::ffi::OsString> = std::env::args_os().collect();
    if raw_os_args
        .get(1)
        .is_some_and(|a| a == os::PTY_IUTF8_INIT_FLAG)
    {
        os::run_pty_iutf8_init(&raw_os_args[2..]);
    }

    if raw_os_args
        .get(1)
        .is_some_and(|a| a == herdr::SUPERVISOR_FLAG)
    {
        // The GUI's background thread can spawn us with SIGCHLD blocked.
        // Unblock it before Tokio creates workers so child exit can wake their waits.
        let result = unsafe {
            let mut mask = std::mem::zeroed();
            libc::sigemptyset(&mut mask);
            libc::sigaddset(&mut mask, libc::SIGCHLD);
            libc::pthread_sigmask(libc::SIG_UNBLOCK, &mask, std::ptr::null_mut())
        };
        if result != 0 {
            eprintln!(
                "uiterm: unblock SIGCHLD for core supervisor: {}",
                std::io::Error::from_raw_os_error(result)
            );
            std::process::exit(1);
        }

        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .build()
            .expect("start core supervisor runtime");
        if let Err(error) = runtime.block_on(herdr::run_supervisor()) {
            eprintln!("uiterm: {error}");
            std::process::exit(1);
        }
        return;
    }

    let args: Vec<String> = std::env::args().collect();
    if args.get(1).is_some_and(|arg| arg == "session") {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("start session control runtime");
        match runtime.block_on(persistent::command(&args[2..])) {
            Ok(result) => println!("{result}"),
            Err(error) => {
                eprintln!("uiterm: {error}");
                std::process::exit(1);
            }
        }
        return;
    }
    let cfg = CliConfig::parse(&args);
    if cfg.persistent.is_some() && cfg.mode != RunMode::LiveTerminal {
        eprintln!("uiterm: --persistent-session is only available in the terminal window");
        std::process::exit(2);
    }
    if cfg.mode == RunMode::BenchVt {
        vt::run_headless_vt_benchmark();
        return;
    }

    let signal_runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(1)
        .enable_io()
        .build()
        .expect("start signal cleanup runtime");
    let exit_signal = Arc::new(AtomicI32::new(0));
    let quit_signal = install_signal_cleanup_watcher(&signal_runtime, exit_signal.clone())
        .expect("install signal cleanup watcher");

    let started_at = Instant::now();
    let shutdown_state = ShutdownState::default();

    Application::new().run(move |cx: &mut App| {
        let mut cfg = cfg;
        let shutdown_state = shutdown_state.clone();
        if cfg!(target_os = "linux") || cfg.font.family.is_some() {
            let installed = cx.text_system().all_font_names();
            if let Some(family) = &mut cfg.font.family {
                cfg.font.family = installed
                    .iter()
                    .find(|name| name.eq_ignore_ascii_case(family))
                    .cloned();
            }
            #[cfg(target_os = "linux")]
            fonts::init_linux_font_families(installed);
        }

        let quit_shutdowns = shutdown_state.clone();
        cx.on_app_quit(move |cx| {
            quit_shutdowns.quitting.set(true);
            quit_shutdowns.begin(cx);

            // GPUI gives quit futures only 100ms, so wait before returning one.
            cx.background_executor()
                .block(quit_shutdowns.wait("platform"));
            let signal = exit_signal.load(Ordering::Relaxed);
            async move {
                if signal != 0 {
                    unsafe {
                        libc::signal(signal, libc::SIG_DFL);
                        libc::raise(signal);
                    }
                }
            }
        })
        .detach();

        let signal_shutdowns = shutdown_state.clone();
        cx.spawn(async move |cx| {
            if quit_signal.await.is_ok() {
                let _ = cx.update(|cx| signal_shutdowns.request_quit(cx));
            }
        })
        .detach();

        if cfg.mode == RunMode::LiveTerminal {
            let last_window_shutdowns = shutdown_state.clone();
            cx.on_window_closed(move |cx| {
                if cx.windows().is_empty() {
                    last_window_shutdowns.request_quit(cx);
                }
            })
            .detach();
            cx.bind_keys(actions::default_bindings());
        } else if cfg.mode == RunMode::ProbeUi {
            cx.bind_keys([
                KeyBinding::new("backspace", ImeBackspace, Some("GpuiPoc")),
                KeyBinding::new("enter", ImeEnter, Some("GpuiPoc")),
                KeyBinding::new("escape", ImeEscape, Some("GpuiPoc")),
                KeyBinding::new("cmd-=", FontZoomIn, Some("GpuiPoc")),
                KeyBinding::new("cmd--", FontZoomOut, Some("GpuiPoc")),
                KeyBinding::new("cmd-0", FontZoomReset, Some("GpuiPoc")),
                KeyBinding::new("cmd-q", QuitPoc, None),
            ]);
            cx.on_action(|_: &QuitPoc, cx| cx.quit());
        } else if cfg.mode != RunMode::LiveTerminal {
            cx.bind_keys([KeyBinding::new("cmd-q", QuitPoc, None)]);
            cx.on_action(|_: &QuitPoc, cx| cx.quit());
        }

        let live_setup = (cfg.mode == RunMode::LiveTerminal).then(|| {
            let style = RenderStyleConfig::new(cfg.font.clone());
            let metrics = measure_cell_metrics(cx.text_system(), &style);
            (style, metrics)
        });
        let win_size = match &live_setup {
            Some((_, metrics)) => live_window_size(&cfg, metrics),
            None if cfg.mode == RunMode::BenchWindow => {
                let est_cell_w = cfg.font.font_size * 0.6025;
                let est_row_h = (cfg.font.font_size * cfg.font.line_height).ceil();
                let w = (cfg.cols as f32 * est_cell_w + TERM_PAD_X * 2.0 + 4.0).ceil();
                let h = (cfg.rows as f32 * est_row_h + TERM_PAD_Y * 2.0).ceil();
                size(px(w), px(h))
            }
            None => size(px(920.0), px(420.0)),
        };

        let bounds = Bounds::centered(None, win_size, cx);
        let window_opts = WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(bounds)),
            ..Default::default()
        };

        let cfg_clone = cfg.clone();
        match live_setup {
            Some((style, metrics)) => {
                let live_shutdowns = shutdown_state.clone();
                let terminal = move |window: &mut Window, cx: &mut App| {
                    cx.new(|cx| {
                        LiveTerminalView::new(cfg_clone, style, metrics, live_shutdowns, window, cx)
                    })
                };

                #[cfg(feature = "browser-poc")]
                if let Some(origin) = std::env::var_os("UITERM_BROWSER_POC_URL") {
                    browser_poc::open(cx, window_opts, terminal, origin);
                    cx.activate(true);
                    return;
                }

                cx.open_window(window_opts, terminal)
                    .expect("open live GPUI terminal window");
            }
            _ => {
                cx.open_window(window_opts, |window, cx| {
                    cx.new(|cx| GpuiPocView::new(&cfg_clone, started_at, window, cx))
                })
                .expect("open GPUI PoC window");
            }
        }
        cx.activate(true);
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shutdown_completion_can_be_awaited_by_two_waiters() {
        let state = ShutdownState::default();
        let (done, completion) = tokio::sync::watch::channel(());
        state.completions.borrow_mut().push(completion);

        let mut cx = std::task::Context::from_waker(std::task::Waker::noop());
        let mut app_wait = std::pin::pin!(state.wait("app"));
        assert!(app_wait.as_mut().poll(&mut cx).is_pending());

        let mut platform_wait = std::pin::pin!(state.wait("platform"));
        assert!(platform_wait.as_mut().poll(&mut cx).is_pending());

        drop(done);
        assert!(app_wait.as_mut().poll(&mut cx).is_ready());
        assert!(platform_wait.as_mut().poll(&mut cx).is_ready());
    }

    #[test]
    fn signal_watcher_delivers_sigterm_and_sigint_in_an_isolated_process() {
        const CHILD: &str = "UITERM_TEST_SIGNAL_WATCHER";
        if std::env::var_os(CHILD).is_some() {
            let runtime = tokio::runtime::Builder::new_multi_thread()
                .worker_threads(1)
                .enable_all()
                .build()
                .unwrap();
            for sig in [libc::SIGTERM, libc::SIGINT] {
                let exit_signal = Arc::new(AtomicI32::new(0));
                let received =
                    install_signal_cleanup_watcher(&runtime, exit_signal.clone()).unwrap();
                assert_eq!(unsafe { libc::raise(sig) }, 0);
                runtime
                    .block_on(async {
                        tokio::time::timeout(Duration::from_secs(2), received).await
                    })
                    .unwrap()
                    .unwrap();
                assert_eq!(exit_signal.load(Ordering::Relaxed), sig);
            }
            return;
        }
        let status = std::process::Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "tests::signal_watcher_delivers_sigterm_and_sigint_in_an_isolated_process",
            ])
            .env(CHILD, "1")
            .status()
            .unwrap();
        assert!(status.success());
    }

    #[test]
    fn initial_window_fits_requested_columns_for_distinct_font_widths() {
        let mut config = CliConfig::parse(&["uiterm".into()]);
        config.minimal = true;
        for cell_width in [8.43, 11.66] {
            let metrics = CellMetrics {
                cell_width: px(cell_width),
                row_height: px(21.0),
            };
            let viewport = live_window_size(&config, &metrics);
            let cols = ((f32::from(viewport.width) - TERM_PAD_X * 2.0) / cell_width).floor();
            assert_eq!(cols, f32::from(config.cols));
            assert_eq!(
                viewport.height,
                px(21.0 * f32::from(config.rows) + TERM_PAD_Y * 2.0)
            );
        }
    }

    #[test]
    fn command_line_dimensions_and_history_are_bounded() {
        let args = [
            "uiterm",
            "--cols",
            "65535",
            "--rows",
            "0",
            "--scrollback-lines",
            "100000",
            "--font-size",
            "NaN",
        ]
        .map(str::to_owned);
        let config = CliConfig::parse(&args);
        assert_eq!((config.cols, config.rows), (MAX_GRID_DIMENSION, 1));
        assert_eq!(config.terminal.scrollback_lines, MAX_SCROLLBACK_LINES);
        assert_eq!(config.font.font_size, fonts::DEFAULT_FONT_SIZE);
    }

    #[test]
    fn internal_terminal_settings_use_defaults_and_clamp_values() {
        let defaults = CliConfig::parse(&["uiterm".into()]);
        assert_eq!(defaults.font.font_size, 14.0);
        assert_eq!(defaults.font.line_height, 1.25);
        assert!(defaults.font.nerd_font_fallback);
        assert_eq!(defaults.terminal.scrollback_lines, 2_000);
        assert!(defaults.terminal.cursor_style.is_none());
        assert!(defaults.terminal.cursor_blink.is_none());
        assert!(defaults.terminal.mac_option_as_meta);

        let args = [
            "uiterm",
            "--font-size",
            "7.9",
            "--line-height",
            "2.1",
            "--scrollback-lines",
            "10",
            "--font-family",
            "JetBrains Mono",
            "--no-nerd-font-fallback",
            "--cursor-style",
            "underline",
            "--cursor-blink",
            "off",
            "--no-mac-option-as-meta",
            "--suppress-auto-replies",
            "--cwd",
            "/tmp",
            "--shell",
            "/bin/sh",
        ]
        .map(str::to_owned);
        let config = CliConfig::parse(&args);
        assert_eq!(config.font.font_size, 8.0);
        assert_eq!(config.font.line_height, 2.0);
        assert_eq!(config.terminal.scrollback_lines, 100);
        assert_eq!(config.font.family.as_deref(), Some("JetBrains Mono"));
        assert!(!config.font.nerd_font_fallback);
        assert_eq!(
            config.terminal.cursor_style,
            Some(CursorVisualStyle::Underline)
        );
        assert_eq!(config.terminal.cursor_blink, Some(false));
        assert!(!config.terminal.mac_option_as_meta);
        assert!(config.terminal.suppress_auto_replies);
        assert_eq!(config.cwd.as_deref(), Some("/tmp"));
        assert_eq!(config.cmd_argv.unwrap(), ["/bin/sh", "-l"]);
    }

    #[test]
    fn benchmark_flag_is_not_consumed_from_child_arguments() {
        let args = ["uiterm", "--cmd", "example", "--bench-vt"].map(str::to_owned);
        let config = CliConfig::parse(&args);
        assert_eq!(config.mode, RunMode::LiveTerminal);
        assert_eq!(config.cmd_argv.unwrap(), ["example", "--bench-vt"]);
        let args = ["uiterm", "--bench-vt"].map(str::to_owned);
        assert_eq!(CliConfig::parse(&args).mode, RunMode::BenchVt);
    }

    #[test]
    fn mouse_move_ignores_toolbar_hover_and_button_drags() {
        let content_bounds = Some(Bounds::new(
            point(px(8.0), px(34.0)),
            size(px(800.0), px(500.0)),
        ));
        let toolbar_pos = point(px(40.0), px(10.0));
        let terminal_pos = point(px(40.0), px(60.0));

        assert!(!should_route_mouse_move_to_pty(
            None,
            &[],
            true,
            false,
            content_bounds,
            toolbar_pos,
        ));
        assert!(should_route_mouse_move_to_pty(
            None,
            &[],
            true,
            false,
            content_bounds,
            terminal_pos,
        ));
        assert!(!should_route_mouse_move_to_pty(
            None,
            &[],
            true,
            true,
            content_bounds,
            terminal_pos,
        ));
        assert!(should_route_mouse_move_to_pty(
            Some(MouseButton::Left),
            &[(MouseButton::Left, true)],
            true,
            false,
            content_bounds,
            toolbar_pos,
        ));
        assert!(!should_route_mouse_move_to_pty(
            Some(MouseButton::Left),
            &[],
            true,
            false,
            content_bounds,
            terminal_pos,
        ));
    }
}

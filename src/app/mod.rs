pub(crate) mod cards;
pub(crate) mod fleet;
pub(crate) mod input;
pub(crate) mod render;

use std::{
    collections::HashMap,
    sync::{Arc, Mutex, atomic::Ordering},
    time::{Duration, Instant},
};

use gpui::{
    App, Bounds, Context, FocusHandle, Focusable, Pixels, Point, SharedString, Size,
};

use crate::{
    carousel::{CarouselNode, FocusMode, ResizeEdge},
    chrome_bridge::{ChromeBridgeShared, ChromeCmdQueue, start_chrome_bridge},
    herdr::fetch_hc_ls,
    slash::{SlashCmd, load_global_slash_commands},
    state::load_persisted_state,
    vt::{LiveTerminalHandle, VtFrame, start_live_terminal},
};

pub(crate) struct FoveaApp {
    pub(super) nodes: Vec<CarouselNode>,
    pub(super) dismissed_stack: Vec<String>,
    pub(super) machines_summary: SharedString,
    pub(super) focused_addr: Option<String>,
    pub(super) focused_screen: SharedString,
    pub(super) vt_frame: Option<VtFrame>,
    pub(super) vt_frames: HashMap<String, VtFrame>,
    pub(super) pinned_addrs: Vec<String>,
    pub(super) dock_hover_addr: Option<String>,
    pub(super) last_peek_addr: Option<String>,
    pub(super) peek_t: f32,
    pub(super) peek_vel: f32,
    pub(super) term_bounds: Arc<Mutex<Option<Bounds<Pixels>>>>,
    pub(super) term_cell_w: f32,
    pub(super) term_cell_h: f32,
    pub(super) mono_font_family: SharedString,
    pub(super) font_initialized: bool,
    pub(super) available_mono_fonts: Vec<String>,
    pub(super) dock_open: bool,
    pub(super) quick_find_open: bool,
    pub(super) quick_find_query: String,
    pub(super) quick_find_selected: usize,
    pub(super) selection_anchor: Option<(usize, usize)>,
    pub(super) selection_head: Option<(usize, usize)>,
    pub(super) selecting_mouse: bool,
    pub(super) last_click: Option<(Instant, usize, usize, u8)>,
    pub(super) hovered_addr: Option<String>,
    pub(super) viewport: Size<Pixels>,
    pub(super) panel_w: f32,
    pub(super) panel_h: f32,
    pub(super) resize_drag: Option<(ResizeEdge, Point<Pixels>, f32, f32)>,
    pub(super) focus_mode: FocusMode,
    pub(super) last_frame: Instant,
    pub(super) elapsed: f32,

    // Overview zoom-out morph (0.0 = circular ring, 1.0 = flat tiled desktop)
    pub(super) overview_mode: bool,
    pub(super) overview_t: f32,
    pub(super) overview_vel: f32,

    // Full-screen curtain (0.0 = pulled back to horizon, 1.0 = curtain dropped behind full-screen Fovea)
    pub(super) curtain_down: bool,
    pub(super) curtain_t: f32,
    pub(super) curtain_vel: f32,

    pub(super) focus_handle: FocusHandle,
    pub(super) poll_error: Option<SharedString>,
    pub(super) chrome_shared: Arc<Mutex<ChromeBridgeShared>>,
    pub(super) chrome_cmd_queue: ChromeCmdQueue,
    pub(super) live_terminal: LiveTerminalHandle,
    pub(super) show_chrome_tabs: bool,
    pub(super) last_chrome_rev: u64,
    pub(super) auto_bring_tab: bool,
    pub(super) auto_brought_for_addr: Option<String>,
    pub(super) trm_open: bool,
    pub(super) input_text: String,
    pub(super) send_feedback: Option<(SharedString, Instant)>,
    pub(super) global_slash_cmds: Vec<SlashCmd>,
    pub(super) project_slash_cmds: (String, Vec<SlashCmd>),
    pub(super) slash_selected: usize,
    pub(super) slash_last_query: Option<String>,
    pub(super) slash_dismissed_for: Option<String>,
}

impl Drop for FoveaApp {
    fn drop(&mut self) {
        self.live_terminal.stop();
    }
}

impl FoveaApp {
    pub(crate) fn new(initial_viewport: Size<Pixels>, cx: &mut Context<Self>) -> Self {
        let (chrome_shared, chrome_cmd_queue) = start_chrome_bridge();
        let live_terminal = start_live_terminal();
        let persisted = load_persisted_state();
        let default_w = (f32::from(initial_viewport.width) * 0.48).clamp(640.0, 2200.0);
        let default_h = (f32::from(initial_viewport.height) * 0.60).clamp(440.0, 1500.0);
        let panel_w = persisted
            .as_ref()
            .map(|p| p.panel_w)
            .unwrap_or(default_w)
            .clamp(360.0, (f32::from(initial_viewport.width) - 80.0).max(400.0));
        let panel_h = persisted
            .as_ref()
            .map(|p| p.panel_h)
            .unwrap_or(default_h)
            .clamp(260.0, (f32::from(initial_viewport.height) - 110.0).max(300.0));

        let persisted_font = persisted
            .as_ref()
            .and_then(|p| p.font_family.as_deref())
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string);

        let mut app = Self {
            nodes: Vec::new(),
            dismissed_stack: Vec::new(),
            machines_summary: "connecting to herdr…".into(),
            focused_addr: None,
            focused_screen: "Connecting to live `hc ls` fleet…".into(),
            vt_frame: None,
            vt_frames: HashMap::new(),
            pinned_addrs: Vec::new(),
            dock_hover_addr: None,
            last_peek_addr: None,
            peek_t: 0.0,
            peek_vel: 0.0,
            term_bounds: Arc::new(Mutex::new(None)),
            term_cell_w: 11.4,
            term_cell_h: 25.0,
            mono_font_family: SharedString::from(
                persisted_font
                    .clone()
                    .unwrap_or_else(|| "Ubuntu Sans Mono".to_string()),
            ),
            font_initialized: persisted_font.is_some(),
            available_mono_fonts: Vec::new(),
            dock_open: true,
            quick_find_open: false,
            quick_find_query: String::new(),
            quick_find_selected: 0,
            selection_anchor: None,
            selection_head: None,
            selecting_mouse: false,
            last_click: None,
            hovered_addr: None,
            viewport: initial_viewport,
            panel_w,
            panel_h,
            resize_drag: None,
            focus_mode: FocusMode::Flow,
            last_frame: Instant::now(),
            elapsed: 0.0,
            overview_mode: false,
            overview_t: 0.0,
            overview_vel: 0.0,
            curtain_down: false,
            curtain_t: 0.0,
            curtain_vel: 0.0,
            focus_handle: cx.focus_handle(),
            poll_error: None,
            chrome_shared,
            chrome_cmd_queue,
            live_terminal,
            show_chrome_tabs: true,
            last_chrome_rev: 0,
            auto_bring_tab: false,
            auto_brought_for_addr: None,
            trm_open: false,
            input_text: String::new(),
            send_feedback: None,
            global_slash_cmds: load_global_slash_commands(),
            project_slash_cmds: (String::new(), Vec::new()),
            slash_selected: 0,
            slash_last_query: None,
            slash_dismissed_for: None,
        };
        app.start_terminal_receiver(cx);
        app.start_fleet_poller(cx);
        app
    }

    pub(super) fn start_fleet_poller(&mut self, cx: &mut Context<Self>) {
        cx.spawn(async move |this, cx| {
            loop {
                let result = cx
                    .background_executor()
                    .spawn(async { fetch_hc_ls() })
                    .await;

                let ok = this
                    .update(cx, |app, cx| {
                        let prev_err = app.poll_error.clone();
                        let changed = match result {
                            Ok(output) => {
                                app.poll_error = None;
                                app.merge_fleet(output, cx) || prev_err.is_some()
                            }
                            Err(err) => {
                                let msg: SharedString = err.into();
                                let diff = prev_err.as_ref() != Some(&msg);
                                app.poll_error = Some(msg);
                                diff
                            }
                        };
                        if changed {
                            cx.notify();
                        }
                    })
                    .is_ok();

                if !ok {
                    break;
                }
                cx.background_executor()
                    .timer(Duration::from_millis(2500))
                    .await;
            }
        })
        .detach();
    }

    pub(super) fn start_terminal_receiver(&mut self, cx: &mut Context<Self>) {
        let shared = self.live_terminal.0.clone();
        cx.spawn(async move |this, cx| {
            let mut seen_rev: u64 = 0;
            loop {
                let next_batch = cx
                    .background_executor()
                    .spawn({
                        let shared = shared.clone();
                        async move {
                            let Ok(mut guard) = shared.latest_frames.lock() else {
                                return None;
                            };
                            loop {
                                if shared.stop.load(Ordering::Relaxed) {
                                    return None;
                                }
                                if guard.0 > seen_rev {
                                    return Some((guard.0, guard.1.clone()));
                                }
                                guard = match shared.latest_cv.wait(guard) {
                                    Ok(g) => g,
                                    Err(_) => return None,
                                };
                            }
                        }
                    })
                    .await;

                let Some((rev, frames_map)) = next_batch else {
                    break;
                };
                seen_rev = rev;

                let ok = this
                    .update(cx, |app, cx| {
                        let mut changed_visible = false;
                        if let Some(f_addr) = app.focused_addr.clone()
                            && let Some(frame) = frames_map.get(&f_addr)
                        {
                            let old_rev = app.vt_frame.as_ref().map(|f| f.rev).unwrap_or(0);
                            if frame.rev > old_rev
                                || app.vt_frame.as_ref().map(|f| f.addr.as_str()) != Some(f_addr.as_str())
                            {
                                app.focused_screen = frame.prompt_tail_text.clone();
                                app.vt_frame = Some(frame.clone());
                                app.sync_slash_query_state();
                                app.maybe_auto_bring_tab(&f_addr);
                                changed_visible = true;
                            }
                        }
                        for addr in app.base_plane_addrs().into_iter().chain(app.active_peek_addr()) {
                            let next_rev = frames_map.get(&addr).map(|f| f.rev).unwrap_or(0);
                            let prev_rev = app.vt_frames.get(&addr).map(|f| f.rev).unwrap_or(0);
                            if next_rev != prev_rev {
                                changed_visible = true;
                            }
                        }
                        app.vt_frames = frames_map;
                        if changed_visible {
                            cx.notify();
                        }
                    })
                    .is_ok();
                if !ok {
                    break;
                }
            }
        })
        .detach();
    }

    pub(super) fn desired_terminal_grid(&self) -> (u16, u16) {
        let w = (self.panel_w - 24.0).max(240.0);
        let h = (self.panel_h - 170.0).max(160.0);
        let cols = (w / self.term_cell_w.max(6.0)).floor().clamp(30.0, 260.0) as u16;
        let rows = (h / self.term_cell_h.max(12.0)).floor().clamp(10.0, 100.0) as u16;
        (cols, rows)
    }

    pub(super) fn sync_live_screen_target(&self) {
        let (cols, rows) = self.desired_terminal_grid();
        self.live_terminal
            .set_target(self.focused_addr.clone(), cols, rows);

        let mut observers: Vec<String> = Vec::new();
        for a in self.base_plane_addrs() {
            if self.focused_addr.as_deref() != Some(a.as_str())
                && !a.starts_with("tab:")
                && !observers.contains(&a)
            {
                observers.push(a);
            }
        }
        if let Some(peek) = self.active_peek_addr()
            && self.focused_addr.as_deref() != Some(peek.as_str())
            && !peek.starts_with("tab:")
            && !observers.contains(&peek)
        {
            observers.push(peek);
        }
        if self.peek_t > 0.05
            && let Some(prev) = self.last_peek_addr.as_ref()
            && self.focused_addr.as_deref() != Some(prev.as_str())
            && !prev.starts_with("tab:")
            && !observers.contains(prev)
        {
            observers.push(prev.clone());
        }
        self.live_terminal.set_observers(observers);
    }
}

impl Focusable for FoveaApp {
    fn focus_handle(&self, _cx: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

pub(crate) mod cards;
pub(crate) mod demo;
pub(crate) mod fleet;
pub(crate) mod input;
pub(crate) mod render;

use std::{
    collections::{HashMap, HashSet},
    sync::{Arc, Mutex, atomic::Ordering},
    time::{Duration, Instant},
};

use gpui::{
    App, Bounds, Context, FocusHandle, Focusable, Pixels, Point, SharedString, Size,
};

use crate::{
    attention::Arcs,
    carousel::{CarouselNode, FocusMode, ResizeEdge, golden_fovea_size, golden_rect_fit},
    flow::{FlowSample, FlowScore},
    chrome_bridge::{ChromeBridgeShared, ChromeCmdQueue, start_chrome_bridge},
    herdr::fetch_hc_ls,
    slash::{SlashCmd, load_global_slash_commands},
    state::{
        BackgroundMode, DEFAULT_BACKDROP_OPACITY, DEFAULT_FULLSCREEN_MAX_COLS,
        DEFAULT_TERM_FONT_PX, DEFAULT_UI_FONT_PX, FoveaPersistedState, load_persisted_state,
        save_persisted_state,
    },
    vt::{LiveTerminalHandle, VtFrame, start_live_terminal},
};

pub(crate) struct FoveaApp {
    pub(super) nodes: Vec<CarouselNode>,
    pub(super) arcs: Arcs,
    /// Cards stepped back from with Alt+P (last = next for Alt+N), and when the first step was.
    pub(super) forward: Vec<String>,
    pub(super) back_at: Option<Instant>,
    pub(super) machines_summary: SharedString,
    /// The caption of the current demo step.
    pub(super) demo_caption: Option<SharedString>,
    /// Redacted project names, by real workspace.
    pub(super) demo_projects: HashMap<String, String>,
    pub(super) focused_addr: Option<String>,
    pub(super) focused_screen: SharedString,
    pub(super) vt_frame: Option<Arc<VtFrame>>,
    pub(super) vt_frames: HashMap<String, Arc<VtFrame>>,
    pub(super) pinned_addrs: Vec<String>,
    pub(super) dock_hover_addr: Option<String>,
    pub(super) dock_pointer_inside: bool,
    pub(super) last_peek_addr: Option<String>,
    pub(super) peek_t: f32,
    pub(super) peek_vel: f32,
    pub(super) term_bounds: Arc<Mutex<Option<Bounds<Pixels>>>>,
    pub(super) pane_vt_layouts: Arc<Mutex<HashMap<String, (Bounds<Pixels>, f32, f32, usize)>>>,
    pub(super) term_cell_w: f32,
    pub(super) term_cell_h: f32,
    pub(super) mono_font_family: SharedString,
    pub(super) font_initialized: bool,
    pub(super) available_mono_fonts: Vec<String>,
    pub(super) dock_open: bool,
    pub(super) quick_find_open: bool,
    pub(super) quick_find_query: String,
    pub(super) quick_find_selected: usize,
    pub(super) selection_addr: Option<String>,
    pub(super) selection_anchor: Option<(usize, usize)>,
    pub(super) selection_head: Option<(usize, usize)>,
    pub(super) selecting_mouse: bool,
    /// The last cell of a left press the terminal program is tracking, while the button is down.
    pub(super) mouse_forward_cell: Option<(usize, usize)>,
    /// Terminals whose labels were read with `hc get`.
    pub(super) labels_loaded: HashSet<String>,
    pub(super) pending_paste: Option<(String, String)>,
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
    pub(super) flow: FlowSample,
    pub(super) flow_score: FlowScore,
    pub(super) window_active: bool,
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
    pub(super) ui_font_px: f32,
    pub(super) term_font_px: f32,
    pub(super) fullscreen_max_cols: u16,
    pub(super) background_mode: BackgroundMode,
    pub(super) backdrop_opacity: f32,
    pub(super) settings_open: bool,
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
        let vw = f32::from(initial_viewport.width).max(800.0);
        let vh = f32::from(initial_viewport.height).max(560.0);
        let (default_w, default_h) = golden_fovea_size(vw, vh);
        let raw_w = persisted
            .as_ref()
            .map(|p| p.panel_w)
            .unwrap_or(default_w)
            .clamp(420.0, (vw - 80.0).max(420.0));
        let raw_h = persisted
            .as_ref()
            .map(|p| p.panel_h)
            .unwrap_or(default_h)
            .clamp(260.0, (vh - 130.0).max(300.0));
        let (panel_w, panel_h) = golden_rect_fit(raw_w, raw_h);
        let ui_font_px = persisted
            .as_ref()
            .map(|p| p.ui_font_px.clamp(12.0, 22.0))
            .unwrap_or(DEFAULT_UI_FONT_PX);
        let term_font_px = persisted
            .as_ref()
            .map(|p| p.term_font_px.clamp(13.0, 28.0))
            .unwrap_or(DEFAULT_TERM_FONT_PX);
        let fullscreen_max_cols = persisted
            .as_ref()
            .map(|p| p.fullscreen_max_cols)
            .unwrap_or(DEFAULT_FULLSCREEN_MAX_COLS);
        let background_mode = persisted
            .as_ref()
            .map(|p| p.background_mode)
            .unwrap_or(BackgroundMode::Image);
        let backdrop_opacity = persisted
            .as_ref()
            .map(|p| p.backdrop_opacity.clamp(0.20, 0.95))
            .unwrap_or(DEFAULT_BACKDROP_OPACITY);

        let persisted_font = persisted
            .as_ref()
            .and_then(|p| p.font_family.as_deref())
            .map(str::trim)
            .filter(|s| crate::fonts::CURATED_MONO_FONTS.contains(s))
            .map(str::to_string);

        let mut app = Self {
            nodes: Vec::new(),
            arcs: Arcs::default(),
            forward: Vec::new(),
            back_at: None,
            machines_summary: "connecting to herdr…".into(),
            focused_addr: None,
            focused_screen: "Connecting to live `hc ls` fleet…".into(),
            vt_frame: None,
            vt_frames: HashMap::new(),
            pinned_addrs: Vec::new(),
            dock_hover_addr: None,
            dock_pointer_inside: false,
            last_peek_addr: None,
            peek_t: 0.0,
            peek_vel: 0.0,
            term_bounds: Arc::new(Mutex::new(None)),
            pane_vt_layouts: Arc::new(Mutex::new(HashMap::new())),
            term_cell_w: 11.4,
            term_cell_h: 25.0,
            mono_font_family: SharedString::from(
                persisted_font
                    .clone()
                    .unwrap_or_else(|| "JetBrains Mono".to_string()),
            ),
            font_initialized: persisted_font.is_some(),
            available_mono_fonts: Vec::new(),
            dock_open: true,
            quick_find_open: false,
            quick_find_query: String::new(),
            quick_find_selected: 0,
            selection_addr: None,
            selection_anchor: None,
            selection_head: None,
            selecting_mouse: false,
            mouse_forward_cell: None,
            labels_loaded: HashSet::new(),
            pending_paste: None,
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
            flow: FlowSample::new(),
            flow_score: FlowScore::new(),
            window_active: false,
            show_chrome_tabs: false,
            last_chrome_rev: 0,
            auto_bring_tab: false,
            auto_brought_for_addr: None,
            trm_open: false,
            input_text: String::new(),
            send_feedback: None,
            global_slash_cmds: load_global_slash_commands(),
            project_slash_cmds: (String::new(), Vec::new()),
            slash_selected: 0,
            ui_font_px,
            term_font_px,
            fullscreen_max_cols,
            background_mode,
            backdrop_opacity,
            settings_open: false,
            demo_caption: None,
            demo_projects: HashMap::new(),
        };
        app.start_terminal_receiver(cx);
        app.start_fleet_poller(cx);
        app.start_flow_monitor(cx);
        app.start_demo(cx);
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

    fn start_flow_monitor(&mut self, cx: &mut Context<Self>) {
        cx.spawn(async move |this, cx| {
            for tick in 1_u64.. {
                cx.background_executor().timer(Duration::from_secs(5)).await;
                let alive = this.update(cx, |app, cx| {
                    app.flow_score.focus(app.focused_addr.as_deref());
                    if app.flow_score.tick() && app.focus_mode == FocusMode::Flow {
                        app.recompute_carousel_targets();
                        cx.notify();
                    }
                    if tick % 6 == 0 {
                        app.log_flow();
                    }
                });
                if alive.is_err() {
                    break;
                }
            }
        })
        .detach();
    }

    /// Writes the current sample and starts the next one.
    pub(super) fn log_flow(&mut self) {
        std::mem::replace(&mut self.flow, FlowSample::new()).log(
            self.focused_addr.clone(),
            self.window_active,
            self.flow_score.value,
        );
    }

    /// The urgency a queued card needs to light up. In Flow mode it is the live flow score.
    pub(super) fn tau(&self) -> f32 {
        match self.focus_mode {
            FocusMode::DeepFocus => 0.90,
            FocusMode::Flow => self.flow_score.gate,
            FocusMode::PollStack => 0.25,
        }
    }

    pub(super) fn focus_mode_label(&self, mode: FocusMode) -> String {
        match mode {
            FocusMode::DeepFocus => "Alt+1: Deep 0.90".into(),
            FocusMode::Flow => format!("Alt+2: Flow {:.2}", self.flow_score.value),
            FocusMode::PollStack => "Alt+3: Poll 0.25".into(),
        }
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
                                app.maybe_auto_bring_tab(&f_addr);
                                changed_visible = true;
                            }
                        }
                        let mut watch_addrs: Vec<String> = app
                            .base_plane_addrs()
                            .into_iter()
                            .chain(app.active_peek_addr())
                            .chain(app.hovered_addr.clone())
                            .collect();
                        if let Some(f_node) = app
                            .focused_addr
                            .as_deref()
                            .and_then(|a| app.nodes.iter().find(|n| n.address == a))
                        {
                            for (_, sat) in app.related_cluster_nodes(f_node) {
                                watch_addrs.push(sat.address);
                            }
                        }
                        for addr in watch_addrs {
                            let next_rev = frames_map.get(&addr).map(|f| f.rev).unwrap_or(0);
                            let prev_rev = app.vt_frames.get(&addr).map(|f| f.rev).unwrap_or(0);
                            if next_rev != prev_rev {
                                changed_visible = true;
                            }
                        }
                        app.vt_frames = frames_map;
                        if let Some((target_addr, text)) = app.pending_paste.clone() {
                            if app.focused_addr.as_deref() != Some(target_addr.as_str()) {
                                app.pending_paste = None;
                            } else if app.live_terminal.is_attached(&target_addr) {
                                app.pending_paste = None;
                                app.deliver_paste_text(&text, cx);
                                changed_visible = true;
                            }
                        }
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

    pub(super) fn persist_state(&self) {
        save_persisted_state(&FoveaPersistedState {
            panel_w: self.panel_w,
            panel_h: self.panel_h,
            font_family: Some(self.mono_font_family.to_string()),
            ui_font_px: self.ui_font_px,
            term_font_px: self.term_font_px,
            fullscreen_max_cols: self.fullscreen_max_cols,
            background_mode: self.background_mode,
            backdrop_opacity: self.backdrop_opacity,
        });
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
        let mut push_obs = |addr: String| {
            if self.focused_addr.as_deref() != Some(addr.as_str())
                && !addr.starts_with("tab:")
                && !observers.contains(&addr)
            {
                observers.push(addr);
            }
        };
        for a in self.base_plane_addrs() {
            push_obs(a);
        }
        if let Some(peek) = self.active_peek_addr() {
            push_obs(peek);
        }
        if self.peek_t > 0.05
            && let Some(prev) = self.last_peek_addr.as_ref()
        {
            push_obs(prev.clone());
        }
        if let Some(hov) = self.hovered_addr.as_ref() {
            push_obs(hov.clone());
        }
        if let Some(f_node) = self
            .focused_addr
            .as_deref()
            .and_then(|a| self.nodes.iter().find(|n| n.address == a))
        {
            for (_, sat) in self.related_cluster_nodes(f_node) {
                push_obs(sat.address);
            }
        }
        self.live_terminal.set_observers(observers);
    }
}

impl Focusable for FoveaApp {
    fn focus_handle(&self, _cx: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

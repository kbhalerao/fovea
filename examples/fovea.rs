//! Fovea — Foveated Gravity Lens for live `herdr` agent fleets.
//!
//! Explores balancing **attention** vs. **focus**:
//! - Center (The Fovea): dead-still, crisp work surface for one session at a time.
//! - Periphery: 40+ live `herdr` sessions orbiting in concentric gravity rings,
//!   connected by parent -> child agent bridges, rank-ordered by a local decision
//!   policy (`waiting` > `working` > `done`, weighted by turn mass and cooldown).
//! - Press `Tab` / `Space` to send the focused session back to its outer orbit
//!   and glide `#1 Next Up` smoothly into the center.
//!
//! Run with: `cargo run --example fovea`

use std::{
    collections::HashMap,
    f32::consts::TAU,
    process::Command,
    time::{Duration, Instant},
};

use gpui::{
    App, Bounds, Context, FocusHandle, Focusable, Hsla, KeyBinding, MouseButton, MouseDownEvent,
    MouseMoveEvent, PathBuilder, Pixels, Point, QuitMode, Render, SharedString, Size, Window,
    WindowBounds, WindowOptions, actions, canvas, div, point, prelude::*, px, rgb, size,
};
use gpui_platform::application;
use serde::Deserialize;

actions!(
    fovea,
    [RotateNext, ParkCenter, SimulateWaiting, RefreshFleet]
);

// ---------------------------------------------------------------------------
// Live `herdr` (`hc ls` / `hc read`) Data Model
// ---------------------------------------------------------------------------

#[derive(Deserialize, Clone, Debug, Default)]
struct HcLsOutput {
    #[serde(default)]
    terminals: Vec<HcTerminal>,
    #[serde(default)]
    machines: Vec<HcMachine>,
}

#[derive(Deserialize, Clone, Debug)]
struct HcMachine {
    name: String,
    #[serde(default)]
    state: String,
}

#[derive(Deserialize, Clone, Debug)]
struct HcTerminal {
    address: String,
    name: Option<String>,
    agent: Option<String>,
    cwd: Option<String>,
    parent: Option<String>,
    status: Option<String>,
    #[serde(default)]
    turn: u64,
    #[serde(rename = "where")]
    where_field: Option<String>,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum EffectiveStatus {
    Waiting,
    Working,
    Done,
}

impl EffectiveStatus {
    fn label(self) -> &'static str {
        match self {
            Self::Waiting => "waiting",
            Self::Working => "working",
            Self::Done => "done",
        }
    }

    fn color(self) -> Hsla {
        match self {
            Self::Waiting => rgb(0xfab387).into(),
            Self::Working => rgb(0x89b4fa).into(),
            Self::Done => rgb(0x6c7086).into(),
        }
    }
}

#[derive(Clone, Debug)]
struct PriorityRank {
    score: f32,
    reason: SharedString,
}

#[derive(Clone)]
struct OrbNode {
    address: String,
    label: SharedString,
    agent: SharedString,
    workspace: SharedString,
    cwd: SharedString,
    machine: SharedString,
    parent: Option<String>,
    raw_status: Option<String>,
    turn: u64,

    // Local simulation / attention tracking
    simulated_waiting: bool,
    waiting_since: Option<Instant>,
    attended_at: Option<(Instant, u64, Option<String>)>,

    // Spring physics state (in window pixels)
    pos: Point<f32>,
    vel: Point<f32>,
    target: Point<f32>,
    radius: f32,
    target_radius: f32,
    rank: PriorityRank,
    order_index: usize,
}

impl OrbNode {
    fn from_terminal(term: HcTerminal, pos: Point<f32>) -> Self {
        let machine: SharedString = term
            .address
            .split_once('/')
            .map(|(m, _)| m.to_string())
            .unwrap_or_else(|| "local".to_string())
            .into();

        let label: SharedString = term
            .name
            .clone()
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| {
                term.where_field
                    .as_deref()
                    .and_then(|w| w.split(" / ").next())
                    .map(str::to_string)
                    .unwrap_or_else(|| term.address.clone())
            })
            .into();

        let waiting_since = is_waiting_str(term.status.as_deref()).then(Instant::now);

        Self {
            address: term.address,
            label,
            agent: term.agent.unwrap_or_else(|| "shell".to_string()).into(),
            workspace: term.where_field.unwrap_or_else(|| "—".to_string()).into(),
            cwd: term.cwd.unwrap_or_else(|| "—".to_string()).into(),
            machine,
            parent: term.parent,
            raw_status: term.status,
            turn: term.turn,
            simulated_waiting: false,
            waiting_since,
            attended_at: None,
            pos,
            vel: point(0.0, 0.0),
            target: pos,
            radius: 9.0,
            target_radius: 9.0,
            rank: PriorityRank {
                score: 0.0,
                reason: "".into(),
            },
            order_index: 0,
        }
    }

    fn effective_status(&self) -> EffectiveStatus {
        if self.simulated_waiting || is_waiting_str(self.raw_status.as_deref()) {
            EffectiveStatus::Waiting
        } else if matches!(self.raw_status.as_deref(), Some("working" | "running")) {
            EffectiveStatus::Working
        } else {
            EffectiveStatus::Done
        }
    }

    fn is_attended_cooled(&self, now: Instant) -> bool {
        let Some((at, prev_turn, ref prev_status)) = self.attended_at else {
            return false;
        };
        !self.simulated_waiting
            && self.turn == prev_turn
            && self.raw_status == *prev_status
            && now.duration_since(at) < Duration::from_secs(180)
    }
}

fn is_waiting_str(status: Option<&str>) -> bool {
    matches!(status, Some("waiting" | "blocked" | "needs_input"))
}

// ---------------------------------------------------------------------------
// Local Decision Policy Seam (swap in a local LLM / Ollama ranker here)
// ---------------------------------------------------------------------------

/// Scores a session for "Next Up" priority.
///
/// Kept intentionally isolated so a local decision model (e.g. Ollama / Qwen
/// scoring terminal tails + user context) can replace or augment this heuristic.
fn rank_session(node: &OrbNode, child_count: usize, now: Instant) -> PriorityRank {
    let status = node.effective_status();
    let cooled = node.is_attended_cooled(now);

    let (tier_score, tier_note) = match status {
        EffectiveStatus::Waiting => {
            let wait_secs = node
                .waiting_since
                .map(|t| now.duration_since(t).as_secs_f32())
                .unwrap_or(0.0);
            let age_bonus = (wait_secs / 10.0).min(40.0);
            (
                100.0 + age_bonus,
                if node.simulated_waiting {
                    "sim-waiting"
                } else {
                    "waiting on you"
                },
            )
        }
        EffectiveStatus::Working => (45.0, "working"),
        EffectiveStatus::Done => (6.0, "idle"),
    };

    let mass_bonus = ((node.turn as f32) + 1.0).log2() * 2.4;
    let tree_bonus = (child_count as f32) * 4.5;
    let agent_bonus = if node.agent.as_ref() == "claude-code" {
        3.0
    } else {
        0.0
    };
    let cooldown_penalty = if cooled { -80.0 } else { 0.0 };

    let score = tier_score + mass_bonus + tree_bonus + agent_bonus + cooldown_penalty;

    let mut parts = vec![tier_note.to_string()];
    if child_count > 0 {
        parts.push(format!("{child_count} sub-agents"));
    }
    if node.turn > 0 {
        parts.push(format!("{} turns", node.turn));
    }
    if cooled {
        parts.push("attended".to_string());
    }

    PriorityRank {
        score,
        reason: parts.join(" · ").into(),
    }
}

// ---------------------------------------------------------------------------
// Fovea View State & Physics Loop
// ---------------------------------------------------------------------------

struct FoveaApp {
    nodes: Vec<OrbNode>,
    machines_summary: SharedString,
    focused_addr: Option<String>,
    focused_screen: SharedString,
    loading_screen: bool,
    hovered_addr: Option<String>,
    cursor_pos: Point<Pixels>,
    viewport: Size<Pixels>,
    last_frame: Instant,
    elapsed: f32,
    focus_reveal: f32,
    focus_handle: FocusHandle,
    poll_error: Option<SharedString>,
}

impl FoveaApp {
    fn new(cx: &mut Context<Self>) -> Self {
        let mut app = Self {
            nodes: Vec::new(),
            machines_summary: "connecting to herdr…".into(),
            focused_addr: None,
            focused_screen: "Connecting to live `hc ls` fleet…".into(),
            loading_screen: false,
            hovered_addr: None,
            cursor_pos: point(px(0.0), px(0.0)),
            viewport: size(px(1280.0), px(820.0)),
            last_frame: Instant::now(),
            elapsed: 0.0,
            focus_reveal: 1.0,
            focus_handle: cx.focus_handle(),
            poll_error: None,
        };

        app.start_fleet_poller(cx);
        app
    }

    fn start_fleet_poller(&mut self, cx: &mut Context<Self>) {
        cx.spawn(async move |this, cx| {
            loop {
                let result = cx
                    .background_executor()
                    .spawn(async { fetch_hc_ls() })
                    .await;

                let ok = this
                    .update(cx, |app, cx| {
                        match result {
                            Ok(output) => {
                                app.poll_error = None;
                                app.merge_fleet(output, cx);
                            }
                            Err(err) => {
                                app.poll_error = Some(err.into());
                            }
                        }
                        cx.notify();
                    })
                    .is_ok();

                if !ok {
                    break;
                }

                cx.background_executor()
                    .timer(Duration::from_secs(3))
                    .await;
            }
        })
        .detach();
    }

    fn refresh_now(&mut self, cx: &mut Context<Self>) {
        cx.spawn(async move |this, cx| {
            let result = cx
                .background_executor()
                .spawn(async { fetch_hc_ls() })
                .await;
            let _ = this.update(cx, |app, cx| {
                if let Ok(output) = result {
                    app.poll_error = None;
                    app.merge_fleet(output, cx);
                }
                if let Some(addr) = app.focused_addr.clone() {
                    app.fetch_screen_for(addr, cx);
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn fetch_screen_for(&mut self, addr: String, cx: &mut Context<Self>) {
        self.loading_screen = true;
        cx.spawn(async move |this, cx| {
            let screen = cx
                .background_executor()
                .spawn({
                    let addr = addr.clone();
                    async move { fetch_hc_read(&addr) }
                })
                .await;

            let _ = this.update(cx, |app, cx| {
                if app.focused_addr.as_deref() == Some(addr.as_str()) {
                    app.loading_screen = false;
                    app.focused_screen = screen.into();
                    cx.notify();
                }
            });
        })
        .detach();
    }

    fn merge_fleet(&mut self, output: HcLsOutput, cx: &mut Context<Self>) {
        let now = Instant::now();
        let connected_names: Vec<&str> = output
            .machines
            .iter()
            .filter(|m| m.state == "connected")
            .map(|m| m.name.as_str())
            .collect();
        self.machines_summary = if connected_names.is_empty() {
            "local only".into()
        } else {
            format!("local + {}", connected_names.join(", ")).into()
        };

        let center = point(
            f32::from(self.viewport.width) * 0.5,
            f32::from(self.viewport.height) * 0.5,
        );

        let mut existing: HashMap<String, OrbNode> = self
            .nodes
            .drain(..)
            .map(|n| (n.address.clone(), n))
            .collect();

        let total = output.terminals.len().max(1);
        for (i, term) in output.terminals.into_iter().enumerate() {
            if let Some(mut node) = existing.remove(&term.address) {
                let was_waiting = node.effective_status() == EffectiveStatus::Waiting;
                node.raw_status = term.status;
                node.turn = term.turn;
                node.parent = term.parent;
                if let Some(name) = term.name.filter(|s| !s.is_empty()) {
                    node.label = name.into();
                }
                if let Some(w) = term.where_field {
                    node.workspace = w.into();
                }
                if let Some(cwd) = term.cwd {
                    node.cwd = cwd.into();
                }
                let is_waiting = node.effective_status() == EffectiveStatus::Waiting;
                if is_waiting && !was_waiting {
                    node.waiting_since = Some(now);
                } else if !is_waiting {
                    node.waiting_since = None;
                }
                self.nodes.push(node);
            } else {
                // Spawn newly arrived sessions near the outer rim
                let angle = (i as f32 / total as f32) * TAU;
                let r = (f32::from(self.viewport.height) * 0.44).max(280.0);
                let spawn_pos = point(center.x + angle.cos() * r, center.y + angle.sin() * r);
                self.nodes.push(OrbNode::from_terminal(term, spawn_pos));
            }
        }

        self.recompute_ranks_and_targets();

        // Pick an initial session for the Fovea on first load
        if self.focused_addr.is_none()
            && let Some(first_addr) = self
                .next_up_address()
                .or_else(|| self.nodes.first().map(|n| n.address.clone()))
        {
            self.focus_session(first_addr, cx);
        } else if let Some(addr) = self.focused_addr.clone() {
            if !self.nodes.iter().any(|n| n.address == addr) {
                self.focused_addr = None;
            } else {
                self.fetch_screen_for(addr, cx);
            }
        }
    }

    fn recompute_ranks_and_targets(&mut self) {
        let now = Instant::now();

        // Count direct children per parent address
        let mut child_counts: HashMap<String, usize> = HashMap::new();
        for node in &self.nodes {
            if let Some(parent) = &node.parent {
                *child_counts.entry(parent.clone()).or_insert(0) += 1;
            }
        }

        for node in &mut self.nodes {
            let children = child_counts.get(&node.address).copied().unwrap_or(0);
            node.rank = rank_session(node, children, now);
            node.target_radius = 6.5 + (node.turn as f32).sqrt().min(11.5);
        }

        let w = f32::from(self.viewport.width).max(700.0);
        let h = f32::from(self.viewport.height).max(520.0);
        let center = point(w * 0.5, h * 0.5);
        let fovea_r = self.fovea_radius();

        // Order peripheral nodes by descending priority score
        let mut peripheral: Vec<usize> = self
            .nodes
            .iter()
            .enumerate()
            .filter(|(_, n)| self.focused_addr.as_deref() != Some(n.address.as_str()))
            .map(|(i, _)| i)
            .collect();

        peripheral.sort_by(|&a, &b| {
            self.nodes[b]
                .rank
                .score
                .partial_cmp(&self.nodes[a].rank.score)
                .unwrap_or(std::cmp::Ordering::Equal)
                .then_with(|| self.nodes[a].address.cmp(&self.nodes[b].address))
        });

        let total_p = peripheral.len().max(1);
        let max_orbit = ((w.min(h) * 0.5) - 34.0).max(fovea_r + 80.0);

        for (rank_pos, &idx) in peripheral.iter().enumerate() {
            let node = &mut self.nodes[idx];
            node.order_index = rank_pos + 1;

            let status = node.effective_status();
            let cooled = node.is_attended_cooled(now);

            // Radial band encodes urgency & gravitational pull toward the Fovea
            let ring_r = if status == EffectiveStatus::Waiting {
                (fovea_r + 44.0 + (rank_pos as f32 * 5.0).min(24.0)).min(max_orbit)
            } else if status == EffectiveStatus::Working && !cooled {
                (fovea_r + 74.0 + ((rank_pos % 2) as f32) * 18.0).min(max_orbit)
            } else {
                let outer_span = (max_orbit - (fovea_r + 92.0)).max(24.0);
                let stagger = ((rank_pos * 37) % 100) as f32 / 100.0;
                (fovea_r + 92.0 + stagger * outer_span).min(max_orbit)
            };

            // #1 Next Up always anchors near 1:30 (-42 deg), others fan cleanly around
            let angle = -0.72 + (rank_pos as f32 / total_p as f32) * TAU;
            node.target = point(center.x + angle.cos() * ring_r, center.y + angle.sin() * ring_r);
        }

        // Focused node's orb glides right into the center of the Fovea
        if let Some(focused_addr) = self.focused_addr.as_deref()
            && let Some(focused_node) = self.nodes.iter_mut().find(|n| n.address == focused_addr)
        {
            focused_node.order_index = 0;
            focused_node.target = center;
            focused_node.target_radius = 12.0;
        }
    }

    fn fovea_radius(&self) -> f32 {
        let min_dim = f32::from(self.viewport.width)
            .min(f32::from(self.viewport.height))
            .max(520.0);
        (min_dim * 0.30).clamp(205.0, 260.0)
    }

    fn next_up_address(&self) -> Option<String> {
        self.nodes
            .iter()
            .filter(|n| self.focused_addr.as_deref() != Some(n.address.as_str()))
            .max_by(|a, b| {
                a.rank
                    .score
                    .partial_cmp(&b.rank.score)
                    .unwrap_or(std::cmp::Ordering::Equal)
            })
            .map(|n| n.address.clone())
    }

    fn focus_session(&mut self, addr: String, cx: &mut Context<Self>) {
        if self.focused_addr.as_deref() == Some(addr.as_str()) {
            return;
        }
        // Clear simulated waiting when you actually attend to it
        if let Some(node) = self.nodes.iter_mut().find(|n| n.address == addr) {
            node.simulated_waiting = false;
            node.waiting_since = None;
        }
        self.focused_addr = Some(addr.clone());
        self.focus_reveal = 0.15;
        self.focused_screen = format!("Reading {addr}…").into();
        self.recompute_ranks_and_targets();
        self.fetch_screen_for(addr, cx);
        cx.notify();
    }

    fn send_away_and_rotate_next(&mut self, cx: &mut Context<Self>) {
        let now = Instant::now();
        if let Some(cur_addr) = self.focused_addr.clone()
            && let Some(node) = self.nodes.iter_mut().find(|n| n.address == cur_addr)
        {
            node.simulated_waiting = false;
            node.waiting_since = None;
            node.attended_at = Some((now, node.turn, node.raw_status.clone()));
            // Give a gentle outward impulse as it leaves the Fovea
            let center = point(
                f32::from(self.viewport.width) * 0.5,
                f32::from(self.viewport.height) * 0.5,
            );
            let dx = node.target.x - center.x;
            let dy = node.target.y - center.y;
            node.vel = point(dx * 0.6, dy * 0.6);
        }

        self.recompute_ranks_and_targets();
        if let Some(next_addr) = self.next_up_address() {
            self.focus_session(next_addr, cx);
        } else {
            self.focused_addr = None;
            cx.notify();
        }
    }

    fn park_center(&mut self, cx: &mut Context<Self>) {
        self.focused_addr = None;
        self.recompute_ranks_and_targets();
        cx.notify();
    }

    fn simulate_waiting_event(&mut self, cx: &mut Context<Self>) {
        let now = Instant::now();
        // Prefer picking a non-focused claude-code session not already waiting
        let candidate_idx = self
            .nodes
            .iter()
            .enumerate()
            .filter(|(_, n)| {
                self.focused_addr.as_deref() != Some(n.address.as_str())
                    && n.effective_status() != EffectiveStatus::Waiting
            })
            .max_by_key(|(_, n)| {
                let agent_w = if n.agent.as_ref() == "claude-code" {
                    1_000_000
                } else {
                    0
                };
                agent_w + n.turn
            })
            .map(|(i, _)| i);

        if let Some(idx) = candidate_idx {
            let node = &mut self.nodes[idx];
            node.simulated_waiting = true;
            node.waiting_since = Some(now);
            node.attended_at = None;
            self.recompute_ranks_and_targets();
            cx.notify();
        }
    }

    fn step_physics(&mut self, dt: f32) -> bool {
        let stiffness = 115.0;
        let damping = 18.5;
        let mut moving = false;

        for node in &mut self.nodes {
            let dx = node.target.x - node.pos.x;
            let dy = node.target.y - node.pos.y;
            let ax = dx * stiffness - node.vel.x * damping;
            let ay = dy * stiffness - node.vel.y * damping;

            node.vel.x += ax * dt;
            node.vel.y += ay * dt;
            node.pos.x += node.vel.x * dt;
            node.pos.y += node.vel.y * dt;

            node.radius += (node.target_radius - node.radius) * (dt * 10.0).min(1.0);

            if dx.abs() > 0.35 || dy.abs() > 0.35 || node.vel.x.abs() > 0.4 || node.vel.y.abs() > 0.4
            {
                moving = true;
            }
            if node.effective_status() != EffectiveStatus::Done {
                moving = true;
            }
        }

        if self.focus_reveal < 0.999 {
            self.focus_reveal = (self.focus_reveal + (1.0 - self.focus_reveal) * (dt * 12.0)).min(1.0);
            moving = true;
        }

        moving
    }

    fn hit_test_orb(&self, cursor: Point<Pixels>) -> Option<String> {
        let cx = f32::from(cursor.x);
        let cy = f32::from(cursor.y);
        let mut best: Option<(f32, String)> = None;

        for node in &self.nodes {
            if self.focused_addr.as_deref() == Some(node.address.as_str()) {
                continue;
            }
            let dist = ((node.pos.x - cx).powi(2) + (node.pos.y - cy).powi(2)).sqrt();
            let hit_r = node.radius + 11.0;
            if dist <= hit_r && best.as_ref().is_none_or(|(d, _)| dist < *d) {
                best = Some((dist, node.address.clone()));
            }
        }

        best.map(|(_, addr)| addr)
    }

    // Actions
    fn on_rotate_next(&mut self, _: &RotateNext, _window: &mut Window, cx: &mut Context<Self>) {
        self.send_away_and_rotate_next(cx);
    }

    fn on_park_center(&mut self, _: &ParkCenter, _window: &mut Window, cx: &mut Context<Self>) {
        self.park_center(cx);
    }

    fn on_simulate_waiting(
        &mut self,
        _: &SimulateWaiting,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.simulate_waiting_event(cx);
    }

    fn on_refresh(&mut self, _: &RefreshFleet, _window: &mut Window, cx: &mut Context<Self>) {
        self.refresh_now(cx);
    }
}

impl Focusable for FoveaApp {
    fn focus_handle(&self, _cx: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl Render for FoveaApp {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let now = Instant::now();
        let dt = now.duration_since(self.last_frame).as_secs_f32().clamp(0.001, 0.05);
        self.last_frame = now;
        self.elapsed += dt;

        let new_viewport = window.viewport_size();
        if (f32::from(new_viewport.width) - f32::from(self.viewport.width)).abs() > 1.0
            || (f32::from(new_viewport.height) - f32::from(self.viewport.height)).abs() > 1.0
        {
            self.viewport = new_viewport;
            self.recompute_ranks_and_targets();
        }

        let keep_animating = self.step_physics(dt);
        if keep_animating {
            window.request_animation_frame();
        }

        let w = f32::from(self.viewport.width);
        let h = f32::from(self.viewport.height);
        let center = point(w * 0.5, h * 0.5);
        let fovea_r = self.fovea_radius();
        let elapsed = self.elapsed;

        let next_up_addr = self.next_up_address();
        let next_up_node = next_up_addr
            .as_deref()
            .and_then(|a| self.nodes.iter().find(|n| n.address == a))
            .cloned();
        let hovered_node = self
            .hovered_addr
            .as_deref()
            .and_then(|a| self.nodes.iter().find(|n| n.address == a))
            .cloned();
        let focused_node = self
            .focused_addr
            .as_deref()
            .and_then(|a| self.nodes.iter().find(|n| n.address == a))
            .cloned();

        let children_of_focused: Vec<(String, SharedString, EffectiveStatus)> = focused_node
            .as_ref()
            .map(|f| {
                self.nodes
                    .iter()
                    .filter(|n| n.parent.as_deref() == Some(f.address.as_str()))
                    .map(|n| (n.address.clone(), n.label.clone(), n.effective_status()))
                    .collect()
            })
            .unwrap_or_default();

        let waiting_count = self
            .nodes
            .iter()
            .filter(|n| n.effective_status() == EffectiveStatus::Waiting)
            .count();
        let working_count = self
            .nodes
            .iter()
            .filter(|n| n.effective_status() == EffectiveStatus::Working)
            .count();

        // Snapshot data for the GPU canvas layer
        let canvas_nodes: Vec<OrbNode> = self.nodes.clone();
        let pos_lookup: HashMap<String, Point<f32>> = canvas_nodes
            .iter()
            .map(|n| (n.address.clone(), n.pos))
            .collect();
        let focused_addr_copy = self.focused_addr.clone();
        let hovered_addr_copy = self.hovered_addr.clone();
        let next_up_copy = next_up_addr.clone();

        // Central Fovea box geometry
        let panel_w = (w * 0.45).clamp(470.0, 620.0);
        let panel_h = (h * 0.54).clamp(360.0, 460.0);
        let panel_left = center.x - panel_w * 0.5;
        let panel_top = center.y - panel_h * 0.5;

        div()
            .id("fovea-root")
            .key_context("Fovea")
            .track_focus(&self.focus_handle)
            .on_action(cx.listener(Self::on_rotate_next))
            .on_action(cx.listener(Self::on_park_center))
            .on_action(cx.listener(Self::on_simulate_waiting))
            .on_action(cx.listener(Self::on_refresh))
            .relative()
            .size_full()
            .bg(rgb(0x0b0e14))
            .text_color(rgb(0xcdd6f4))
            .overflow_hidden()
            .on_mouse_move(cx.listener(|this, ev: &MouseMoveEvent, _, cx| {
                this.cursor_pos = ev.position;
                let hit = this.hit_test_orb(ev.position);
                if hit != this.hovered_addr {
                    this.hovered_addr = hit;
                    cx.notify();
                }
            }))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, ev: &MouseDownEvent, _, cx| {
                    if let Some(addr) = this.hit_test_orb(ev.position) {
                        this.focus_session(addr, cx);
                    }
                }),
            )
            // Layer 1: Orbital rings, rim pressure arc, parent->child curves, peripheral orbs
            .child(
                canvas(
                    move |_, _, _| {},
                    move |_, _, window, _| {
                        // Concentric gravity rings
                        for (ring_r, alpha) in [
                            (fovea_r, 0.22),
                            (fovea_r + 52.0, 0.10),
                            (fovea_r + 120.0, 0.06),
                        ] {
                            let ring = circle_stroke_path(center, ring_r, 1.0, 72);
                            if let Ok(path) = ring {
                                window.paint_path(path, Hsla::from(rgb(0x45475a)).alpha(alpha));
                            }
                        }

                        // Foveal rim directional pressure arc pointing toward #1 Next Up
                        if let Some(next_addr) = next_up_copy.as_deref()
                            && let Some(next_node) =
                                canvas_nodes.iter().find(|n| n.address == next_addr)
                        {
                            let dx = next_node.pos.x - center.x;
                            let dy = next_node.pos.y - center.y;
                            let angle = dy.atan2(dx);
                            let arc_color = next_node.effective_status().color();
                            let pulse = 0.65 + 0.35 * (elapsed * 3.0).sin();
                            if let Ok(arc) = arc_stroke_path(
                                center,
                                fovea_r,
                                angle - 0.38,
                                angle + 0.38,
                                3.5,
                                24,
                            ) {
                                window.paint_path(arc, arc_color.alpha(0.75 * pulse));
                            }
                        }

                        // Parent -> Child Bezier bridges
                        for node in &canvas_nodes {
                            let Some(parent_addr) = node.parent.as_deref() else {
                                continue;
                            };
                            let Some(&p_pos) = pos_lookup.get(parent_addr) else {
                                continue;
                            };

                            let highlighted = hovered_addr_copy.as_deref()
                                == Some(node.address.as_str())
                                || hovered_addr_copy.as_deref() == Some(parent_addr)
                                || focused_addr_copy.as_deref() == Some(node.address.as_str())
                                || focused_addr_copy.as_deref() == Some(parent_addr);

                            let mid = point(
                                (p_pos.x + node.pos.x) * 0.5,
                                (p_pos.y + node.pos.y) * 0.5,
                            );
                            // Pull control point slightly inward for organic tree curvature
                            let ctrl = point(
                                mid.x + (center.x - mid.x) * 0.22,
                                mid.y + (center.y - mid.y) * 0.22,
                            );

                            let mut b = PathBuilder::stroke(px(if highlighted { 1.8 } else { 1.0 }));
                            b.move_to(point(px(p_pos.x), px(p_pos.y)));
                            b.curve_to(
                                point(px(node.pos.x), px(node.pos.y)),
                                point(px(ctrl.x), px(ctrl.y)),
                            );
                            if let Ok(path) = b.build() {
                                let base_color: Hsla = if highlighted {
                                    rgb(0x89b4fa).into()
                                } else {
                                    rgb(0x585b70).into()
                                };
                                window.paint_path(
                                    path,
                                    base_color.alpha(if highlighted { 0.8 } else { 0.35 }),
                                );
                            }
                        }

                        // Peripheral orbs
                        for node in &canvas_nodes {
                            if focused_addr_copy.as_deref() == Some(node.address.as_str()) {
                                continue;
                            }
                            let status = node.effective_status();
                            let is_hovered =
                                hovered_addr_copy.as_deref() == Some(node.address.as_str());
                            let is_next = next_up_copy.as_deref() == Some(node.address.as_str());
                            let is_remote = node.machine.as_ref() != "local";

                            let phase = elapsed * if status == EffectiveStatus::Waiting { 3.4 } else { 1.8 }
                                + (node.order_index as f32 * 0.7);
                            let breath = if status == EffectiveStatus::Done {
                                1.0
                            } else {
                                1.0 + 0.14 * phase.sin()
                            };

                            let r = node.radius * if is_hovered { 1.25 } else { 1.0 };
                            let color = status.color();

                            // Soft outer halo for waiting / working / next-up / hovered
                            if status != EffectiveStatus::Done || is_hovered || is_next {
                                if let Ok(halo) = circle_fill_path(node.pos, r * 1.9 * breath, 24) {
                                    let alpha = if is_hovered || is_next {
                                        0.24
                                    } else if status == EffectiveStatus::Waiting {
                                        0.22
                                    } else {
                                        0.10
                                    };
                                    window.paint_path(halo, color.alpha(alpha));
                                }
                            }

                            // Orb core
                            if let Ok(core) = circle_fill_path(node.pos, r, 24) {
                                let core_alpha = if status == EffectiveStatus::Done && !is_hovered {
                                    0.72
                                } else {
                                    0.95
                                };
                                window.paint_path(core, color.alpha(core_alpha));
                            }

                            // Crisp ring marker for #1 Next Up or remote macstudio nodes
                            if is_next || is_hovered || is_remote {
                                let ring_color: Hsla = if is_next {
                                    rgb(0xf9e2af).into()
                                } else if is_hovered {
                                    gpui::white()
                                } else {
                                    rgb(0xcba6f7).into()
                                };
                                if let Ok(ring) = circle_stroke_path(node.pos, r + 3.5, 1.3, 24) {
                                    window.paint_path(ring, ring_color.alpha(0.85));
                                }
                            }
                        }
                    },
                )
                .size_full(),
            )
            // Layer 2A: Top-left fleet HUD
            .child(
                div()
                    .absolute()
                    .top_4()
                    .left_4()
                    .px_3()
                    .py_2()
                    .rounded_lg()
                    .bg(rgb(0x131722))
                    .border_1()
                    .border_color(rgb(0x283044))
                    .flex()
                    .items_center()
                    .gap_3()
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .child(
                        div()
                            .text_sm()
                            .font_weight(gpui::FontWeight::BOLD)
                            .text_color(rgb(0x89b4fa))
                            .child("FOVEA"),
                    )
                    .child(
                        div()
                            .text_xs()
                            .text_color(rgb(0xa6adc8))
                            .child(format!(
                                "{} live · {} · {} waiting · {} working",
                                self.nodes.len(),
                                self.machines_summary,
                                waiting_count,
                                working_count
                            )),
                    ),
            )
            // Layer 2B: Top-right #1 Next Up chip
            .child(
                div()
                    .absolute()
                    .top_4()
                    .right_4()
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .child(match next_up_node {
                        Some(next) => {
                            let next_addr = next.address.clone();
                            let dot_color = next.effective_status().color();
                            div()
                                .id("next-up-chip")
                                .px_3()
                                .py_2()
                                .rounded_lg()
                                .bg(rgb(0x131722))
                                .border_1()
                                .border_color(rgb(0x283044))
                                .cursor_pointer()
                                .hover(|s| s.border_color(rgb(0x89b4fa)))
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.focus_session(next_addr.clone(), cx);
                                }))
                                .flex()
                                .items_center()
                                .gap_2()
                                .child(div().size_2().rounded_full().bg(dot_color))
                                .child(
                                    div()
                                        .text_xs()
                                        .text_color(rgb(0x9399b2))
                                        .child("Next Up:"),
                                )
                                .child(
                                    div()
                                        .text_xs()
                                        .font_weight(gpui::FontWeight::SEMIBOLD)
                                        .text_color(rgb(0xcdd6f4))
                                        .child(format!("{} ({})", next.label, next.address)),
                                )
                                .child(
                                    div()
                                        .text_xs()
                                        .text_color(rgb(0x89b4fa))
                                        .child("Tab →"),
                                )
                                .into_any_element()
                        }
                        None => div().into_any_element(),
                    }),
            )
            // Layer 2C: Hover Tooltip Pill near hovered peripheral orb
            .when_some(hovered_node, |root, node| {
                let tx = (node.pos.x + 16.0).min((w - 280.0).max(16.0));
                let ty = (node.pos.y - 24.0).clamp(56.0, (h - 90.0).max(60.0));
                root.child(
                    div()
                        .absolute()
                        .left(px(tx))
                        .top(px(ty))
                        .w(px(260.0))
                        .px_3()
                        .py_2()
                        .rounded_md()
                        .bg(rgb(0x181c28))
                        .border_1()
                        .border_color(node.effective_status().color())
                        .shadow_lg()
                        .flex()
                        .flex_col()
                        .gap_0p5()
                        .child(
                            div()
                                .flex()
                                .justify_between()
                                .text_xs()
                                .font_weight(gpui::FontWeight::BOLD)
                                .child(
                                    div()
                                        .text_color(rgb(0xcdd6f4))
                                        .child(format!("{} · {}", node.label, node.address)),
                                )
                                .child(
                                    div()
                                        .text_color(node.effective_status().color())
                                        .child(format!("#{}", node.order_index)),
                                ),
                        )
                        .child(
                            div()
                                .text_xs()
                                .text_color(rgb(0xa6adc8))
                                .child(format!("{} · {}", node.agent, node.workspace)),
                        )
                        .child(
                            div()
                                .text_xs()
                                .text_color(rgb(0x7f849c))
                                .child(node.rank.reason),
                        ),
                )
            })
            // Layer 2D: Dead-Still Central Fovea Work Surface
            .child(
                div()
                    .absolute()
                    .left(px(panel_left))
                    .top(px(panel_top))
                    .w(px(panel_w))
                    .h(px(panel_h))
                    .rounded_xl()
                    .bg(rgb(0x131722))
                    .border_1()
                    .border_color(match focused_node.as_ref() {
                        Some(n) => n.effective_status().color().alpha(0.55),
                        None => rgb(0x283044).into(),
                    })
                    .shadow_lg()
                    .opacity(self.focus_reveal)
                    .overflow_hidden()
                    .flex()
                    .flex_col()
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .on_mouse_move(|_, _, cx| cx.stop_propagation())
                    .child(match focused_node {
                        Some(node) => self.render_focused_panel(
                            node,
                            children_of_focused,
                            cx,
                        ),
                        None => self.render_clear_panel(cx),
                    }),
            )
            // Layer 2E: Bottom-center control legend
            .child(
                div()
                    .absolute()
                    .bottom_3()
                    .left(px((w * 0.5 - 260.0).max(16.0)))
                    .w(px(520.0))
                    .flex()
                    .justify_center()
                    .child(
                        div()
                            .px_3()
                            .py_1()
                            .rounded_full()
                            .bg(rgb(0x131722))
                            .border_1()
                            .border_color(rgb(0x283044))
                            .text_xs()
                            .text_color(rgb(0x7f849c))
                            .child(
                                "Click orb: pull into Fovea  ·  Tab/Space: send away → next  ·  W: sim waiting  ·  Esc: park  ·  R: refresh",
                            ),
                    ),
            )
    }
}

impl FoveaApp {
    fn render_focused_panel(
        &self,
        node: OrbNode,
        children: Vec<(String, SharedString, EffectiveStatus)>,
        cx: &mut Context<Self>,
    ) -> gpui::AnyElement {
        let status = node.effective_status();
        let parent_addr = node.parent.clone();
        let has_lineage = parent_addr.is_some() || !children.is_empty();

        div()
            .size_full()
            .flex()
            .flex_col()
            // Panel Header
            .child(
                div()
                    .px_4()
                    .py_3()
                    .bg(rgb(0x181c28))
                    .border_b_1()
                    .border_color(rgb(0x283044))
                    .flex()
                    .justify_between()
                    .items_center()
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_2()
                            .child(div().size_2p5().rounded_full().bg(status.color()))
                            .child(
                                div()
                                    .text_base()
                                    .font_weight(gpui::FontWeight::BOLD)
                                    .text_color(rgb(0xcdd6f4))
                                    .child(node.label.clone()),
                            )
                            .child(
                                div()
                                    .px_1p5()
                                    .py_0p5()
                                    .rounded_sm()
                                    .bg(rgb(0x242938))
                                    .text_xs()
                                    .text_color(rgb(0x89b4fa))
                                    .child(node.address.clone()),
                            )
                            .when(node.machine.as_ref() != "local", |el| {
                                el.child(
                                    div()
                                        .px_1p5()
                                        .py_0p5()
                                        .rounded_sm()
                                        .bg(rgb(0x2e2340))
                                        .text_xs()
                                        .text_color(rgb(0xcba6f7))
                                        .child(node.machine.clone()),
                                )
                            }),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_2()
                            .child(
                                div()
                                    .text_xs()
                                    .text_color(rgb(0xa6adc8))
                                    .child(format!("{} · {} turns", node.agent, node.turn)),
                            )
                            .child(
                                div()
                                    .px_2()
                                    .py_0p5()
                                    .rounded_full()
                                    .bg(status.color().alpha(0.18))
                                    .text_xs()
                                    .font_weight(gpui::FontWeight::SEMIBOLD)
                                    .text_color(status.color())
                                    .child(status.label()),
                            ),
                    ),
            )
            // Priority rationale + cwd subheader
            .child(
                div()
                    .px_4()
                    .py_1p5()
                    .bg(rgb(0x151924))
                    .border_b_1()
                    .border_color(rgb(0x23293a))
                    .flex()
                    .justify_between()
                    .items_center()
                    .text_xs()
                    .child(
                        div()
                            .text_color(rgb(0x7f849c))
                            .child(node.cwd.clone()),
                    )
                    .child(
                        div()
                            .text_color(rgb(0xf9e2af))
                            .child(node.rank.reason.clone()),
                    ),
            )
            // Optional Parent / Child tree lineage bar
            .when(has_lineage, |el| {
                let mut lineage_row = div()
                    .px_4()
                    .py_1p5()
                    .bg(rgb(0x141822))
                    .border_b_1()
                    .border_color(rgb(0x23293a))
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .gap_1p5();
                if let Some(p_addr) = parent_addr {
                    lineage_row = lineage_row.child(lineage_chip(
                        format!("↑ parent: {p_addr}"),
                        p_addr,
                        rgb(0x89b4fa).into(),
                        cx,
                    ));
                }
                for (c_addr, c_label, c_status) in children {
                    lineage_row = lineage_row.child(lineage_chip(
                        format!("↳ {c_label}"),
                        c_addr,
                        c_status.color(),
                        cx,
                    ));
                }
                el.child(lineage_row)
            })
            // Crisp live `hc read` viewport
            .child(
                div()
                    .id("fovea-screen-scroll")
                    .flex_1()
                    .overflow_y_scroll()
                    .p_3()
                    .bg(rgb(0x0d1017))
                    .font_family("monospace")
                    .text_xs()
                    .line_height(px(16.0))
                    .text_color(rgb(0xcdd6f4))
                    .child(if self.loading_screen {
                        SharedString::from("Reading terminal buffer…")
                    } else {
                        self.focused_screen.clone()
                    }),
            )
            // Bottom Action Bar
            .child(
                div()
                    .px_4()
                    .py_2p5()
                    .bg(rgb(0x181c28))
                    .border_t_1()
                    .border_color(rgb(0x283044))
                    .flex()
                    .justify_between()
                    .items_center()
                    .child(
                        div()
                            .flex()
                            .gap_2()
                            .child(fovea_btn(
                                "btn-sim-wait",
                                "Sim Waiting (W)",
                                false,
                                cx.listener(|this, _, _, cx| this.simulate_waiting_event(cx)),
                            ))
                            .child(fovea_btn(
                                "btn-refresh",
                                "Refresh (R)",
                                false,
                                cx.listener(|this, _, _, cx| this.refresh_now(cx)),
                            )),
                    )
                    .child(
                        div()
                            .flex()
                            .gap_2()
                            .child(fovea_btn(
                                "btn-park",
                                "Park (Esc)",
                                false,
                                cx.listener(|this, _, _, cx| this.park_center(cx)),
                            ))
                            .child(fovea_btn(
                                "btn-send-next",
                                "Send Away → Next (Tab)",
                                true,
                                cx.listener(|this, _, _, cx| this.send_away_and_rotate_next(cx)),
                            )),
                    ),
            )
            .into_any_element()
    }

    fn render_clear_panel(&self, cx: &mut Context<Self>) -> gpui::AnyElement {
        div()
            .size_full()
            .p_6()
            .flex()
            .flex_col()
            .justify_center()
            .items_center()
            .gap_4()
            .child(
                div()
                    .text_xl()
                    .font_weight(gpui::FontWeight::BOLD)
                    .text_color(rgb(0x89b4fa))
                    .child("Fovea Clear"),
            )
            .child(
                div()
                    .text_sm()
                    .text_color(rgb(0xa6adc8))
                    .child("Your focus zone is open. Click any orbiting session or pull #1 Next Up."),
            )
            .when_some(self.poll_error.clone(), |el, err| {
                el.child(
                    div()
                        .text_xs()
                        .text_color(rgb(0xf38ba8))
                        .child(format!("hc ls error: {err}")),
                )
            })
            .child(
                div()
                    .flex()
                    .gap_2()
                    .child(fovea_btn(
                        "clear-pull-next",
                        "Pull #1 Next Up (Tab)",
                        true,
                        cx.listener(|this, _, _, cx| this.send_away_and_rotate_next(cx)),
                    ))
                    .child(fovea_btn(
                        "clear-sim-wait",
                        "Simulate Waiting (W)",
                        false,
                        cx.listener(|this, _, _, cx| this.simulate_waiting_event(cx)),
                    )),
            )
            .into_any_element()
    }
}

// ---------------------------------------------------------------------------
// UI Helpers & Geometry Builders
// ---------------------------------------------------------------------------

fn lineage_chip(
    label: String,
    target_addr: String,
    accent: Hsla,
    cx: &mut Context<FoveaApp>,
) -> impl IntoElement {
    div()
        .id(SharedString::from(format!("lineage-{target_addr}")))
        .px_2()
        .py_0p5()
        .rounded_sm()
        .bg(rgb(0x1f2536))
        .border_1()
        .border_color(accent.alpha(0.45))
        .text_xs()
        .text_color(accent)
        .cursor_pointer()
        .hover(|s| s.bg(rgb(0x2a3147)))
        .on_click(cx.listener(move |this, _, _, cx| {
            this.focus_session(target_addr.clone(), cx);
        }))
        .child(label)
}

fn fovea_btn(
    id: &'static str,
    label: &'static str,
    primary: bool,
    on_click: impl Fn(&gpui::ClickEvent, &mut Window, &mut App) + 'static,
) -> impl IntoElement {
    div()
        .id(id)
        .px_3()
        .py_1p5()
        .rounded_md()
        .cursor_pointer()
        .text_xs()
        .font_weight(if primary {
            gpui::FontWeight::SEMIBOLD
        } else {
            gpui::FontWeight::NORMAL
        })
        .bg(if primary {
            rgb(0x89b4fa)
        } else {
            rgb(0x242938)
        })
        .text_color(if primary {
            rgb(0x0b0e14)
        } else {
            rgb(0xcdd6f4)
        })
        .hover(|s| {
            s.bg(if primary {
                rgb(0xb4befe)
            } else {
                rgb(0x31374a)
            })
        })
        .on_click(on_click)
        .child(label)
}

fn circle_fill_path(center: Point<f32>, radius: f32, segments: usize) -> gpui::Result<gpui::Path> {
    let pts: Vec<Point<Pixels>> = (0..segments)
        .map(|i| {
            let a = (i as f32 / segments as f32) * TAU;
            point(px(center.x + a.cos() * radius), px(center.y + a.sin() * radius))
        })
        .collect();
    let mut b = PathBuilder::fill();
    b.add_polygon(&pts, true);
    b.build()
}

fn circle_stroke_path(
    center: Point<f32>,
    radius: f32,
    width: f32,
    segments: usize,
) -> gpui::Result<gpui::Path> {
    let pts: Vec<Point<Pixels>> = (0..segments)
        .map(|i| {
            let a = (i as f32 / segments as f32) * TAU;
            point(px(center.x + a.cos() * radius), px(center.y + a.sin() * radius))
        })
        .collect();
    let mut b = PathBuilder::stroke(px(width));
    b.add_polygon(&pts, true);
    b.build()
}

fn arc_stroke_path(
    center: Point<f32>,
    radius: f32,
    start_angle: f32,
    end_angle: f32,
    width: f32,
    segments: usize,
) -> gpui::Result<gpui::Path> {
    let mut b = PathBuilder::stroke(px(width));
    for i in 0..=segments {
        let t = i as f32 / segments as f32;
        let a = start_angle + (end_angle - start_angle) * t;
        let p = point(px(center.x + a.cos() * radius), px(center.y + a.sin() * radius));
        if i == 0 {
            b.move_to(p);
        } else {
            b.line_to(p);
        }
    }
    b.build()
}

// ---------------------------------------------------------------------------
// Subprocess Calls to `hc`
// ---------------------------------------------------------------------------

fn fetch_hc_ls() -> Result<HcLsOutput, String> {
    let out = Command::new("hc")
        .arg("ls")
        .output()
        .map_err(|e| format!("failed to run `hc ls`: {e}"))?;
    if !out.status.success() {
        let err = String::from_utf8_lossy(&out.stderr);
        return Err(format!("`hc ls` exited {}: {}", out.status, err.trim()));
    }
    serde_json::from_slice(&out.stdout).map_err(|e| format!("invalid `hc ls` JSON: {e}"))
}

fn fetch_hc_read(addr: &str) -> String {
    let Ok(out) = Command::new("hc").args(["read", addr]).output() else {
        return format!("Unable to run `hc read {addr}`.");
    };
    if !out.status.success() {
        return format!(
            "`hc read {addr}` failed: {}",
            String::from_utf8_lossy(&out.stderr).trim()
        );
    }
    let clean = strip_ansi(&String::from_utf8_lossy(&out.stdout));
    let mut lines: Vec<&str> = clean.lines().collect();
    while lines.last().is_some_and(|l| l.trim().is_empty()) {
        lines.pop();
    }
    let start = lines.len().saturating_sub(36);
    if lines[start..].is_empty() {
        "(empty terminal buffer)".to_string()
    } else {
        lines[start..].join("\n")
    }
}

fn strip_ansi(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let mut chars = input.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '\x1b' {
            if chars.peek() == Some(&'[') {
                chars.next();
                for nc in chars.by_ref() {
                    if ('@'..='~').contains(&nc) {
                        break;
                    }
                }
            } else if chars.peek() == Some(&']') {
                chars.next();
                while let Some(nc) = chars.next() {
                    if nc == '\x07' || (nc == '\x1b' && chars.peek() == Some(&'\\')) {
                        if nc == '\x1b' {
                            chars.next();
                        }
                        break;
                    }
                }
            }
        } else if c != '\r' {
            out.push(c);
        }
    }
    out
}

fn main() {
    application()
        .with_quit_mode(QuitMode::LastWindowClosed)
        .run(|cx: &mut App| {
            cx.bind_keys([
                KeyBinding::new("tab", RotateNext, Some("Fovea")),
                KeyBinding::new("space", RotateNext, Some("Fovea")),
                KeyBinding::new("escape", ParkCenter, Some("Fovea")),
                KeyBinding::new("w", SimulateWaiting, Some("Fovea")),
                KeyBinding::new("r", RefreshFleet, Some("Fovea")),
            ]);

            let bounds = Bounds::centered(None, size(px(1280.0), px(820.0)), cx);
            cx.open_window(
                WindowOptions {
                    window_bounds: Some(WindowBounds::Windowed(bounds)),
                    ..Default::default()
                },
                |window, cx| {
                    let view = cx.new(FoveaApp::new);
                    view.focus_handle(cx).focus(window, cx);
                    view
                },
            )
            .detach_and_log_err(cx);
            cx.activate(true);
        });
}

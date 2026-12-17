use std::{
    collections::{HashMap, HashSet},
    time::{Duration, Instant},
};

use gpui::{Hsla, Point, Rgba, SharedString, point, rgb};

use crate::{
    chrome_bridge::{ChromeTab, truncate_chars, url_host},
    herdr::HcTerminal,
};

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum EffectiveStatus {
    Waiting,
    Working,
    Done,
}

impl EffectiveStatus {
    pub(crate) fn label(self) -> &'static str {
        match self {
            Self::Waiting => "waiting",
            Self::Working => "working",
            Self::Done => "done",
        }
    }

    pub(crate) fn color(self) -> Hsla {
        match self {
            Self::Waiting => rgb(0xfab387).into(),
            Self::Working => rgb(0x74c7ec).into(),
            Self::Done => rgb(0x7f849c).into(),
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum FocusMode {
    DeepFocus,
    Flow,
    PollStack,
}

impl FocusMode {
    pub(crate) const ALL: [Self; 3] = [Self::DeepFocus, Self::Flow, Self::PollStack];

    pub(crate) fn threshold(self) -> f32 {
        match self {
            Self::DeepFocus => 0.90,
            Self::Flow => 0.65,
            Self::PollStack => 0.25,
        }
    }

    pub(crate) fn short_label(self) -> &'static str {
        match self {
            Self::DeepFocus => "Alt+1: Deep 0.90",
            Self::Flow => "Alt+2: Flow 0.65",
            Self::PollStack => "Alt+3: Poll 0.25",
        }
    }

    pub(crate) fn accent(self) -> Hsla {
        match self {
            Self::DeepFocus => rgb(0xfab387).into(),
            Self::Flow => rgb(0x89b4fa).into(),
            Self::PollStack => rgb(0xa6e3a1).into(),
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum ResizeEdge {
    Left,
    Right,
    Top,
    Bottom,
    BottomRight,
    BottomLeft,
}

#[derive(Clone, Debug)]
pub(crate) struct PriorityRank {
    pub(crate) urgency: f32,
    pub(crate) score: f32,
    pub(crate) reason: SharedString,
}

// ---------------------------------------------------------------------------
// 3D Geometry & Projection
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, Debug)]
pub(crate) struct Vec3 {
    pub(crate) x: f32,
    pub(crate) y: f32,
    pub(crate) z: f32,
}

impl Vec3 {
    pub(crate) const fn new(x: f32, y: f32, z: f32) -> Self {
        Self { x, y, z }
    }
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct Camera {
    pub(crate) y: f32,
    pub(crate) z: f32,
    pub(crate) focal: f32,
    pub(crate) horizon_y: f32,
    pub(crate) viewport_w: f32,
}

pub(crate) const RING_CENTER_Z: f32 = 1080.0;

pub(crate) fn wrap_angle(mut a: f32) -> f32 {
    let pi = std::f32::consts::PI;
    let tau = std::f32::consts::TAU;
    while a > pi {
        a -= tau;
    }
    while a < -pi {
        a += tau;
    }
    a
}

pub(crate) fn wrap_angle_diff(d: f32) -> f32 {
    wrap_angle(d)
}

impl Camera {
    pub(crate) fn for_viewport(w: f32, h: f32) -> Self {
        Self {
            y: 235.0,
            z: -260.0,
            focal: w * 0.72,
            horizon_y: h * 0.43,
            viewport_w: w,
        }
    }

    pub(crate) fn project(&self, p: Vec3) -> Option<Point<f32>> {
        let dz = p.z - self.z;
        if dz <= 30.0 {
            return None;
        }
        let scale = self.focal / dz;
        Some(point(
            self.viewport_w * 0.5 + p.x * scale,
            self.horizon_y - (p.y - self.y) * scale,
        ))
    }

    pub(crate) fn world_pos_on_cylinder(theta: f32, radius: f32, y_center: f32) -> Vec3 {
        Vec3::new(
            radius * theta.sin(),
            y_center,
            RING_CENTER_Z - radius * theta.cos(),
        )
    }
}

/// Returns `[TL, TR, BR, BL]` in 3D space for a rectangular window arranged on the
/// 360-degree circular ring centered at `(0, 0, RING_CENTER_Z)`, angled toward the viewer.
pub(crate) fn cylinder_plane_corners(
    theta: f32,
    radius: f32,
    y_center: f32,
    plane_w: f32,
    plane_h: f32,
) -> [Vec3; 4] {
    let cx = radius * theta.sin();
    let cz = RING_CENTER_Z - radius * theta.cos();

    // Face back toward camera position (0, *, -260)
    let vz = cz + 260.0;
    let vx = cx;
    let len = (vx * vx + vz * vz).sqrt().max(1.0);
    let ux = vz / len;
    let uz = -vx / len;

    let hw = plane_w * 0.5;
    let hh = plane_h * 0.5;

    [
        Vec3::new(cx - ux * hw, y_center + hh, cz - uz * hw),
        Vec3::new(cx + ux * hw, y_center + hh, cz + uz * hw),
        Vec3::new(cx + ux * hw, y_center - hh, cz + uz * hw),
        Vec3::new(cx - ux * hw, y_center - hh, cz - uz * hw),
    ]
}

pub(crate) fn lerp_f32(a: f32, b: f32, t: f32) -> f32 {
    a + (b - a) * t
}

pub(crate) fn lerp_pt(a: Point<f32>, b: Point<f32>, t: f32) -> Point<f32> {
    point(lerp_f32(a.x, b.x, t), lerp_f32(a.y, b.y, t))
}

pub(crate) fn bilerp_quad(q: &[Point<f32>; 4], u: f32, v: f32) -> Point<f32> {
    let top = lerp_pt(q[0], q[1], u);
    let bot = lerp_pt(q[3], q[2], u);
    lerp_pt(top, bot, v)
}

pub(crate) fn point_in_quad(p: Point<f32>, q: &[Point<f32>; 4]) -> bool {
    let mut sign = 0.0_f32;
    for i in 0..4 {
        let a = q[i];
        let b = q[(i + 1) % 4];
        let cross = (b.x - a.x) * (p.y - a.y) - (b.y - a.y) * (p.x - a.x);
        if cross.abs() > 0.001 {
            if sign == 0.0 {
                sign = cross;
            } else if sign * cross < 0.0 {
                return false;
            }
        }
    }
    sign != 0.0
}

// ---------------------------------------------------------------------------
// Carousel Node & Local Decision Ranker
// ---------------------------------------------------------------------------

#[derive(Clone, Debug)]
pub(crate) enum NodeOrigin {
    Herdr,
    Chrome(ChromeTab),
}

#[derive(Clone)]
pub(crate) struct CarouselNode {
    pub(crate) address: String,
    pub(crate) origin: NodeOrigin,
    pub(crate) label: SharedString,
    pub(crate) agent: SharedString,
    pub(crate) workspace: SharedString,
    pub(crate) cwd: SharedString,
    pub(crate) machine: SharedString,
    pub(crate) parent: Option<String>,
    pub(crate) raw_status: Option<String>,
    pub(crate) turn: u64,
    pub(crate) labels: HashMap<String, String>,

    // Attention & dismissal state
    pub(crate) simulated_waiting: bool,
    pub(crate) waiting_since: Option<Instant>,
    pub(crate) dismissed_at: Option<(Instant, u64, Option<String>)>,

    // Cylindrical spring state
    pub(crate) theta: f32,
    pub(crate) theta_vel: f32,
    pub(crate) target_theta: f32,
    pub(crate) rest_theta: f32,

    pub(crate) radius: f32,
    pub(crate) radius_vel: f32,
    pub(crate) target_radius: f32,
    pub(crate) rest_radius: f32,

    pub(crate) elev_y: f32,
    pub(crate) elev_vel: f32,
    pub(crate) target_elev_y: f32,
    pub(crate) rest_elev_y: f32,

    pub(crate) opacity: f32,
    pub(crate) target_opacity: f32,

    // Computed each frame for rendering + hit testing
    pub(crate) rank: PriorityRank,
    pub(crate) queue_pos: Option<usize>, // 1 = #1 Next on viewer left
    pub(crate) is_dismissed_side: bool,
    pub(crate) rendered_quad: [Point<f32>; 4],
    pub(crate) base_quad: [Point<f32>; 4],
    pub(crate) overview_quad: [Point<f32>; 4],
    pub(crate) depth_z: f32,
}

impl CarouselNode {
    pub(crate) fn from_terminal(term: HcTerminal, theta: f32, radius: f32) -> Self {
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
            origin: NodeOrigin::Herdr,
            label,
            agent: term.agent.unwrap_or_else(|| "shell".to_string()).into(),
            workspace: term.where_field.unwrap_or_else(|| "—".to_string()).into(),
            cwd: term.cwd.unwrap_or_else(|| "—".to_string()).into(),
            machine,
            parent: term.parent,
            raw_status: term.status,
            turn: term.turn,
            labels: term.labels,
            simulated_waiting: false,
            waiting_since,
            dismissed_at: None,
            theta,
            theta_vel: 0.0,
            target_theta: theta,
            rest_theta: theta,
            radius,
            radius_vel: 0.0,
            target_radius: radius,
            rest_radius: radius,
            elev_y: 130.0,
            elev_vel: 0.0,
            target_elev_y: 130.0,
            rest_elev_y: 130.0,
            opacity: 0.3,
            target_opacity: 0.3,
            rank: PriorityRank {
                urgency: 0.2,
                score: 0.0,
                reason: "".into(),
            },
            queue_pos: None,
            is_dismissed_side: false,
            rendered_quad: [point(0.0, 0.0); 4],
            base_quad: [point(0.0, 0.0); 4],
            overview_quad: [point(0.0, 0.0); 4],
            depth_z: radius,
        }
    }

    pub(crate) fn from_chrome_tab(tab: ChromeTab, theta: f32, radius: f32) -> Self {
        let host = url_host(&tab.url);
        let raw_title = if tab.title.is_empty() {
            tab.url.clone()
        } else {
            tab.title.clone()
        };
        let label: SharedString = truncate_chars(&raw_title, 34).into();
        let address = format!("tab:{}", tab.id);

        Self {
            address,
            origin: NodeOrigin::Chrome(tab.clone()),
            label,
            agent: "chrome-tab".into(),
            workspace: host.into(),
            cwd: tab.url.into(),
            machine: "chrome".into(),
            parent: None,
            raw_status: None,
            turn: 0,
            labels: HashMap::new(),
            simulated_waiting: false,
            waiting_since: None,
            dismissed_at: None,
            theta,
            theta_vel: 0.0,
            target_theta: theta,
            rest_theta: theta,
            radius,
            radius_vel: 0.0,
            target_radius: radius,
            rest_radius: radius,
            elev_y: 130.0,
            elev_vel: 0.0,
            target_elev_y: 130.0,
            rest_elev_y: 130.0,
            opacity: 0.38,
            target_opacity: 0.38,
            rank: PriorityRank {
                urgency: 0.32,
                score: 18.0,
                reason: "open tab".into(),
            },
            queue_pos: None,
            is_dismissed_side: false,
            rendered_quad: [point(0.0, 0.0); 4],
            base_quad: [point(0.0, 0.0); 4],
            overview_quad: [point(0.0, 0.0); 4],
            depth_z: radius,
        }
    }

    pub(crate) fn is_chrome(&self) -> bool {
        matches!(self.origin, NodeOrigin::Chrome(_))
    }

    pub(crate) fn accent_color(&self) -> Hsla {
        match self.origin {
            NodeOrigin::Chrome(_) => rgb(0x94e2d5).into(),
            NodeOrigin::Herdr => self.effective_status().color(),
        }
    }

    pub(crate) fn kind_badge(&self) -> (&'static str, Rgba) {
        if self.is_chrome() {
            return ("CHROME", rgb(0x89b4fa));
        }
        let a = self.agent.to_lowercase();
        if a.contains("claude") {
            ("CLAUDE", rgb(0xe5c07b))
        } else if a.contains("antigravity") || a.contains("agy") {
            ("AGY", rgb(0x56b6c2))
        } else if a.contains("codex") {
            ("CODEX", rgb(0x98c379))
        } else if a == "zsh" || a.contains("zsh") {
            ("ZSH", rgb(0xc678dd))
        } else if a == "fish" {
            ("FISH", rgb(0x94e2d5))
        } else if a == "nu" {
            ("NU", rgb(0x94e2d5))
        } else if a.contains("python") {
            ("PYTHON", rgb(0x98c379))
        } else if a.contains("vim") {
            ("VIM", rgb(0xa6e3a1))
        } else if a.contains("bash") || a == "shell" {
            ("BASH", rgb(0x9aa5be))
        } else {
            ("PROC", rgb(0x9aa5be))
        }
    }

    pub(crate) fn effective_status(&self) -> EffectiveStatus {
        if self.simulated_waiting || is_waiting_str(self.raw_status.as_deref()) {
            EffectiveStatus::Waiting
        } else if matches!(self.raw_status.as_deref(), Some("working" | "running")) {
            EffectiveStatus::Working
        } else {
            EffectiveStatus::Done
        }
    }

    pub(crate) fn is_recently_dismissed(&self, now: Instant) -> bool {
        let Some((at, prev_turn, ref prev_status)) = self.dismissed_at else {
            return false;
        };
        !self.simulated_waiting
            && self.turn == prev_turn
            && self.raw_status == *prev_status
            && now.duration_since(at) < Duration::from_secs(240)
    }
}

pub(crate) fn is_waiting_str(status: Option<&str>) -> bool {
    matches!(status, Some("waiting" | "blocked" | "needs_input"))
}

/// Local decision-model seam: scores both `urgency` (`0.0..=1.0`, matching
/// `attention-watch` anchors) and carousel `score` for ordering the left queue.
///
/// Later, an attention curator agent can also return `related_ids` here so
/// sibling/linked tiles pull adjacent to the active Fovea window.
pub(crate) fn rank_session(node: &CarouselNode, child_count: usize, now: Instant) -> PriorityRank {
    let status = node.effective_status();
    let dismissed = node.is_recently_dismissed(now);

    let (base_urgency, tier_score, tier_label) = match status {
        EffectiveStatus::Waiting => {
            let wait_secs = node
                .waiting_since
                .map(|t| now.duration_since(t).as_secs_f32())
                .unwrap_or(0.0);
            let urg = if node.simulated_waiting {
                0.95
            } else {
                (0.72 + (wait_secs / 600.0).min(0.20)).min(0.96)
            };
            (
                urg,
                110.0 + (wait_secs / 8.0).min(45.0),
                if node.simulated_waiting {
                    "sim-waiting"
                } else {
                    "needs attention"
                },
            )
        }
        EffectiveStatus::Working => (0.45, 48.0, "working quietly"),
        EffectiveStatus::Done => (0.20, 8.0, "idle"),
    };

    let mass_bonus = ((node.turn as f32) + 1.0).log2() * 2.5;
    let tree_bonus = (child_count as f32) * 4.0;
    let agent_bonus = if node.agent.as_ref() == "claude-code" {
        4.0
    } else {
        0.0
    };
    let dismissed_penalty = if dismissed { -90.0 } else { 0.0 };
    let urgency = (base_urgency
        + (child_count as f32 * 0.03).min(0.08)
        - if dismissed { 0.18 } else { 0.0 })
    .clamp(0.05, 0.99);

    let score = tier_score + mass_bonus + tree_bonus + agent_bonus + dismissed_penalty;

    let mut notes = vec![format!("U={urgency:.2} · {tier_label}")];
    if child_count > 0 {
        notes.push(format!("{child_count} children"));
    }
    if node.turn > 0 {
        notes.push(format!("{} turns", node.turn));
    }
    if dismissed {
        notes.push("dismissed".to_string());
    }

    PriorityRank {
        urgency,
        score,
        reason: notes.join(" · ").into(),
    }
}

pub(crate) fn compute_equal_plane_rects(
    n: usize,
    stage_x: f32,
    stage_y: f32,
    stage_w: f32,
    stage_h: f32,
) -> Vec<(f32, f32, f32, f32)> {
    let gap = 16.0_f32;
    match n {
        0 => Vec::new(),
        1 => {
            let (cw, ch) = golden_rect_fit(stage_w, stage_h);
            let start_x = stage_x + ((stage_w - cw) * 0.5).max(0.0);
            let start_y = stage_y + ((stage_h - ch) * 0.5).max(0.0);
            vec![(start_x, start_y, cw, ch)]
        }
        2 => {
            let max_w = ((stage_w - gap) * 0.5).max(160.0);
            let max_h = (stage_h * 0.68).max(120.0);
            let (cw, ch) = golden_rect_fit(max_w, max_h);
            let total_w = cw * 2.0 + gap;
            let start_x = stage_x + ((stage_w - total_w) * 0.5).max(0.0);
            let start_y = stage_y + ((stage_h - ch) * 0.5).max(0.0);
            vec![
                (start_x, start_y, cw, ch),
                (start_x + cw + gap, start_y, cw, ch),
            ]
        }
        3 | _ => {
            let max_w = ((stage_w - gap) * 0.5).max(160.0);
            let max_h = ((stage_h - gap) * 0.5).max(100.0);
            let (cw, ch) = golden_rect_fit(max_w, max_h);
            let total_w = cw * 2.0 + gap;
            let total_h = ch * 2.0 + gap;
            let start_x = stage_x + ((stage_w - total_w) * 0.5).max(0.0);
            let start_y = stage_y + ((stage_h - total_h) * 0.5).max(0.0);
            if n == 3 {
                let top_x = stage_x + ((stage_w - cw) * 0.5).max(0.0);
                let bot_y = start_y + ch + gap;
                vec![
                    (top_x, start_y, cw, ch),
                    (start_x, bot_y, cw, ch),
                    (start_x + cw + gap, bot_y, cw, ch),
                ]
            } else {
                vec![
                    (start_x, start_y, cw, ch),
                    (start_x + cw + gap, start_y, cw, ch),
                    (start_x, start_y + ch + gap, cw, ch),
                    (start_x + cw + gap, start_y + ch + gap, cw, ch),
                ]
            }
        }
    }
}

pub(crate) fn lerp_rect(a: (f32, f32, f32, f32), b: (f32, f32, f32, f32), t: f32) -> (f32, f32, f32, f32) {
    (
        lerp_f32(a.0, b.0, t),
        lerp_f32(a.1, b.1, t),
        lerp_f32(a.2, b.2, t),
        lerp_f32(a.3, b.3, t),
    )
}

#[cfg(test)]
pub(crate) fn ring_step_next(ring: &mut Vec<String>, focused: Option<&str>) -> Option<String> {
    if ring.is_empty() {
        return None;
    }
    if let Some(f) = focused
        && let Some(pos) = ring.iter().position(|a| a == f)
    {
        ring.rotate_left(pos);
        if ring.len() > 1 {
            ring.rotate_left(1);
        }
    }
    ring.first().cloned()
}

#[cfg(test)]
pub(crate) fn ring_step_prev(ring: &mut Vec<String>, focused: Option<&str>) -> Option<String> {
    if ring.is_empty() {
        return None;
    }
    if let Some(f) = focused
        && let Some(pos) = ring.iter().position(|a| a == f)
    {
        ring.rotate_left(pos);
        if ring.len() > 1 {
            ring.rotate_right(1);
        }
    } else if ring.len() > 1 {
        ring.rotate_right(1);
    }
    ring.first().cloned()
}

pub(crate) fn ring_step_next_skip(
    ring: &mut Vec<String>,
    focused: Option<&str>,
    skip: &HashSet<&str>,
) -> Option<String> {
    if ring.is_empty() {
        return None;
    }
    let has_focus = if let Some(f) = focused
        && let Some(pos) = ring.iter().position(|a| a == f)
    {
        ring.rotate_left(pos);
        true
    } else {
        false
    };
    let idx_opt = if has_focus {
        (1..ring.len())
            .chain(std::iter::once(0))
            .find(|&i| !skip.contains(ring[i].as_str()))
    } else {
        (0..ring.len()).find(|&i| !skip.contains(ring[i].as_str()))
    };
    if let Some(idx) = idx_opt {
        ring.rotate_left(idx);
        ring.first().cloned()
    } else {
        None
    }
}

pub(crate) fn ring_step_prev_skip(
    ring: &mut Vec<String>,
    focused: Option<&str>,
    skip: &HashSet<&str>,
) -> Option<String> {
    if ring.is_empty() {
        return None;
    }
    let has_focus = if let Some(f) = focused
        && let Some(pos) = ring.iter().position(|a| a == f)
    {
        ring.rotate_left(pos);
        true
    } else {
        false
    };
    let idx_opt = if has_focus {
        (1..ring.len())
            .rev()
            .chain(std::iter::once(0))
            .find(|&i| !skip.contains(ring[i].as_str()))
    } else {
        (0..ring.len())
            .rev()
            .find(|&i| !skip.contains(ring[i].as_str()))
    };
    if let Some(idx) = idx_opt {
        ring.rotate_left(idx);
        ring.first().cloned()
    } else {
        None
    }
}

pub(crate) fn ring_focus(ring: &mut Vec<String>, addr: &str) {
    if let Some(pos) = ring.iter().position(|a| a == addr) {
        ring.rotate_left(pos);
    } else {
        ring.insert(0, addr.to_string());
    }
}

pub(crate) const PHI: f32 = 1.618_034;

pub(crate) fn golden_rect_fit(max_w: f32, max_h: f32) -> (f32, f32) {
    let mw = max_w.max(1.0);
    let mh = max_h.max(1.0);
    let w_from_h = mh * PHI;
    if w_from_h <= mw {
        (w_from_h, mh)
    } else {
        (mw, mw / PHI)
    }
}

pub(crate) fn golden_fovea_size(vw: f32, vh: f32) -> (f32, f32) {
    let max_h = ((vh - 150.0) * 0.78).clamp(320.0, 1140.0);
    let max_w = ((vw - 120.0) * 0.62).clamp(520.0, 1850.0);
    golden_rect_fit(max_w, max_h)
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct HierarchyRow {
    pub(crate) address: String,
    pub(crate) depth: usize,
    pub(crate) is_last: bool,
}

pub(crate) fn flatten_session_hierarchy(nodes: &[CarouselNode]) -> Vec<HierarchyRow> {
    let sessions: Vec<&CarouselNode> = nodes.iter().filter(|n| !n.is_chrome()).collect();
    if sessions.is_empty() {
        return Vec::new();
    }
    let live_addrs: HashSet<&str> = sessions.iter().map(|n| n.address.as_str()).collect();
    let by_addr: HashMap<&str, &CarouselNode> =
        sessions.iter().map(|n| (n.address.as_str(), *n)).collect();

    let status_rank = |st: EffectiveStatus| -> u8 {
        match st {
            EffectiveStatus::Waiting => 0,
            EffectiveStatus::Working => 1,
            EffectiveStatus::Done => 2,
        }
    };
    let cmp_nodes = |a: &str, b: &str| {
        let na = by_addr[a];
        let nb = by_addr[b];
        status_rank(na.effective_status())
            .cmp(&status_rank(nb.effective_status()))
            .then_with(|| {
                na.label
                    .to_ascii_lowercase()
                    .cmp(&nb.label.to_ascii_lowercase())
            })
            .then_with(|| na.address.cmp(&nb.address))
    };

    let mut children_map: HashMap<&str, Vec<&str>> = HashMap::new();
    let mut roots: Vec<&str> = Vec::new();
    for s in &sessions {
        if let Some(p) = s.parent.as_deref()
            && p != s.address.as_str()
            && live_addrs.contains(p)
        {
            children_map
                .entry(p)
                .or_default()
                .push(s.address.as_str());
        } else {
            roots.push(s.address.as_str());
        }
    }
    roots.sort_by(|a, b| cmp_nodes(a, b));
    for list in children_map.values_mut() {
        list.sort_by(|a, b| cmp_nodes(a, b));
    }

    fn visit<'a>(
        addr: &'a str,
        depth: usize,
        is_last: bool,
        children_map: &HashMap<&'a str, Vec<&'a str>>,
        visited: &mut HashSet<&'a str>,
        out: &mut Vec<HierarchyRow>,
    ) {
        if !visited.insert(addr) {
            return;
        }
        out.push(HierarchyRow {
            address: addr.to_string(),
            depth,
            is_last,
        });
        if let Some(kids) = children_map.get(addr) {
            let n = kids.len();
            for (i, &child) in kids.iter().enumerate() {
                visit(child, depth + 1, i + 1 == n, children_map, visited, out);
            }
        }
    }

    let mut out = Vec::with_capacity(sessions.len());
    let mut visited: HashSet<&str> = HashSet::new();
    let n_roots = roots.len();
    for (i, r) in roots.into_iter().enumerate() {
        visit(r, 0, i + 1 == n_roots, &children_map, &mut visited, &mut out);
    }
    // Any nodes inside disconnected parent cycles fall back as depth-0 roots
    let mut leftovers: Vec<&str> = sessions
        .iter()
        .map(|s| s.address.as_str())
        .filter(|a| !visited.contains(a))
        .collect();
    leftovers.sort_by(|a, b| cmp_nodes(a, b));
    let n_left = leftovers.len();
    for (i, r) in leftovers.into_iter().enumerate() {
        visit(r, 0, i + 1 == n_left, &children_map, &mut visited, &mut out);
    }
    out
}

pub(crate) fn ring_promote_next(ring: &mut Vec<String>, addr: &str, focused: Option<&str>) {
    if focused == Some(addr) {
        return;
    }
    ring.retain(|a| a != addr);
    let idx = if focused.is_some() && !ring.is_empty() {
        1
    } else {
        0
    };
    ring.insert(idx, addr.to_string());
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::f32::consts::PI;

    fn make_term_node(addr: &str, status: Option<&str>) -> CarouselNode {
        CarouselNode::from_terminal(
            HcTerminal {
                address: addr.to_string(),
                name: Some(addr.to_string()),
                agent: Some("claude".to_string()),
                cwd: Some("/home/user/fovea".to_string()),
                parent: None,
                status: status.map(str::to_string),
                turn: 3,
                where_field: None,
                labels: HashMap::new(),
            },
            0.0,
            1000.0,
        )
    }

    #[test]
    fn angle_wrapping_across_pi() {
        let a = wrap_angle(3.0 * PI);
        assert!((a - PI).abs() < 1e-4 || (a + PI).abs() < 1e-4);
        assert!((wrap_angle(-1.5 * PI) - 0.5 * PI).abs() < 1e-5);

        let diff = wrap_angle_diff(1.8 * PI);
        assert!((diff + 0.2 * PI).abs() < 1e-5);
        let diff_neg = wrap_angle_diff(-1.8 * PI);
        assert!((diff_neg - 0.2 * PI).abs() < 1e-5);
    }

    #[test]
    fn point_in_quad_detects_inside_and_outside() {
        let quad = [
            point(10.0, 10.0),
            point(110.0, 10.0),
            point(110.0, 60.0),
            point(10.0, 60.0),
        ];
        assert!(point_in_quad(point(50.0, 30.0), &quad));
        assert!(!point_in_quad(point(5.0, 30.0), &quad));
        assert!(!point_in_quad(point(50.0, 70.0), &quad));
    }

    #[test]
    fn equal_plane_rects_cover_zero_to_four_panes() {
        assert!(compute_equal_plane_rects(0, 0.0, 0.0, 1000.0, 800.0).is_empty());

        let r1 = compute_equal_plane_rects(1, 10.0, 20.0, 1600.0, 900.0);
        assert_eq!(r1.len(), 1);
        assert!((r1[0].2 / r1[0].3 - PHI).abs() < 1e-3);

        // 2 pinned: side-by-side golden-ratio cards, shorter than stage_h
        let r2 = compute_equal_plane_rects(2, 0.0, 0.0, 2000.0, 1000.0);
        assert_eq!(r2.len(), 2);
        assert!((r2[0].1 - r2[1].1).abs() < 1e-3);
        assert!(r2[1].0 > r2[0].0 + r2[0].2);
        assert!((r2[0].2 - r2[1].2).abs() < 1e-3 && (r2[0].3 - r2[1].3).abs() < 1e-3);
        assert!((r2[0].2 / r2[0].3 - PHI).abs() < 1e-3);
        assert!(r2[0].3 < 1000.0 - 100.0);

        // 3 pinned: centered triangle (1 above, 2 below), all identical golden-ratio size
        let r3 = compute_equal_plane_rects(3, 0.0, 0.0, 2000.0, 1000.0);
        assert_eq!(r3.len(), 3);
        for rect in &r3 {
            assert!((rect.2 - r3[0].2).abs() < 1e-3 && (rect.3 - r3[0].3).abs() < 1e-3);
            assert!((rect.2 / rect.3 - PHI).abs() < 1e-3);
        }
        assert!(r3[0].0 > r3[1].0 && r3[0].0 < r3[2].0);
        assert!((r3[1].1 - r3[2].1).abs() < 1e-3 && r3[1].1 > r3[0].1 + r3[0].3);

        // 4 pinned: 2x2 equal golden-ratio quadrants
        let r4 = compute_equal_plane_rects(4, 0.0, 0.0, 2000.0, 1000.0);
        assert_eq!(r4.len(), 4);
        for rect in &r4 {
            assert!((rect.2 - r4[0].2).abs() < 1e-3 && (rect.3 - r4[0].3).abs() < 1e-3);
            assert!((rect.2 / rect.3 - PHI).abs() < 1e-3);
        }
        assert!((r4[0].1 - r4[1].1).abs() < 1e-3);
        assert!((r4[2].1 - r4[3].1).abs() < 1e-3 && r4[2].1 > r4[0].1 + r4[0].3);
        assert!((r4[0].0 - r4[2].0).abs() < 1e-3 && (r4[1].0 - r4[3].0).abs() < 1e-3);
    }

    #[test]
    fn rank_session_orders_waiting_working_done_and_demotes_dismissed() {
        let now = Instant::now();
        let waiting = make_term_node("t1", Some("waiting"));
        let working = make_term_node("t2", Some("working"));
        let done = make_term_node("t3", Some("done"));
        let mut dismissed_waiting = make_term_node("t4", Some("waiting"));
        dismissed_waiting.dismissed_at = Some((now, 3, Some("waiting".to_string())));

        let r_wait = rank_session(&waiting, 0, now);
        let r_work = rank_session(&working, 0, now);
        let r_done = rank_session(&done, 0, now);
        let r_dism = rank_session(&dismissed_waiting, 0, now);

        assert!(r_wait.score > r_work.score);
        assert!(r_work.score > r_done.score);
        assert!(r_wait.score > r_dism.score);
        assert!(r_dism.reason.contains("dismissed"));
    }

    #[test]
    fn ring_buffer_steps_bidirectionally_from_startup_and_wraps() {
        let mut empty: Vec<String> = Vec::new();
        assert_eq!(ring_step_next(&mut empty, None), None);
        assert_eq!(ring_step_prev(&mut empty, None), None);

        let mut single = vec!["a".to_string()];
        assert_eq!(ring_step_next(&mut single, Some("a")).as_deref(), Some("a"));
        assert_eq!(ring_step_prev(&mut single, Some("a")).as_deref(), Some("a"));

        let mut ring = vec!["a".into(), "b".into(), "c".into(), "d".into()];
        // Alt+P immediately at startup while focused on "a" wraps to "d"
        let prev = ring_step_prev(&mut ring, Some("a")).unwrap();
        assert_eq!(prev, "d");
        assert_eq!(ring, vec!["d", "a", "b", "c"]);

        // Alt+N returns straight back to "a"
        let back = ring_step_next(&mut ring, Some("d")).unwrap();
        assert_eq!(back, "a");
        assert_eq!(ring, vec!["a", "b", "c", "d"]);

        // Full 360° forward traversal visits every item and returns to "a"
        let mut cur = "a".to_string();
        let mut visited_fwd = Vec::new();
        for _ in 0..4 {
            cur = ring_step_next(&mut ring, Some(&cur)).unwrap();
            visited_fwd.push(cur.clone());
        }
        assert_eq!(visited_fwd, vec!["b", "c", "d", "a"]);

        // Full 360° backward traversal visits every item in reverse and returns to "a"
        let mut visited_bwd = Vec::new();
        for _ in 0..4 {
            cur = ring_step_prev(&mut ring, Some(&cur)).unwrap();
            visited_bwd.push(cur.clone());
        }
        assert_eq!(visited_bwd, vec!["d", "c", "b", "a"]);
    }

    #[test]
    fn ring_focus_and_promote_preserve_neighbor_order() {
        let mut ring = vec!["a".into(), "b".into(), "c".into(), "d".into()];
        ring_focus(&mut ring, "c");
        assert_eq!(ring, vec!["c", "d", "a", "b"]);

        ring_promote_next(&mut ring, "a", Some("c"));
        assert_eq!(ring, vec!["c", "a", "d", "b"]);

        // Promoting the currently focused node is a no-op
        ring_promote_next(&mut ring, "c", Some("c"));
        assert_eq!(ring, vec!["c", "a", "d", "b"]);
    }

    #[test]
    fn golden_rect_and_fovea_size_maintain_phi_ratio() {
        let (w1, h1) = golden_rect_fit(1600.0, 900.0);
        assert!((w1 / h1 - PHI).abs() < 1e-4);
        assert!(w1 <= 1600.0 + 1e-3 && h1 <= 900.0 + 1e-3);

        let (w2, h2) = golden_rect_fit(800.0, 1000.0);
        assert!((w2 / h2 - PHI).abs() < 1e-4);
        assert!((w2 - 800.0).abs() < 1e-3);

        let (fw, fh) = golden_fovea_size(3840.0, 2160.0);
        assert!((fw / fh - PHI).abs() < 1e-4);
        assert!(fw <= 1850.0 + 1e-3 && fh <= 1140.0 + 1e-3);
    }

    #[test]
    fn flatten_session_hierarchy_orders_parents_children_and_survives_cycles() {
        let mut root = make_term_node("t1", Some("working"));
        let mut child = make_term_node("t2", Some("done"));
        child.parent = Some("t1".to_string());
        let mut grandchild = make_term_node("t3", Some("waiting"));
        grandchild.parent = Some("t2".to_string());
        let mut orphan = make_term_node("t4", Some("waiting"));
        orphan.parent = Some("missing".to_string());

        let rows = flatten_session_hierarchy(&[grandchild, child, orphan, root.clone()]);
        assert_eq!(
            rows,
            vec![
                HierarchyRow {
                    address: "t4".into(),
                    depth: 0,
                    is_last: false,
                },
                HierarchyRow {
                    address: "t1".into(),
                    depth: 0,
                    is_last: true,
                },
                HierarchyRow {
                    address: "t2".into(),
                    depth: 1,
                    is_last: true,
                },
                HierarchyRow {
                    address: "t3".into(),
                    depth: 2,
                    is_last: true,
                },
            ]
        );

        // Disconnected 2-node parent cycle must not loop or drop items
        root.parent = Some("t_cyc".to_string());
        let mut cyc = make_term_node("t_cyc", Some("done"));
        cyc.parent = Some("t1".to_string());
        let cyc_rows = flatten_session_hierarchy(&[root, cyc]);
        assert_eq!(cyc_rows.len(), 2);
    }

    #[test]
    fn ring_step_skip_avoids_other_pinned_items_both_directions() {
        let mut ring = vec!["a".into(), "b".into(), "c".into(), "d".into()];
        let skip: HashSet<&str> = ["c"].into_iter().collect();

        let next = ring_step_next_skip(&mut ring, Some("a"), &skip);
        assert_eq!(next.as_deref(), Some("b"));

        let next2 = ring_step_next_skip(&mut ring, Some("b"), &skip);
        assert_eq!(next2.as_deref(), Some("d"));

        let prev = ring_step_prev_skip(&mut ring, Some("d"), &skip);
        assert_eq!(prev.as_deref(), Some("b"));

        let prev2 = ring_step_prev_skip(&mut ring, Some("b"), &skip);
        assert_eq!(prev2.as_deref(), Some("a"));

        // When every card except focused is in skip, stays on focused if unskipped
        let all_others: HashSet<&str> = ["b", "c", "d"].into_iter().collect();
        assert_eq!(
            ring_step_next_skip(&mut ring, Some("a"), &all_others).as_deref(),
            Some("a")
        );
    }
}

use std::{
    collections::{HashMap, HashSet},
    time::Instant,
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
    /// The window title from `hc get`.
    pub(crate) title: Option<String>,
    /// The running program's folder from `hc get`; `cwd` falls back to the start folder.
    pub(crate) live_cwd: Option<String>,

    // Attention state
    pub(crate) simulated_waiting: bool,
    /// When the session last changed turn or status.
    pub(crate) stopped_at: Option<Instant>,
    /// When the user last moved it out of the center.
    pub(crate) left_at: Option<Instant>,
    /// The message it stopped with, and whether that message asks for something.
    pub(crate) msg: SharedString,
    pub(crate) asks: bool,
    /// The `(turn, status)` that `msg` and `asks` describe, or were requested for.
    pub(crate) judged: Option<(u64, Option<String>)>,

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
    /// 0.0 = angled plane on the ring, 1.0 = flat hover card. Blends `rendered_quad`.
    pub(crate) lift_t: f32,

    // Computed each frame for rendering + hit testing
    pub(crate) rank: PriorityRank,
    pub(crate) queue_pos: Option<usize>, // 1 = #1 Next on viewer left
    pub(crate) is_dismissed_side: bool,
    pub(crate) rendered_quad: [Point<f32>; 4],
    pub(crate) base_quad: [Point<f32>; 4],
    pub(crate) overview_quad: [Point<f32>; 4],
    pub(crate) depth_z: f32,
}

/// A card's name, in order: the herdr name, the herdr workspace and tab, an agent's window
/// title (`claude --name strategy`), the running program's folder, the start folder.
pub(crate) fn terminal_label(
    term: &HcTerminal,
    title: Option<&str>,
    live_cwd: Option<&str>,
) -> SharedString {
    let agent_title = || {
        let shell = matches!(term.agent.as_deref(), None | Some("bash" | "zsh" | "fish" | "sh"));
        title.filter(|t| !shell && !t.trim().is_empty()).map(str::to_string)
    };
    let folder = || {
        let cwd = live_cwd.or(term.cwd.as_deref())?.trim_end_matches('/');
        let parts: Vec<&str> = cwd.split('/').filter(|p| !p.is_empty()).collect();
        match parts.as_slice() {
            ["home" | "Users", _] => Some("~".to_string()),
            [.., last] => Some(last.to_string()),
            [] => None,
        }
    };
    term.name
        .clone()
        .filter(|s| !s.is_empty())
        .or_else(|| {
            // "fovea / 1" shows as "fovea"; a second tab keeps its number: "fovea / 2".
            term.where_field
                .as_deref()
                .map(|w| w.strip_suffix(" / 1").unwrap_or(w))
                .filter(|s| !s.is_empty())
                .map(str::to_string)
        })
        .or_else(agent_title)
        .or_else(folder)
        .unwrap_or_else(|| term.address.clone())
        .into()
}

impl CarouselNode {
    pub(crate) fn from_terminal(term: HcTerminal, theta: f32, radius: f32) -> Self {
        let machine: SharedString = term
            .address
            .split_once('/')
            .map(|(m, _)| m.to_string())
            .unwrap_or_else(|| "local".to_string())
            .into();

        let label = terminal_label(&term, None, None);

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
            title: None,
            live_cwd: None,
            simulated_waiting: false,
            stopped_at: None,
            left_at: None,
            msg: "".into(),
            asks: false,
            judged: None,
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
            lift_t: 0.0,
            rank: PriorityRank {
                urgency: 0.2,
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
            title: None,
            live_cwd: None,
            simulated_waiting: false,
            stopped_at: None,
            left_at: None,
            msg: "".into(),
            asks: false,
            judged: None,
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
            lift_t: 0.0,
            rank: PriorityRank {
                urgency: 0.32,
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
}

pub(crate) fn is_waiting_str(status: Option<&str>) -> bool {
    matches!(status, Some("waiting" | "blocked" | "needs_input" | "error"))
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

/// Flat rect `(x, y, w, h)` for the hovered card: centred on its projected plane, sized to
/// the plane height, and kept inside the wing beside the Fovea panel.
pub(crate) fn hover_card_rect(
    plane: &[Point<f32>; 4],
    left_wing: (f32, f32),
    right_wing: (f32, f32),
    y_range: (f32, f32),
) -> (f32, f32, f32, f32) {
    let cx = plane.iter().map(|p| p.x).sum::<f32>() / 4.0;
    let cy = plane.iter().map(|p| p.y).sum::<f32>() / 4.0;
    let plane_h = ((plane[3].y - plane[0].y) + (plane[2].y - plane[1].y)).abs() * 0.5;
    let (x0, x1) = if cx < (left_wing.1 + right_wing.0) * 0.5 {
        left_wing
    } else {
        right_wing
    };
    let (card_w, card_h) = golden_rect_fit(
        (x1 - x0).max(460.0),
        plane_h.max(290.0).min((y_range.1 - y_range.0).max(290.0)),
    );
    // A wing narrower than the card lets it overlap the panel, never the window edge.
    let (lo, hi) = if x1 - x0 >= card_w {
        (x0, (x1 - card_w).max(x0))
    } else {
        (left_wing.0, (right_wing.1 - card_w).max(left_wing.0))
    };
    let x = (cx - card_w * 0.5).clamp(lo, hi);
    let y = (cy - card_h * 0.5).clamp(y_range.0, (y_range.1 - card_h).max(y_range.0));
    (x, y, card_w, card_h)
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

#[cfg(test)]
mod tests {
    #[test]
    fn terminal_label_falls_back_to_workspace_then_folder() {
        let terminal_label_of = |t: &HcTerminal| terminal_label(t, None, None);
        let term = |name: Option<&str>, place: Option<&str>, cwd: &str| -> HcTerminal {
            serde_json::from_value(serde_json::json!({
                "address": "t9", "name": name, "where": place, "cwd": cwd, "agent": "claude-code",
                "status": "idle", "turn": 0
            }))
            .unwrap()
        };
        assert_eq!(terminal_label_of(&term(Some("fw-aca"), Some("x / 1"), "/a/b")), "fw-aca");
        assert_eq!(terminal_label_of(&term(None, Some("fovea / 1"), "/a/b")), "fovea");
        assert_eq!(terminal_label_of(&term(None, Some("fovea / 2"), "/a/b")), "fovea / 2");
        assert_eq!(terminal_label_of(&term(None, None, "/home/k/Documents/fovea/")), "fovea");
        assert_eq!(terminal_label_of(&term(None, None, "/home/k")), "~");
        assert_eq!(terminal_label_of(&term(None, None, "/Users/k")), "~");
        let t = term(None, None, "/home/k");
        assert_eq!(terminal_label(&t, Some("strategy"), Some("/home/k/Plans")), "strategy");
        assert_eq!(terminal_label(&t, None, Some("/home/k/Plans")), "Plans");
        let mut shell = t.clone();
        shell.agent = Some("bash".into());
        assert_eq!(terminal_label(&shell, Some("k@host: ~/Plans"), Some("/home/k/Plans")), "Plans");
    }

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
    fn hover_card_is_centred_on_its_plane_and_stays_in_the_wing() {
        let plane = |x: f32| {
            [point(x, 320.0), point(x + 700.0, 260.0), point(x + 700.0, 740.0), point(x, 760.0)]
        };
        let (left, right, ys) = ((300.0, 1100.0), (2300.0, 3440.0), (54.0, 1850.0));

        let (x, y, w, h) = hover_card_rect(&plane(2500.0), left, right, ys);
        assert!((x + w * 0.5 - 2850.0).abs() < 0.5);
        assert!((y + h * 0.5 - 520.0).abs() < 0.5);
        assert!((h - 460.0).abs() < 0.5);

        let (x, _, w, _) = hover_card_rect(&plane(700.0), left, right, ys);
        assert!(x >= left.0 && x + w <= left.1 + 0.5);

        // Wings too narrow for the card: it still stays inside the window.
        let (x, _, w, _) = hover_card_rect(&plane(900.0), (14.0, 200.0), (1000.0, 1186.0), ys);
        assert!(x >= 14.0 && x + w <= 1186.5);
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
}

//! Horizon — 3D Cylindrical Carousel & Topographic Fovea over live `herdr` sessions.
//!
//! Visualizes your fleet looking out over a receding topographic contour landscape:
//! - Virtual cylindrical wall ahead of the viewer, every window's plane angled
//!   back toward the center screen.
//! - Depth = importance: `waiting` sessions step forward onto the near-left rim,
//!   `working` sessions stay in the mid-distance, calm `done` sessions rest along
//!   the distant horizon.
//! - Carousel flow: incoming queue advances from Viewer Left; dismissed windows
//!   glide off to Viewer Right while the local decision policy reorders the rest.
//! - Press `O` (or `Space`) to zoom out and smoothly morph every tilted window
//!   into a crisp, high-opacity tiled desktop overview.
//!
//! Run with: `cargo run --example horizon`

use std::{
    collections::{HashMap, HashSet, VecDeque},
    io::{BufRead, BufReader, BufWriter, Read, Write},
    net::{TcpListener, TcpStream},
    num::NonZeroU16,
    path::PathBuf,
    process::{ChildStdin, ChildStdout, Command, Stdio},
    sync::{
        Arc, Condvar, Mutex, OnceLock,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant},
};

use gpui::{
    App, Bounds, ClipboardItem, Context, CursorStyle, FocusHandle, Focusable, Font,
    FontFallbacks, FontStyle, FontWeight, Hsla, KeyBinding, KeyDownEvent, KeyUpEvent, MouseButton,
    MouseDownEvent, MouseMoveEvent, MouseUpEvent, PathBuilder, Pixels, Point, QuitMode, Render,
    Rgba, ScrollDelta, ScrollEvent, SharedString, Size, TextAlign, TextRun, UnderlineStyle,
    Window, WindowBounds, WindowOptions, actions, canvas, div, fill, font, linear_color_stop,
    linear_gradient, point, prelude::*, quad, px, rgb, size,
};
use gpui_platform::application;
use serde::{Deserialize, Serialize};

actions!(
    horizon,
    [
        DismissAndNext,
        RecallDismissed,
        ToggleOverview,
        ToggleCurtain,
        ToggleShowTabs,
        CloseFocusedTab,
        SimulateWaiting,
        RefreshFleet,
        EscapeAction,
        SetDeepFocus,
        SetFlow,
        SetPollStack,
        ShrinkFovea,
        ExpandFovea,
        BringRelatedTab,
        ToggleAutoBring,
        ToggleTrm,
        ToggleQuickFind,
        TogglePinFocused,
        SelectRelated1,
        SelectRelated2,
        SelectRelated3,
        SelectRelated4,
        SelectRelated5,
        SelectRelated6
    ]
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
    #[serde(default)]
    labels: HashMap<String, String>,
}

// ---------------------------------------------------------------------------
// Chrome Tab Bridge (localhost:47821)
// ---------------------------------------------------------------------------

const CHROME_BRIDGE_ADDR: &str = "127.0.0.1:47821";

#[derive(Deserialize, Clone, Debug)]
struct ChromeTab {
    id: i64,
    #[serde(rename = "windowId")]
    window_id: i64,
    #[serde(default)]
    title: String,
    #[serde(default)]
    url: String,
    #[serde(default)]
    active: bool,
}

#[derive(Deserialize)]
struct ChromeTabsPayload {
    #[serde(default)]
    tabs: Vec<ChromeTab>,
}

#[derive(Serialize, Clone, Debug)]
struct ChromeCommand {
    action: &'static str,
    #[serde(rename = "tabId")]
    tab_id: i64,
    #[serde(rename = "windowId")]
    window_id: i64,
}

#[derive(Default)]
struct ChromeBridgeShared {
    tabs: Vec<ChromeTab>,
    last_seen: Option<Instant>,
    revision: u64,
}

type ChromeCmdQueue = Arc<(Mutex<VecDeque<ChromeCommand>>, Condvar)>;

fn start_chrome_bridge() -> (Arc<Mutex<ChromeBridgeShared>>, ChromeCmdQueue) {
    let shared = Arc::new(Mutex::new(ChromeBridgeShared::default()));
    let queue: ChromeCmdQueue = Arc::new((Mutex::new(VecDeque::new()), Condvar::new()));

    let shared_bg = Arc::clone(&shared);
    let queue_bg = Arc::clone(&queue);

    std::thread::spawn(move || {
        let listener = match TcpListener::bind(CHROME_BRIDGE_ADDR) {
            Ok(l) => l,
            Err(err) => {
                eprintln!("chrome-bridge: unable to bind {CHROME_BRIDGE_ADDR}: {err}");
                return;
            }
        };

        for stream in listener.incoming().flatten() {
            let shared_c = Arc::clone(&shared_bg);
            let queue_c = Arc::clone(&queue_bg);
            std::thread::spawn(move || handle_bridge_conn(stream, shared_c, queue_c));
        }
    });

    (shared, queue)
}

fn handle_bridge_conn(
    mut stream: TcpStream,
    shared: Arc<Mutex<ChromeBridgeShared>>,
    queue: ChromeCmdQueue,
) {
    let _ = stream.set_read_timeout(Some(Duration::from_secs(2)));
    let mut buf = Vec::with_capacity(4096);
    let mut tmp = [0u8; 2048];

    // Read headers until "\r\n\r\n"
    let header_end = loop {
        match stream.read(&mut tmp) {
            Ok(0) | Err(_) => return,
            Ok(n) => {
                buf.extend_from_slice(&tmp[..n]);
                if let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
                    break pos + 4;
                }
                if buf.len() > 64 * 1024 {
                    return;
                }
            }
        }
    };

    let head = String::from_utf8_lossy(&buf[..header_end]).into_owned();
    let mut lines = head.lines();
    let request_line = lines.next().unwrap_or("");
    let mut parts = request_line.split_whitespace();
    let method = parts.next().unwrap_or("");
    let path = parts.next().unwrap_or("");

    let content_length: usize = lines
        .find_map(|line| {
            let (k, v) = line.split_once(':')?;
            k.eq_ignore_ascii_case("content-length")
                .then(|| v.trim().parse().ok())
                .flatten()
        })
        .unwrap_or(0)
        .min(4 * 1024 * 1024);

    while buf.len() < header_end + content_length {
        match stream.read(&mut tmp) {
            Ok(0) | Err(_) => break,
            Ok(n) => buf.extend_from_slice(&tmp[..n]),
        }
    }
    let body = &buf[header_end..(header_end + content_length).min(buf.len())];

    match (method, path) {
        ("POST", "/tabs") => {
            if let Ok(payload) = serde_json::from_slice::<ChromeTabsPayload>(body)
                && let Ok(mut guard) = shared.lock()
            {
                guard.tabs = payload.tabs;
                guard.last_seen = Some(Instant::now());
                guard.revision = guard.revision.wrapping_add(1);
            }
            write_http_response(&mut stream, "text/plain", b"ok");
        }
        ("GET", "/cmd") => {
            let (lock, cvar) = &*queue;
            let cmd = if let Ok(mut guard) = lock.lock() {
                if guard.is_empty() {
                    guard = cvar
                        .wait_timeout_while(guard, Duration::from_millis(1200), |q| q.is_empty())
                        .map(|(g, _)| g)
                        .unwrap_or_else(|e| e.into_inner().0);
                }
                guard.pop_front()
            } else {
                None
            };
            let json = serde_json::to_vec(&cmd).unwrap_or_else(|_| b"null".to_vec());
            write_http_response(&mut stream, "application/json", &json);
        }
        ("OPTIONS", _) => {
            let _ = stream.write_all(
                b"HTTP/1.1 204 No Content\r\nAccess-Control-Allow-Origin: *\r\nAccess-Control-Allow-Methods: GET, POST, OPTIONS\r\nAccess-Control-Allow-Headers: Content-Type\r\nConnection: close\r\n\r\n",
            );
        }
        _ => write_http_response(&mut stream, "text/plain", b"not found"),
    }
}

fn write_http_response(stream: &mut TcpStream, content_type: &str, body: &[u8]) {
    let header = format!(
        "HTTP/1.1 200 OK\r\nContent-Type: {content_type}\r\nAccess-Control-Allow-Origin: *\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        body.len()
    );
    let _ = stream.write_all(header.as_bytes());
    let _ = stream.write_all(body);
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
            Self::Working => rgb(0x74c7ec).into(),
            Self::Done => rgb(0x7f849c).into(),
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum FocusMode {
    DeepFocus,
    Flow,
    PollStack,
}

impl FocusMode {
    const ALL: [Self; 3] = [Self::DeepFocus, Self::Flow, Self::PollStack];

    fn threshold(self) -> f32 {
        match self {
            Self::DeepFocus => 0.90,
            Self::Flow => 0.65,
            Self::PollStack => 0.25,
        }
    }

    fn short_label(self) -> &'static str {
        match self {
            Self::DeepFocus => "Alt+1: Deep 0.90",
            Self::Flow => "Alt+2: Flow 0.65",
            Self::PollStack => "Alt+3: Poll 0.25",
        }
    }

    fn accent(self) -> Hsla {
        match self {
            Self::DeepFocus => rgb(0xfab387).into(),
            Self::Flow => rgb(0x89b4fa).into(),
            Self::PollStack => rgb(0xa6e3a1).into(),
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum ResizeEdge {
    Left,
    Right,
    Top,
    Bottom,
    BottomRight,
    BottomLeft,
}

#[derive(Clone, Debug)]
struct PriorityRank {
    urgency: f32,
    score: f32,
    reason: SharedString,
}

// ---------------------------------------------------------------------------
// 3D Geometry & Projection
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, Debug)]
struct Vec3 {
    x: f32,
    y: f32,
    z: f32,
}

impl Vec3 {
    const fn new(x: f32, y: f32, z: f32) -> Self {
        Self { x, y, z }
    }
}

#[derive(Clone, Copy, Debug)]
struct Camera {
    y: f32,
    z: f32,
    focal: f32,
    horizon_y: f32,
    viewport_w: f32,
}

const RING_CENTER_Z: f32 = 1080.0;

fn wrap_angle(mut a: f32) -> f32 {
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

fn wrap_angle_diff(d: f32) -> f32 {
    wrap_angle(d)
}

impl Camera {
    fn for_viewport(w: f32, h: f32) -> Self {
        Self {
            y: 235.0,
            z: -260.0,
            focal: w * 0.72,
            horizon_y: h * 0.43,
            viewport_w: w,
        }
    }

    fn project(&self, p: Vec3) -> Option<Point<f32>> {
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

    fn world_pos_on_cylinder(theta: f32, radius: f32, y_center: f32) -> Vec3 {
        Vec3::new(
            radius * theta.sin(),
            y_center,
            RING_CENTER_Z - radius * theta.cos(),
        )
    }
}

/// Returns `[TL, TR, BR, BL]` in 3D space for a rectangular window arranged on the
/// 360-degree circular ring centered at `(0, 0, RING_CENTER_Z)`, angled toward the viewer.
fn cylinder_plane_corners(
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

fn lerp_f32(a: f32, b: f32, t: f32) -> f32 {
    a + (b - a) * t
}

fn lerp_pt(a: Point<f32>, b: Point<f32>, t: f32) -> Point<f32> {
    point(lerp_f32(a.x, b.x, t), lerp_f32(a.y, b.y, t))
}

fn bilerp_quad(q: &[Point<f32>; 4], u: f32, v: f32) -> Point<f32> {
    let top = lerp_pt(q[0], q[1], u);
    let bot = lerp_pt(q[3], q[2], u);
    lerp_pt(top, bot, v)
}

fn point_in_quad(p: Point<f32>, q: &[Point<f32>; 4]) -> bool {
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
enum NodeOrigin {
    Herdr,
    Chrome(ChromeTab),
}

#[derive(Clone)]
struct CarouselNode {
    address: String,
    origin: NodeOrigin,
    label: SharedString,
    agent: SharedString,
    workspace: SharedString,
    cwd: SharedString,
    machine: SharedString,
    parent: Option<String>,
    raw_status: Option<String>,
    turn: u64,
    labels: HashMap<String, String>,

    // Attention & dismissal state
    simulated_waiting: bool,
    waiting_since: Option<Instant>,
    dismissed_at: Option<(Instant, u64, Option<String>)>,

    // Cylindrical spring state
    theta: f32,
    theta_vel: f32,
    target_theta: f32,
    rest_theta: f32,

    radius: f32,
    radius_vel: f32,
    target_radius: f32,
    rest_radius: f32,

    elev_y: f32,
    elev_vel: f32,
    target_elev_y: f32,
    rest_elev_y: f32,

    opacity: f32,
    target_opacity: f32,

    // Computed each frame for rendering + hit testing
    rank: PriorityRank,
    queue_pos: Option<usize>, // 1 = #1 Next on viewer left
    is_dismissed_side: bool,
    rendered_quad: [Point<f32>; 4],
    base_quad: [Point<f32>; 4],
    overview_quad: [Point<f32>; 4],
    depth_z: f32,
}

impl CarouselNode {
    fn from_terminal(term: HcTerminal, theta: f32, radius: f32) -> Self {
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

    fn from_chrome_tab(tab: ChromeTab, theta: f32, radius: f32) -> Self {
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

    fn is_chrome(&self) -> bool {
        matches!(self.origin, NodeOrigin::Chrome(_))
    }

    fn accent_color(&self) -> Hsla {
        match self.origin {
            NodeOrigin::Chrome(_) => rgb(0x94e2d5).into(),
            NodeOrigin::Herdr => self.effective_status().color(),
        }
    }

    fn kind_badge(&self) -> (&'static str, Rgba) {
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

    fn effective_status(&self) -> EffectiveStatus {
        if self.simulated_waiting || is_waiting_str(self.raw_status.as_deref()) {
            EffectiveStatus::Waiting
        } else if matches!(self.raw_status.as_deref(), Some("working" | "running")) {
            EffectiveStatus::Working
        } else {
            EffectiveStatus::Done
        }
    }

    fn is_recently_dismissed(&self, now: Instant) -> bool {
        let Some((at, prev_turn, ref prev_status)) = self.dismissed_at else {
            return false;
        };
        !self.simulated_waiting
            && self.turn == prev_turn
            && self.raw_status == *prev_status
            && now.duration_since(at) < Duration::from_secs(240)
    }
}

fn is_waiting_str(status: Option<&str>) -> bool {
    matches!(status, Some("waiting" | "blocked" | "needs_input"))
}

/// Local decision-model seam: scores both `urgency` (`0.0..=1.0`, matching
/// `attention-watch` anchors) and carousel `score` for ordering the left queue.
///
/// Later, an attention curator agent can also return `related_ids` here so
/// sibling/linked tiles pull adjacent to the active Fovea window.
fn rank_session(node: &CarouselNode, child_count: usize, now: Instant) -> PriorityRank {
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

// ---------------------------------------------------------------------------
// Horizon Application State
// ---------------------------------------------------------------------------

#[derive(Serialize, Deserialize)]
struct HorizonPersistedState {
    panel_w: f32,
    panel_h: f32,
    #[serde(default)]
    font_family: Option<String>,
}

fn horizon_state_path() -> Option<PathBuf> {
    std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".config/horizon/state.json"))
}

fn load_persisted_state() -> Option<HorizonPersistedState> {
    let path = horizon_state_path()?;
    let bytes = std::fs::read(path).ok()?;
    serde_json::from_slice(&bytes).ok()
}

fn save_persisted_state(panel_w: f32, panel_h: f32, font_family: Option<&str>) {
    let Some(path) = horizon_state_path() else {
        return;
    };
    if let Some(parent) = path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    let state = HorizonPersistedState {
        panel_w,
        panel_h,
        font_family: font_family.map(str::to_string),
    };
    if let Ok(json) = serde_json::to_vec(&state) {
        let _ = std::fs::write(path, json);
    }
}

struct HorizonApp {
    nodes: Vec<CarouselNode>,
    dismissed_stack: Vec<String>,
    machines_summary: SharedString,
    focused_addr: Option<String>,
    focused_screen: SharedString,
    vt_frame: Option<VtFrame>,
    vt_frames: HashMap<String, VtFrame>,
    pinned_addrs: Vec<String>,
    dock_hover_addr: Option<String>,
    last_peek_addr: Option<String>,
    peek_t: f32,
    peek_vel: f32,
    term_bounds: Arc<Mutex<Option<Bounds<Pixels>>>>,
    term_cell_w: f32,
    term_cell_h: f32,
    mono_font_family: SharedString,
    font_initialized: bool,
    available_mono_fonts: Vec<String>,
    dock_open: bool,
    quick_find_open: bool,
    quick_find_query: String,
    quick_find_selected: usize,
    selection_anchor: Option<(usize, usize)>,
    selection_head: Option<(usize, usize)>,
    selecting_mouse: bool,
    last_click: Option<(Instant, usize, usize, u8)>,
    hovered_addr: Option<String>,
    viewport: Size<Pixels>,
    panel_w: f32,
    panel_h: f32,
    resize_drag: Option<(ResizeEdge, Point<Pixels>, f32, f32)>,
    focus_mode: FocusMode,
    last_frame: Instant,
    elapsed: f32,

    // Overview zoom-out morph (0.0 = circular ring, 1.0 = flat tiled desktop)
    overview_mode: bool,
    overview_t: f32,
    overview_vel: f32,

    // Full-screen curtain (0.0 = pulled back to horizon, 1.0 = curtain dropped behind full-screen Fovea)
    curtain_down: bool,
    curtain_t: f32,
    curtain_vel: f32,

    focus_handle: FocusHandle,
    poll_error: Option<SharedString>,
    chrome_shared: Arc<Mutex<ChromeBridgeShared>>,
    chrome_cmd_queue: ChromeCmdQueue,
    live_terminal: LiveTerminalHandle,
    show_chrome_tabs: bool,
    last_chrome_rev: u64,
    auto_bring_tab: bool,
    auto_brought_for_addr: Option<String>,
    trm_open: bool,
    input_text: String,
    send_feedback: Option<(SharedString, Instant)>,
    global_slash_cmds: Vec<SlashCmd>,
    project_slash_cmds: (String, Vec<SlashCmd>),
    slash_selected: usize,
    slash_last_query: Option<String>,
    slash_dismissed_for: Option<String>,
}

impl Drop for HorizonApp {
    fn drop(&mut self) {
        self.live_terminal.stop();
    }
}

impl HorizonApp {
    fn new(initial_viewport: Size<Pixels>, cx: &mut Context<Self>) -> Self {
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

    fn start_fleet_poller(&mut self, cx: &mut Context<Self>) {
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

    fn start_terminal_receiver(&mut self, cx: &mut Context<Self>) {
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

    fn desired_terminal_grid(&self) -> (u16, u16) {
        let w = (self.panel_w - 24.0).max(240.0);
        let h = (self.panel_h - 170.0).max(160.0);
        let cols = (w / self.term_cell_w.max(6.0)).floor().clamp(30.0, 260.0) as u16;
        let rows = (h / self.term_cell_h.max(12.0)).floor().clamp(10.0, 100.0) as u16;
        (cols, rows)
    }

    fn sync_live_screen_target(&self) {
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

    fn is_pinned(&self, addr: &str) -> bool {
        self.pinned_addrs.iter().any(|a| a == addr)
    }

    fn prune_missing_pins(&mut self) {
        let live: HashSet<&str> = self.nodes.iter().map(|n| n.address.as_str()).collect();
        self.pinned_addrs.retain(|a| live.contains(a.as_str()));
        if self
            .dock_hover_addr
            .as_deref()
            .is_some_and(|a| !live.contains(a))
        {
            self.dock_hover_addr = None;
        }
        if self
            .last_peek_addr
            .as_deref()
            .is_some_and(|a| !live.contains(a))
        {
            self.last_peek_addr = None;
        }
    }

    fn base_plane_addrs(&self) -> Vec<String> {
        let live: HashSet<&str> = self.nodes.iter().map(|n| n.address.as_str()).collect();
        let mut out: Vec<String> = self
            .pinned_addrs
            .iter()
            .filter(|a| live.contains(a.as_str()))
            .take(4)
            .cloned()
            .collect();
        if let Some(f) = self.focused_addr.as_ref()
            && live.contains(f.as_str())
            && !out.contains(f)
        {
            if out.len() < 4 {
                out.push(f.clone());
            } else {
                out[3] = f.clone();
            }
        }
        out
    }

    fn active_peek_addr(&self) -> Option<String> {
        if self.overview_mode || self.curtain_down {
            return None;
        }
        let hover = self.dock_hover_addr.as_deref()?;
        if !self.nodes.iter().any(|n| n.address == hover) {
            return None;
        }
        let base = self.base_plane_addrs();
        if base.len() >= 4 || base.iter().any(|a| a == hover) {
            return None;
        }
        Some(hover.to_string())
    }

    fn toggle_pin(&mut self, addr: String, cx: &mut Context<Self>) {
        if let Some(pos) = self.pinned_addrs.iter().position(|a| a == &addr) {
            self.pinned_addrs.remove(pos);
        } else if self.pinned_addrs.len() >= 4 {
            self.send_feedback = Some(("Max 4 pinned cards — unpin one first".into(), Instant::now()));
            cx.notify();
            return;
        } else {
            self.pinned_addrs.push(addr.clone());
            if self.focused_addr.is_none() {
                self.focused_addr = Some(addr);
            }
        }
        self.sync_live_screen_target();
        self.recompute_carousel_targets();
        cx.notify();
    }

    fn unpin_all(&mut self, cx: &mut Context<Self>) {
        if !self.pinned_addrs.is_empty() {
            self.pinned_addrs.clear();
            self.sync_live_screen_target();
            self.recompute_carousel_targets();
            cx.notify();
        }
    }

    fn on_toggle_pin_focused(
        &mut self,
        _: &TogglePinFocused,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(addr) = self.focused_addr.clone() {
            self.toggle_pin(addr, cx);
        }
    }

    fn select_related_satellite(&mut self, index: usize, cx: &mut Context<Self>) {
        let Some(focused) = self
            .focused_addr
            .as_deref()
            .and_then(|a| self.nodes.iter().find(|n| n.address == a))
            .cloned()
        else {
            return;
        };
        let related = self.related_cluster_nodes(&focused);
        if let Some((_, target)) = related.get(index) {
            let addr = target.address.clone();
            self.focus_session(addr, cx);
        }
    }

    fn on_select_related_1(&mut self, _: &SelectRelated1, _w: &mut Window, cx: &mut Context<Self>) {
        self.select_related_satellite(0, cx);
    }
    fn on_select_related_2(&mut self, _: &SelectRelated2, _w: &mut Window, cx: &mut Context<Self>) {
        self.select_related_satellite(1, cx);
    }
    fn on_select_related_3(&mut self, _: &SelectRelated3, _w: &mut Window, cx: &mut Context<Self>) {
        self.select_related_satellite(2, cx);
    }
    fn on_select_related_4(&mut self, _: &SelectRelated4, _w: &mut Window, cx: &mut Context<Self>) {
        self.select_related_satellite(3, cx);
    }
    fn on_select_related_5(&mut self, _: &SelectRelated5, _w: &mut Window, cx: &mut Context<Self>) {
        self.select_related_satellite(4, cx);
    }
    fn on_select_related_6(&mut self, _: &SelectRelated6, _w: &mut Window, cx: &mut Context<Self>) {
        self.select_related_satellite(5, cx);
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
                cx.notify();
            });
        })
        .detach();
    }

    fn merge_fleet(&mut self, output: HcLsOutput, cx: &mut Context<Self>) -> bool {
        let now = Instant::now();
        let connected: Vec<&str> = output
            .machines
            .iter()
            .filter(|m| m.state == "connected")
            .map(|m| m.name.as_str())
            .collect();
        let new_machines_summary: SharedString = if connected.is_empty() {
            "local".into()
        } else {
            format!("local + {}", connected.join(", ")).into()
        };
        let mut changed = self.machines_summary != new_machines_summary || self.nodes.is_empty();
        self.machines_summary = new_machines_summary;

        let mut existing: HashMap<String, CarouselNode> = self
            .nodes
            .drain(..)
            .map(|n| (n.address.clone(), n))
            .collect();

        // Keep existing Chrome tab nodes intact; merge Herdr terminals
        let mut chrome_kept: Vec<CarouselNode> = Vec::new();
        let keys: Vec<String> = existing.keys().cloned().collect();
        for k in keys {
            if k.starts_with("tab:")
                && let Some(n) = existing.remove(&k)
            {
                chrome_kept.push(n);
            }
        }

        let total = output.terminals.len().max(1);
        for (i, term) in output.terminals.into_iter().enumerate() {
            if let Some(mut node) = existing.remove(&term.address) {
                let was_waiting = node.effective_status() == EffectiveStatus::Waiting;
                let new_label: SharedString = term
                    .name
                    .clone()
                    .filter(|s| !s.is_empty())
                    .map(SharedString::from)
                    .unwrap_or_else(|| node.label.clone());
                let new_ws: SharedString = term
                    .where_field
                    .clone()
                    .map(SharedString::from)
                    .unwrap_or_else(|| node.workspace.clone());
                let new_cwd: SharedString = term
                    .cwd
                    .clone()
                    .map(SharedString::from)
                    .unwrap_or_else(|| node.cwd.clone());
                if node.raw_status != term.status
                    || node.turn != term.turn
                    || node.parent != term.parent
                    || node.labels != term.labels
                    || node.label != new_label
                    || node.workspace != new_ws
                    || node.cwd != new_cwd
                {
                    changed = true;
                }
                node.raw_status = term.status;
                node.turn = term.turn;
                node.parent = term.parent;
                node.labels = term.labels;
                node.label = new_label;
                node.workspace = new_ws;
                node.cwd = new_cwd;
                let is_waiting = node.effective_status() == EffectiveStatus::Waiting;
                if is_waiting && !was_waiting {
                    node.waiting_since = Some(now);
                    // Newly waiting sessions re-enter the left incoming queue
                    self.dismissed_stack.retain(|a| a != &node.address);
                } else if !is_waiting {
                    node.waiting_since = None;
                }
                self.nodes.push(node);
            } else {
                changed = true;
                let spawn_theta = -0.35 - (i as f32 / total as f32) * 0.7;
                self.nodes
                    .push(CarouselNode::from_terminal(term, spawn_theta, 1180.0));
            }
        }
        // Any remaining non-chrome entries in `existing` were removed terminals
        if !existing.is_empty() {
            changed = true;
        }
        self.nodes.extend(chrome_kept);

        let live_addrs: HashSet<String> = self.nodes.iter().map(|n| n.address.clone()).collect();
        let prev_dismissed = self.dismissed_stack.len();
        self.dismissed_stack.retain(|a| live_addrs.contains(a));
        if self.dismissed_stack.len() != prev_dismissed {
            changed = true;
        }
        self.prune_missing_pins();

        if changed {
            self.recompute_carousel_targets();
        }

        if self.focused_addr.is_none()
            && let Some(first) = self
                .next_incoming_address()
                .or_else(|| self.nodes.first().map(|n| n.address.clone()))
        {
            self.focus_session(first, cx);
            changed = true;
        } else if let Some(addr) = self.focused_addr.clone()
            && !live_addrs.contains(&addr)
        {
            self.focused_addr = None;
            self.sync_live_screen_target();
            changed = true;
        }
        changed
    }

    fn sync_chrome_nodes(&mut self) {
        let (tabs, _, rev) = self.chrome_snapshot();
        self.last_chrome_rev = rev;

        let mut existing_tabs: HashMap<String, CarouselNode> = HashMap::new();
        self.nodes.retain(|n| {
            if n.is_chrome() {
                existing_tabs.insert(n.address.clone(), n.clone());
                false
            } else {
                true
            }
        });

        if self.show_chrome_tabs {
            let visible_tabs: Vec<ChromeTab> = tabs
                .into_iter()
                .filter(|t| {
                    let u = t.url.to_lowercase();
                    !u.starts_with("chrome://") && !u.starts_with("chrome-extension://")
                })
                .collect();
            let total = visible_tabs.len().max(1);
            for (i, tab) in visible_tabs.into_iter().enumerate() {
                let addr = format!("tab:{}", tab.id);
                if let Some(mut node) = existing_tabs.remove(&addr) {
                    let raw_title = if tab.title.is_empty() {
                        tab.url.clone()
                    } else {
                        tab.title.clone()
                    };
                    node.label = truncate_chars(&raw_title, 34).into();
                    node.workspace = url_host(&tab.url).into();
                    node.cwd = tab.url.clone().into();
                    node.origin = NodeOrigin::Chrome(tab);
                    self.nodes.push(node);
                } else {
                    let th = -0.45 - (i as f32 / total as f32) * 0.65;
                    self.nodes
                        .push(CarouselNode::from_chrome_tab(tab, th, 940.0));
                }
            }
        }

        let live_addrs: HashSet<String> = self.nodes.iter().map(|n| n.address.clone()).collect();
        self.dismissed_stack.retain(|a| live_addrs.contains(a));
        self.prune_missing_pins();
        if let Some(ref f) = self.focused_addr
            && !live_addrs.contains(f)
        {
            let next = self.next_incoming_address();
            if next.as_deref().is_some_and(|a| !a.starts_with("tab:")) {
                self.vt_frame = None;
            }
            self.focused_addr = next;
            self.sync_live_screen_target();
        }
        self.recompute_carousel_targets();
    }

    /// Assigns cylindrical `(theta, radius, elev_y, opacity)` and flat Overview tile
    /// coordinates to every node.
    fn recompute_carousel_targets(&mut self) {
        let now = Instant::now();

        let mut child_counts: HashMap<String, usize> = HashMap::new();
        for node in &self.nodes {
            if let Some(p) = &node.parent {
                *child_counts.entry(p.clone()).or_insert(0) += 1;
            }
        }

        for node in &mut self.nodes {
            if node.is_chrome() {
                let dismissed = node.is_recently_dismissed(now);
                let urgency = if dismissed { 0.14 } else { 0.34 };
                node.rank = PriorityRank {
                    urgency,
                    score: if dismissed { -60.0 } else { 22.0 },
                    reason: format!("U={urgency:.2} · open Chrome tab").into(),
                };
            } else {
                let children = child_counts.get(&node.address).copied().unwrap_or(0);
                node.rank = rank_session(node, children, now);
            }
            node.queue_pos = None;
            node.is_dismissed_side = false;
        }

        // Partition non-focused sessions into:
        // - Left incoming queue (ranked by local decision policy)
        // - Right dismissed trail (most recently dismissed closest to center-right)
        let dismissed_set: HashSet<&str> =
            self.dismissed_stack.iter().map(|s| s.as_str()).collect();

        let mut left_indices: Vec<usize> = Vec::new();
        let mut right_indices: Vec<usize> = Vec::new();

        for (i, node) in self.nodes.iter().enumerate() {
            if self.focused_addr.as_deref() == Some(node.address.as_str()) {
                continue;
            }
            if dismissed_set.contains(node.address.as_str()) {
                right_indices.push(i);
            } else {
                left_indices.push(i);
            }
        }

        left_indices.sort_by(|&a, &b| {
            self.nodes[b]
                .rank
                .score
                .partial_cmp(&self.nodes[a].rank.score)
                .unwrap_or(std::cmp::Ordering::Equal)
                .then_with(|| self.nodes[a].address.cmp(&self.nodes[b].address))
        });

        // Order right side so most recently dismissed sits closest to center-right
        let stack_pos: HashMap<&str, usize> = self
            .dismissed_stack
            .iter()
            .rev()
            .enumerate()
            .map(|(rank, a)| (a.as_str(), rank))
            .collect();
        right_indices.sort_by_key(|&i| {
            stack_pos
                .get(self.nodes[i].address.as_str())
                .copied()
                .unwrap_or(usize::MAX)
        });

        // Dynamic cylinder yield based on active Fovea panel width
        let w = f32::from(self.viewport.width).max(800.0);
        let h = f32::from(self.viewport.height).max(560.0);
        let width_ratio = (self.panel_w / w).clamp(0.28, 0.92);
        let front_gap = (0.34 + width_ratio * 0.22).min(0.62);
        let tau = self.focus_mode.threshold();

        // Evenly distribute all non-focused items around the full 360° circular ring
        // while keeping a clean gap behind the front Fovea card:
        // Left queue runs counter-clockwise (-front_gap -> -PI), right dismissed trail
        // runs clockwise (+front_gap -> +PI).
        let n_ring = (left_indices.len() + right_indices.len()).max(1);
        let step = (std::f32::consts::TAU - 2.0 * front_gap) / (n_ring as f32);

        for (q_idx, &idx) in left_indices.iter().enumerate() {
            let node = &mut self.nodes[idx];
            node.queue_pos = Some(q_idx + 1);
            let clears_tau = node.rank.urgency >= tau;
            let th = wrap_angle(-front_gap - (q_idx as f32 + 0.5) * step);
            let frontness = 0.5 + 0.5 * th.cos();

            let base_r = if clears_tau {
                500.0
            } else if node.is_chrome() {
                600.0
            } else {
                565.0
            };
            let base_opacity = if clears_tau {
                (0.55 + 0.34 * frontness).min(0.88)
            } else if node.is_chrome() {
                0.15 + 0.18 * frontness
            } else {
                match node.effective_status() {
                    EffectiveStatus::Waiting | EffectiveStatus::Working => 0.22 + 0.24 * frontness,
                    EffectiveStatus::Done => 0.12 + 0.14 * frontness,
                }
            };
            let base_elev = 148.0 + (1.0 - th.cos()) * 42.0;

            node.target_theta = th;
            node.target_radius = base_r;
            node.target_elev_y = base_elev;
            node.rest_theta = th;
            node.rest_radius = base_r;
            node.rest_elev_y = base_elev;
            node.target_opacity = base_opacity;
        }

        for (r_idx, &idx) in right_indices.iter().enumerate() {
            let node = &mut self.nodes[idx];
            node.is_dismissed_side = true;
            let th = wrap_angle(front_gap + (r_idx as f32 + 0.5) * step);
            let frontness = 0.5 + 0.5 * th.cos();
            let is_working = node.effective_status() == EffectiveStatus::Working;
            let r = if is_working { 575.0 } else { 610.0 };
            let elev = 148.0 + (1.0 - th.cos()) * 42.0;

            node.target_theta = th;
            node.target_radius = r;
            node.target_elev_y = elev;
            node.rest_theta = th;
            node.rest_radius = r;
            node.rest_elev_y = elev;
            node.target_opacity = if is_working {
                0.18 + 0.16 * frontness
            } else {
                0.11 + 0.14 * frontness
            };
        }

        // Focused window sits dead-center at theta = 0, near viewer
        if let Some(f_addr) = self.focused_addr.as_deref()
            && let Some(focused) = self.nodes.iter_mut().find(|n| n.address == f_addr)
        {
            focused.target_theta = 0.0;
            focused.target_radius = 560.0;
            focused.target_elev_y = 165.0;
            focused.rest_theta = 0.0;
            focused.rest_radius = 560.0;
            focused.rest_elev_y = 165.0;
            focused.target_opacity = 0.96;
        }

        // Hovered window rises cleanly above the carousel ring in the open wing outside the Fovea
        if let Some(h_addr) = self.hovered_addr.as_deref()
            && self.focused_addr.as_deref() != Some(h_addr)
            && let Some(hovered) = self.nodes.iter_mut().find(|n| n.address == h_addr)
        {
            let side = if hovered.rest_theta < 0.0 { -1.0_f32 } else { 1.0_f32 };
            if hovered.rest_theta.sin().abs() < 0.80 {
                hovered.target_theta = side * 1.18;
            }
            hovered.target_radius = hovered.rest_radius.max(665.0);
            hovered.target_elev_y = 345.0;
            hovered.target_opacity = 0.98;
        }

        // Compute flat tiled rects for Overview Zoom-Out mode
        let mut overview_order: Vec<usize> = (0..self.nodes.len()).collect();
        overview_order.sort_by(|&a, &b| {
            let a_focus = self.focused_addr.as_deref() == Some(self.nodes[a].address.as_str());
            let b_focus = self.focused_addr.as_deref() == Some(self.nodes[b].address.as_str());
            b_focus
                .cmp(&a_focus)
                .then_with(|| {
                    self.nodes[b]
                        .rank
                        .score
                        .partial_cmp(&self.nodes[a].rank.score)
                        .unwrap_or(std::cmp::Ordering::Equal)
                })
                .then_with(|| self.nodes[a].address.cmp(&self.nodes[b].address))
        });

        let count = overview_order.len().max(1);
        let cols = (count as f32 * (w / h)).sqrt().ceil().max(3.0).min(8.0) as usize;
        let rows = count.div_ceil(cols).max(1);
        let pad_x = 46.0;
        let top_pad = 70.0;
        let bot_pad = 54.0;
        let gap = 12.0;
        let usable_w = (w - pad_x * 2.0 - gap * (cols.saturating_sub(1) as f32)).max(200.0);
        let usable_h =
            (h - top_pad - bot_pad - gap * (rows.saturating_sub(1) as f32)).max(150.0);
        let tile_w = usable_w / cols as f32;
        let tile_h = (usable_h / rows as f32).min(155.0);

        for (slot, &idx) in overview_order.iter().enumerate() {
            let col = slot % cols;
            let row = slot / cols;
            let x0 = pad_x + col as f32 * (tile_w + gap);
            let y0 = top_pad + row as f32 * (tile_h + gap);
            self.nodes[idx].overview_quad = [
                point(x0, y0),
                point(x0 + tile_w, y0),
                point(x0 + tile_w, y0 + tile_h),
                point(x0, y0 + tile_h),
            ];
        }
    }

    fn next_incoming_address(&self) -> Option<String> {
        self.nodes
            .iter()
            .filter(|n| {
                self.focused_addr.as_deref() != Some(n.address.as_str()) && !n.is_dismissed_side
            })
            .max_by(|a, b| {
                a.rank
                    .score
                    .partial_cmp(&b.rank.score)
                    .unwrap_or(std::cmp::Ordering::Equal)
            })
            .map(|n| n.address.clone())
            .or_else(|| {
                self.dismissed_stack
                    .iter()
                    .find(|a| self.focused_addr.as_deref() != Some(a.as_str()))
                    .cloned()
            })
            .or_else(|| {
                self.nodes
                    .iter()
                    .find(|n| self.focused_addr.as_deref() != Some(n.address.as_str()))
                    .map(|n| n.address.clone())
            })
    }

    fn focus_session(&mut self, addr: String, cx: &mut Context<Self>) {
        let already_on_plane = self.base_plane_addrs().iter().any(|a| a == &addr);
        self.overview_mode = false;
        self.dismissed_stack.retain(|a| a != &addr);
        if let Some(node) = self.nodes.iter_mut().find(|n| n.address == addr) {
            node.simulated_waiting = false;
            node.waiting_since = None;
            if already_on_plane {
                node.theta = 0.0;
                node.theta_vel = 0.0;
                node.target_theta = 0.0;
                node.radius = 560.0;
                node.radius_vel = 0.0;
                node.elev_y = 165.0;
                node.elev_vel = 0.0;
                node.opacity = 0.96;
            }
        }
        let same_addr = self.focused_addr.as_deref() == Some(addr.as_str());
        self.focused_addr = Some(addr.clone());
        self.dock_hover_addr = None;
        self.last_peek_addr = None;
        self.peek_t = 0.0;
        self.peek_vel = 0.0;
        self.selection_anchor = None;
        self.selection_head = None;
        self.selecting_mouse = false;
        self.slash_selected = 0;
        self.slash_dismissed_for = None;
        self.slash_last_query = None;
        self.refresh_project_slash_cmds_for(&addr);
        if !addr.starts_with("tab:") {
            if !same_addr {
                if let Some(cached) = self.vt_frames.get(&addr).cloned() {
                    self.focused_screen = cached.prompt_tail_text.clone();
                    self.vt_frame = Some(cached);
                } else {
                    self.vt_frame = None;
                    self.focused_screen = format!("Attaching {addr}…").into();
                }
            }
        } else {
            self.vt_frame = None;
        }
        self.sync_live_screen_target();
        self.recompute_carousel_targets();
        cx.notify();
    }

    fn wrap_through_back_seam(&mut self, addr: &str) {
        if let Some(node) = self.nodes.iter_mut().find(|n| n.address == addr) {
            node.dismissed_at = None;
            node.theta = -1.30;
            node.theta_vel = 0.0;
            node.radius = 1240.0;
            node.radius_vel = 0.0;
            node.opacity = 0.04;
        }
    }

    fn dismiss_and_pull_next(&mut self, cx: &mut Context<Self>) {
        let now = Instant::now();
        if let Some(cur) = self.focused_addr.clone() {
            if let Some(node) = self.nodes.iter_mut().find(|n| n.address == cur) {
                node.simulated_waiting = false;
                node.waiting_since = None;
                node.dismissed_at = Some((now, node.turn, node.raw_status.clone()));
                // Launch the outgoing pane directly from dead-center out toward the right arc
                node.theta = 0.0;
                node.theta_vel = 1.15;
                node.radius = 520.0;
                node.opacity = 0.94;
            }
            self.dismissed_stack.retain(|a| a != &cur);
            self.dismissed_stack.push(cur);
        }

        // Rolling wrap-around: once the right-side dismissed trail fills,
        // oldest dismissed windows recycle quietly behind the horizon to the left queue.
        let max_right_trail = (self.nodes.len() / 3).clamp(3, 8);
        while self.dismissed_stack.len() > max_right_trail {
            let recycled = self.dismissed_stack.remove(0);
            self.wrap_through_back_seam(&recycled);
        }

        self.recompute_carousel_targets();
        if let Some(next_addr) = self.next_incoming_address() {
            if self.dismissed_stack.iter().any(|a| a == &next_addr) {
                self.dismissed_stack.retain(|a| a != &next_addr);
                self.wrap_through_back_seam(&next_addr);
            }
            self.focus_session(next_addr, cx);
        } else {
            self.focused_addr = None;
            self.sync_live_screen_target();
            cx.notify();
        }
    }

    fn recall_dismissed(&mut self, cx: &mut Context<Self>) {
        if let Some(prev) = self.dismissed_stack.pop() {
            if let Some(cur) = self.focused_addr.clone() {
                // Put current back into left queue without marking dismissed
                let _ = cur;
            }
            self.focus_session(prev, cx);
        }
    }

    fn simulate_waiting(&mut self, cx: &mut Context<Self>) {
        let now = Instant::now();
        let candidate = self
            .nodes
            .iter()
            .enumerate()
            .filter(|(_, n)| {
                self.focused_addr.as_deref() != Some(n.address.as_str())
                    && n.effective_status() != EffectiveStatus::Waiting
            })
            .max_by_key(|(_, n)| {
                let is_claude = if n.agent.as_ref() == "claude-code" {
                    1_000_000
                } else {
                    0
                };
                is_claude + n.turn
            })
            .map(|(i, _)| i);

        if let Some(idx) = candidate {
            let addr = self.nodes[idx].address.clone();
            self.dismissed_stack.retain(|a| a != &addr);
            let node = &mut self.nodes[idx];
            node.simulated_waiting = true;
            node.waiting_since = Some(now);
            node.dismissed_at = None;
            self.recompute_carousel_targets();
            cx.notify();
        }
    }

    fn step_physics(&mut self, dt: f32) -> bool {
        let stiffness = 95.0;
        let damping = 16.5;
        let mut moving = false;

        let overview_target = if self.overview_mode { 1.0 } else { 0.0 };
        let od = overview_target - self.overview_t;
        let o_acc = od * 110.0 - self.overview_vel * 18.0;
        self.overview_vel += o_acc * dt;
        self.overview_t = (self.overview_t + self.overview_vel * dt).clamp(0.0, 1.0);
        if od.abs() > 0.002 || self.overview_vel.abs() > 0.005 {
            moving = true;
        } else {
            self.overview_t = overview_target;
            self.overview_vel = 0.0;
        }

        let curtain_target = if self.curtain_down && !self.overview_mode {
            1.0
        } else {
            0.0
        };
        let cd = curtain_target - self.curtain_t;
        let c_acc = cd * 120.0 - self.curtain_vel * 19.0;
        self.curtain_vel += c_acc * dt;
        self.curtain_t = (self.curtain_t + self.curtain_vel * dt).clamp(0.0, 1.0);
        if cd.abs() > 0.002 || self.curtain_vel.abs() > 0.005 {
            moving = true;
        } else {
            self.curtain_t = curtain_target;
            self.curtain_vel = 0.0;
        }

        if let Some(peek) = self.active_peek_addr() {
            self.last_peek_addr = Some(peek);
        }
        let peek_target = if self.active_peek_addr().is_some() {
            1.0
        } else {
            0.0
        };
        let pd = peek_target - self.peek_t;
        let p_acc = pd * 135.0 - self.peek_vel * 20.0;
        self.peek_vel += p_acc * dt;
        self.peek_t = (self.peek_t + self.peek_vel * dt).clamp(0.0, 1.0);
        if pd.abs() > 0.002 || self.peek_vel.abs() > 0.005 {
            moving = true;
        } else {
            self.peek_t = peek_target;
            self.peek_vel = 0.0;
            if peek_target == 0.0 && self.last_peek_addr.is_some() {
                self.last_peek_addr = None;
                self.sync_live_screen_target();
            }
        }

        let vw = f32::from(self.viewport.width).max(800.0);
        let vh = f32::from(self.viewport.height).max(560.0);
        let cam = Camera::for_viewport(vw, vh);
        let base_w = self.panel_w.clamp(360.0, (vw - 80.0).max(400.0));
        let base_h = self.panel_h.clamp(260.0, (vh - 110.0).max(300.0));
        let curtain_w = (vw - 36.0).max(520.0);
        let curtain_h = (vh - 96.0).max(380.0);
        let f_w = lerp_f32(base_w, curtain_w, self.curtain_t);
        let f_h = lerp_f32(base_h, curtain_h, self.curtain_t);
        let f_left = vw * 0.5 - f_w * 0.5;
        let f_top = lerp_f32(vh * 0.50 - f_h * 0.5, 52.0, self.curtain_t);
        let fovea_quad: [Point<f32>; 4] = [
            point(f_left, f_top),
            point(f_left + f_w, f_top),
            point(f_left + f_w, f_top + f_h),
            point(f_left, f_top + f_h),
        ];

        for node in &mut self.nodes {
            let d_th = wrap_angle_diff(node.target_theta - node.theta);
            let d_r = node.target_radius - node.radius;
            let d_y = node.target_elev_y - node.elev_y;
            let d_op = node.target_opacity - node.opacity;

            if d_th.abs() <= 0.002
                && d_r.abs() <= 0.6
                && d_y.abs() <= 0.5
                && d_op.abs() <= 0.005
                && node.theta_vel.abs() <= 0.01
                && node.radius_vel.abs() <= 1.0
                && node.elev_vel.abs() <= 1.0
            {
                node.theta = node.target_theta;
                node.theta_vel = 0.0;
                node.radius = node.target_radius;
                node.radius_vel = 0.0;
                node.elev_y = node.target_elev_y;
                node.elev_vel = 0.0;
                node.opacity = node.target_opacity;
            } else {
                let a_th = d_th * stiffness - node.theta_vel * damping;
                node.theta_vel += a_th * dt;
                node.theta = wrap_angle(node.theta + node.theta_vel * dt);

                let a_r = d_r * stiffness - node.radius_vel * damping;
                node.radius_vel += a_r * dt;
                node.radius += node.radius_vel * dt;

                let a_y = d_y * stiffness - node.elev_vel * damping;
                node.elev_vel += a_y * dt;
                node.elev_y += node.elev_vel * dt;

                node.opacity += d_op * (dt * 7.0).min(1.0);
                moving = true;
            }

            // Compute projected 3D trapezoid and resting slot quad
            let is_focused = self.focused_addr.as_deref() == Some(node.address.as_str());
            let corners_3d =
                cylinder_plane_corners(node.theta, node.radius, node.elev_y, 230.0, 150.0);
            let rest_corners_3d =
                cylinder_plane_corners(node.rest_theta, node.rest_radius, node.rest_elev_y, 230.0, 150.0);
            let mut cyl_quad = [point(0.0, 0.0); 4];
            let mut rest_quad = [point(0.0, 0.0); 4];
            for i in 0..4 {
                cyl_quad[i] = cam.project(corners_3d[i]).unwrap_or(point(0.0, cam.horizon_y));
                rest_quad[i] = cam
                    .project(rest_corners_3d[i])
                    .unwrap_or(point(0.0, cam.horizon_y));
            }
            if is_focused && self.overview_t < 0.05 {
                let approach = (1.0 - (node.theta.abs() / 0.55)).clamp(0.0, 1.0);
                let smooth = approach * approach * (3.0 - 2.0 * approach);
                for i in 0..4 {
                    cyl_quad[i] = lerp_pt(cyl_quad[i], fovea_quad[i], smooth);
                }
            }
            for i in 0..4 {
                node.rendered_quad[i] = lerp_pt(cyl_quad[i], node.overview_quad[i], self.overview_t);
                node.base_quad[i] = lerp_pt(rest_quad[i], node.overview_quad[i], self.overview_t);
            }
            node.depth_z = RING_CENTER_Z - node.radius * node.theta.cos();
        }

        moving
    }

    fn hit_test(&self, cursor: Point<Pixels>) -> Option<String> {
        let p = point(f32::from(cursor.x), f32::from(cursor.y));
        // Iterate front-to-back (smallest depth_z first)
        let mut indices: Vec<usize> = (0..self.nodes.len()).collect();
        indices.sort_by(|&a, &b| {
            self.nodes[a]
                .depth_z
                .partial_cmp(&self.nodes[b].depth_z)
                .unwrap_or(std::cmp::Ordering::Equal)
        });

        for idx in indices {
            let node = &self.nodes[idx];
            if self.overview_t < 0.1
                && self.focused_addr.as_deref() == Some(node.address.as_str())
            {
                continue;
            }
            if point_in_quad(p, &node.rendered_quad)
                || (self.hovered_addr.as_deref() == Some(node.address.as_str())
                    && point_in_quad(p, &node.base_quad))
            {
                return Some(node.address.clone());
            }
        }
        None
    }

    // Actions
    fn on_dismiss_next(
        &mut self,
        _: &DismissAndNext,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.dismiss_and_pull_next(cx);
    }

    fn on_recall(&mut self, _: &RecallDismissed, _window: &mut Window, cx: &mut Context<Self>) {
        self.recall_dismissed(cx);
    }

    fn on_toggle_overview(
        &mut self,
        _: &ToggleOverview,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.overview_mode = !self.overview_mode;
        if self.overview_mode {
            self.curtain_down = false;
        }
        self.recompute_carousel_targets();
        cx.notify();
    }

    fn on_toggle_curtain(
        &mut self,
        _: &ToggleCurtain,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.curtain_down = !self.curtain_down;
        if self.curtain_down {
            self.overview_mode = false;
        }
        cx.notify();
    }

    fn on_toggle_show_tabs(
        &mut self,
        _: &ToggleShowTabs,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.show_chrome_tabs = !self.show_chrome_tabs;
        self.sync_chrome_nodes();
        cx.notify();
    }

    fn on_close_focused_tab(
        &mut self,
        _: &CloseFocusedTab,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(addr) = self.focused_addr.clone()
            && let Some(tab) = self
                .nodes
                .iter()
                .find(|n| n.address == addr)
                .and_then(|n| match &n.origin {
                    NodeOrigin::Chrome(t) => Some(t.clone()),
                    NodeOrigin::Herdr => None,
                })
        {
            self.close_chrome_tab(&tab, cx);
        }
    }

    fn on_simulate_waiting(
        &mut self,
        _: &SimulateWaiting,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.simulate_waiting(cx);
    }

    fn on_refresh(&mut self, _: &RefreshFleet, _window: &mut Window, cx: &mut Context<Self>) {
        self.refresh_now(cx);
    }

    fn clamp_panel_size(&mut self) {
        let w = f32::from(self.viewport.width).max(800.0);
        let h = f32::from(self.viewport.height).max(560.0);
        self.panel_w = self.panel_w.clamp(360.0, (w - 80.0).max(400.0));
        self.panel_h = self.panel_h.clamp(260.0, (h - 110.0).max(300.0));
    }

    fn set_focus_mode(&mut self, mode: FocusMode, cx: &mut Context<Self>) {
        self.focus_mode = mode;
        self.recompute_carousel_targets();
        cx.notify();
    }

    fn adjust_fovea_size(&mut self, dw: f32, dh: f32, cx: &mut Context<Self>) {
        self.panel_w += dw;
        self.panel_h += dh;
        self.clamp_panel_size();
        save_persisted_state(self.panel_w, self.panel_h, Some(self.mono_font_family.as_ref()));
        self.recompute_carousel_targets();
        cx.notify();
    }

    fn cycle_fovea_preset(&mut self, cx: &mut Context<Self>) {
        let w = f32::from(self.viewport.width).max(800.0);
        let h = f32::from(self.viewport.height).max(560.0);
        if self.panel_w < w * 0.55 {
            self.panel_w = w * 0.68;
            self.panel_h = h * 0.70;
        } else if self.panel_w < w * 0.86 {
            self.panel_w = w * 0.94;
            self.panel_h = h - 120.0;
        } else {
            self.panel_w = w * 0.48;
            self.panel_h = h * 0.60;
        }
        self.clamp_panel_size();
        save_persisted_state(self.panel_w, self.panel_h, Some(self.mono_font_family.as_ref()));
        self.recompute_carousel_targets();
        cx.notify();
    }

    fn cycle_mono_font(&mut self, cx: &mut Context<Self>) {
        let fallback_list = [
            "Ubuntu Sans Mono",
            "Aptos Mono",
            "Noto Sans Mono",
            "Ubuntu Mono",
            "Liberation Mono",
            "DejaVu Sans Mono",
        ];
        let choices: Vec<&str> = if self.available_mono_fonts.is_empty() {
            fallback_list.to_vec()
        } else {
            self.available_mono_fonts.iter().map(String::as_str).collect()
        };
        let cur_idx = choices
            .iter()
            .position(|f| *f == self.mono_font_family.as_ref())
            .unwrap_or(0);
        let next = choices[(cur_idx + 1) % choices.len()];
        self.mono_font_family = SharedString::from(next.to_string());
        self.font_initialized = true;
        save_persisted_state(self.panel_w, self.panel_h, Some(next));
        self.send_feedback = Some((format!("Font: {next}").into(), Instant::now()));
        cx.notify();
    }

    fn on_set_deep_focus(&mut self, _: &SetDeepFocus, _window: &mut Window, cx: &mut Context<Self>) {
        self.set_focus_mode(FocusMode::DeepFocus, cx);
    }

    fn on_set_flow(&mut self, _: &SetFlow, _window: &mut Window, cx: &mut Context<Self>) {
        self.set_focus_mode(FocusMode::Flow, cx);
    }

    fn on_set_poll_stack(&mut self, _: &SetPollStack, _window: &mut Window, cx: &mut Context<Self>) {
        self.set_focus_mode(FocusMode::PollStack, cx);
    }

    fn on_shrink_fovea(&mut self, _: &ShrinkFovea, _window: &mut Window, cx: &mut Context<Self>) {
        self.adjust_fovea_size(-80.0, -50.0, cx);
    }

    fn on_expand_fovea(&mut self, _: &ExpandFovea, _window: &mut Window, cx: &mut Context<Self>) {
        self.adjust_fovea_size(80.0, 50.0, cx);
    }

    fn send_chrome_cmd(&self, action: &'static str, tab: &ChromeTab) {
        let (lock, cvar) = &*self.chrome_cmd_queue;
        if let Ok(mut guard) = lock.lock() {
            guard.push_back(ChromeCommand {
                action,
                tab_id: tab.id,
                window_id: tab.window_id,
            });
            cvar.notify_all();
        }
    }

    fn close_chrome_tab(&mut self, tab: &ChromeTab, cx: &mut Context<Self>) {
        self.send_chrome_cmd("close", tab);
        let addr = format!("tab:{}", tab.id);
        self.nodes.retain(|n| n.address != addr);
        self.dismissed_stack.retain(|a| a != &addr);
        if self.focused_addr.as_deref() == Some(addr.as_str()) {
            self.focused_addr = None;
            if let Some(next_addr) = self.next_incoming_address() {
                self.focus_session(next_addr, cx);
                return;
            }
            self.sync_live_screen_target();
        }
        self.recompute_carousel_targets();
        cx.notify();
    }

    fn chrome_snapshot(&self) -> (Vec<ChromeTab>, bool, u64) {
        let Ok(guard) = self.chrome_shared.lock() else {
            return (Vec::new(), false, 0);
        };
        let connected = guard
            .last_seen
            .is_some_and(|t| t.elapsed() < Duration::from_secs(15));
        (guard.tabs.clone(), connected, guard.revision)
    }

    fn related_tabs_for(&self, node: &CarouselNode) -> Vec<(ChromeTab, SharedString)> {
        let (tabs, _, _) = self.chrome_snapshot();
        match_related_tabs(node, self.focused_screen.as_ref(), &tabs)
    }

    fn maybe_auto_bring_tab(&mut self, addr: &str) {
        if !self.auto_bring_tab || self.auto_brought_for_addr.as_deref() == Some(addr) {
            return;
        }
        if let Some(node) = self.nodes.iter().find(|n| n.address == addr)
            && let Some((tab, _)) = self.related_tabs_for(node).first()
        {
            self.send_chrome_cmd("focus", tab);
            self.auto_brought_for_addr = Some(addr.to_string());
        }
    }

    fn on_bring_related_tab(
        &mut self,
        _: &BringRelatedTab,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(addr) = self.focused_addr.as_deref()
            && let Some(node) = self.nodes.iter().find(|n| n.address == addr)
        {
            match &node.origin {
                NodeOrigin::Chrome(tab) => {
                    self.send_chrome_cmd("focus", tab);
                    cx.notify();
                }
                NodeOrigin::Herdr => {
                    if let Some((tab, _)) = self.related_tabs_for(node).first() {
                        self.send_chrome_cmd("focus", tab);
                        cx.notify();
                    }
                }
            }
        }
    }

    fn on_toggle_auto_bring(
        &mut self,
        _: &ToggleAutoBring,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.auto_bring_tab = !self.auto_bring_tab;
        if self.auto_bring_tab
            && let Some(addr) = self.focused_addr.clone()
        {
            self.auto_brought_for_addr = None;
            self.maybe_auto_bring_tab(&addr);
        }
        cx.notify();
    }

    fn resolve_at_target(&self, query: &str) -> Option<String> {
        let q = query.trim_start_matches('@').to_lowercase();
        if q.is_empty() {
            return None;
        }
        // Exact address or exact label first
        if let Some(n) = self.nodes.iter().find(|n| {
            !n.is_chrome()
                && (n.address.to_lowercase() == q || n.label.to_lowercase() == q)
        }) {
            return Some(n.address.clone());
        }
        // Prefix or substring match on label / address / workspace
        self.nodes
            .iter()
            .find(|n| {
                !n.is_chrome()
                    && (n.label.to_lowercase().contains(&q)
                        || n.address.to_lowercase().contains(&q)
                        || n.workspace.to_lowercase().contains(&q))
            })
            .map(|n| n.address.clone())
    }

    fn submit_input(&mut self, cx: &mut Context<Self>) {
        let raw = std::mem::take(&mut self.input_text);
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            cx.notify();
            return;
        }

        let (target_addr, payload) = if trimmed.starts_with('@')
            && let Some((head, rest)) = trimmed.split_once(char::is_whitespace)
            && !rest.trim().is_empty()
        {
            if let Some(resolved) = self.resolve_at_target(head) {
                (resolved, rest.trim().to_string())
            } else {
                self.send_feedback = Some((format!("No terminal matching {head}").into(), Instant::now()));
                cx.notify();
                return;
            }
        } else if let Some(addr) = self.focused_addr.clone().filter(|a| !a.starts_with("tab:")) {
            (addr, trimmed.to_string())
        } else {
            return;
        };

        self.send_feedback = Some((format!("Sending to {target_addr}…").into(), Instant::now()));
        cx.notify();

        cx.spawn(async move |this, cx| {
            let res = cx
                .background_executor()
                .spawn({
                    let target = target_addr.clone();
                    let msg = payload.clone();
                    async move {
                        let out = Command::new("hc")
                            .args(["send", &target, &msg])
                            .output();
                        match out {
                            Ok(o) if o.status.success() => Ok(format!("Sent to {target}")),
                            Ok(o) => Err(format!(
                                "hc send failed: {}",
                                String::from_utf8_lossy(&o.stderr).trim()
                            )),
                            Err(e) => Err(format!("hc send error: {e}")),
                        }
                    }
                })
                .await;

            let _ = this.update(cx, |app, cx| {
                let msg = match res {
                    Ok(ok) => ok,
                    Err(err) => err,
                };
                app.send_feedback = Some((msg.into(), Instant::now()));
                cx.notify();
            });
        })
        .detach();
    }

    fn pixel_to_cell(&self, pos: Point<Pixels>) -> Option<(usize, usize)> {
        let bounds = self.term_bounds.lock().ok().and_then(|g| *g)?;
        let frame = self.vt_frame.as_ref()?;
        if frame.lines.is_empty() {
            return None;
        }
        let rel_x = (f32::from(pos.x - bounds.origin.x) - 10.0).max(0.0);
        let rel_y = (f32::from(pos.y - bounds.origin.y) - 8.0).max(0.0);
        let row = (rel_y / self.term_cell_h.max(12.0))
            .floor()
            .clamp(0.0, (frame.lines.len().saturating_sub(1)) as f32) as usize;
        let max_col = frame.lines[row].plain_cells.len().saturating_sub(1);
        let col = (rel_x / self.term_cell_w.max(6.0))
            .floor()
            .clamp(0.0, max_col as f32) as usize;
        Some((row, col))
    }

    fn normalized_selection(&self) -> Option<((usize, usize), (usize, usize))> {
        let a = self.selection_anchor?;
        let b = self.selection_head?;
        if a == b {
            return None;
        }
        if a.0 < b.0 || (a.0 == b.0 && a.1 <= b.1) {
            Some((a, b))
        } else {
            Some((b, a))
        }
    }

    fn selected_vt_text(&self) -> Option<String> {
        let (start, end) = self.normalized_selection()?;
        let frame = self.vt_frame.as_ref()?;
        let mut out_lines = Vec::new();
        for r in start.0..=end.0.min(frame.lines.len().saturating_sub(1)) {
            let cells = &frame.lines[r].plain_cells;
            if cells.is_empty() {
                out_lines.push(String::new());
                continue;
            }
            let c0 = if r == start.0 {
                start.1.min(cells.len().saturating_sub(1))
            } else {
                0
            };
            let c1 = if r == end.0 {
                end.1.min(cells.len().saturating_sub(1))
            } else {
                cells.len().saturating_sub(1)
            };
            let mut line = String::new();
            for cell in &cells[c0..=c1] {
                line.push_str(cell);
            }
            out_lines.push(line.trim_end().to_string());
        }
        let joined = out_lines.join("\n");
        if joined.is_empty() {
            None
        } else {
            Some(joined)
        }
    }

    fn copy_selection(&mut self, cx: &mut Context<Self>) -> bool {
        let Some(text) = self.selected_vt_text() else {
            return false;
        };
        let char_len = text.chars().count();
        cx.write_to_clipboard(ClipboardItem::new_string(text));
        self.send_feedback = Some((format!("Copied {char_len} chars").into(), Instant::now()));
        cx.notify();
        true
    }

    fn select_word_at(&mut self, row: usize, col: usize) {
        let Some(frame) = self.vt_frame.as_ref() else {
            return;
        };
        let Some(vt_row) = frame.lines.get(row) else {
            return;
        };
        if vt_row.plain_cells.is_empty() {
            return;
        }
        let idx = col.min(vt_row.plain_cells.len() - 1);
        let is_word = |s: &str| {
            s.chars()
                .next()
                .is_some_and(|c| c.is_alphanumeric() || matches!(c, '_' | '-' | '.' | '/' | ':' | '@'))
        };
        if !is_word(&vt_row.plain_cells[idx]) {
            self.selection_anchor = Some((row, idx));
            self.selection_head = Some((row, idx));
            return;
        }
        let mut start = idx;
        while start > 0 && is_word(&vt_row.plain_cells[start - 1]) {
            start -= 1;
        }
        let mut end = idx;
        while end + 1 < vt_row.plain_cells.len() && is_word(&vt_row.plain_cells[end + 1]) {
            end += 1;
        }
        self.selection_anchor = Some((row, start));
        self.selection_head = Some((row, end));
    }

    fn refresh_project_slash_cmds_for(&mut self, addr: &str) {
        let Some(cwd) = self
            .nodes
            .iter()
            .find(|n| n.address == addr && !n.is_chrome())
            .map(|n| n.cwd.to_string())
        else {
            return;
        };
        if cwd != self.project_slash_cmds.0 {
            let loaded = load_project_slash_commands(&cwd);
            self.project_slash_cmds = (cwd, loaded);
        }
    }

    fn sync_slash_query_state(&mut self) {
        let cur_q = extract_live_slash_query(self.focused_screen.as_ref());
        if cur_q != self.slash_last_query {
            self.slash_last_query = cur_q.clone();
            self.slash_selected = 0;
            if self.slash_dismissed_for != cur_q {
                self.slash_dismissed_for = None;
            }
        }
    }

    fn merged_slash_commands(&self) -> Vec<SlashCmd> {
        let mut seen: HashSet<String> = HashSet::new();
        let mut merged = Vec::with_capacity(self.project_slash_cmds.1.len() + self.global_slash_cmds.len());
        for cmd in self
            .project_slash_cmds
            .1
            .iter()
            .chain(self.global_slash_cmds.iter())
        {
            if seen.insert(cmd.name.to_string()) {
                merged.push(cmd.clone());
            }
        }
        merged
    }

    fn active_slash_completions(&self) -> Option<(String, Vec<SlashCmd>)> {
        if self.overview_mode || self.trm_open || self.vt_frame.is_none() {
            return None;
        }
        let focused = self.focused_addr.as_deref()?;
        if focused.starts_with("tab:") {
            return None;
        }
        let query = extract_live_slash_query(self.focused_screen.as_ref())?;
        if self.slash_dismissed_for.as_deref() == Some(query.as_str()) {
            return None;
        }
        let merged = self.merged_slash_commands();
        let matches = filter_slash_commands(&merged, &query, 8);
        if matches.is_empty() {
            None
        } else {
            Some((query, matches))
        }
    }

    fn active_trm_at_completions(
        &self,
    ) -> Option<(String, Vec<(String, SharedString, SharedString, EffectiveStatus)>)> {
        if !self.trm_open {
            return None;
        }
        let trimmed = self.input_text.trim_start();
        if !trimmed.starts_with('@') || trimmed.chars().any(char::is_whitespace) {
            return None;
        }
        let q = trimmed.trim_start_matches('@').to_lowercase();
        let mut matches: Vec<(String, SharedString, SharedString, EffectiveStatus)> = self
            .nodes
            .iter()
            .filter(|n| !n.is_chrome())
            .filter(|n| {
                q.is_empty()
                    || n.label.to_lowercase().contains(&q)
                    || n.address.to_lowercase().contains(&q)
                    || n.workspace.to_lowercase().contains(&q)
            })
            .map(|n| {
                (
                    n.address.clone(),
                    n.label.clone(),
                    n.workspace.clone(),
                    n.effective_status(),
                )
            })
            .collect();
        matches.truncate(8);
        if matches.is_empty() {
            None
        } else {
            Some((trimmed.to_string(), matches))
        }
    }

    fn active_trm_slash_completions(&self) -> Option<(String, Vec<SlashCmd>)> {
        if !self.trm_open {
            return None;
        }
        if self.input_text.ends_with(char::is_whitespace) {
            return None;
        }
        let last_tok = self.input_text.split_whitespace().last()?;
        if !last_tok.starts_with('/') {
            return None;
        }
        let after = last_tok.trim_start_matches('/');
        if !after
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | ':' | '.'))
        {
            return None;
        }
        let merged = self.merged_slash_commands();
        let matches = filter_slash_commands(&merged, last_tok, 8);
        if matches.is_empty() {
            None
        } else {
            Some((last_tok.to_string(), matches))
        }
    }

    fn complete_slash_in_pty(
        &mut self,
        typed: &str,
        chosen: &str,
        submit: bool,
        cx: &mut Context<Self>,
    ) {
        let mut bytes = if chosen.starts_with(typed) {
            chosen.as_bytes()[typed.len()..].to_vec()
        } else {
            let mut b = vec![0x7f; typed.chars().count()];
            b.extend_from_slice(chosen.as_bytes());
            b
        };
        if submit {
            bytes.push(b'\r');
        }
        self.slash_dismissed_for = Some(chosen.to_string());
        self.slash_selected = 0;
        self.send_pty_bytes(&bytes, cx);
        cx.notify();
    }

    fn apply_trm_at_completion(&mut self, label: &str, addr: &str, cx: &mut Context<Self>) {
        let token = if !label.is_empty() && !label.chars().any(char::is_whitespace) {
            label
        } else {
            addr
        };
        self.input_text = format!("@{token} ");
        self.slash_selected = 0;
        cx.notify();
    }

    fn apply_trm_slash_completion(&mut self, typed: &str, chosen: &str, cx: &mut Context<Self>) {
        if let Some(prefix_stripped) = self.input_text.strip_suffix(typed) {
            self.input_text = format!("{prefix_stripped}{chosen} ");
        } else {
            self.input_text.push_str(chosen);
            self.input_text.push(' ');
        }
        self.slash_selected = 0;
        cx.notify();
    }

    fn on_toggle_trm(&mut self, _: &ToggleTrm, _window: &mut Window, cx: &mut Context<Self>) {
        self.trm_open = !self.trm_open;
        if self.trm_open {
            self.quick_find_open = false;
        }
        self.slash_selected = 0;
        cx.notify();
    }

    fn on_toggle_quick_find(
        &mut self,
        _: &ToggleQuickFind,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.quick_find_open = !self.quick_find_open;
        if self.quick_find_open {
            self.quick_find_query.clear();
            self.quick_find_selected = 0;
            self.trm_open = false;
        }
        cx.notify();
    }

    fn fuzzy_subseq_score(haystack: &str, needle: &str) -> Option<i32> {
        if needle.is_empty() {
            return Some(0);
        }
        if haystack == needle {
            return Some(200);
        }
        if haystack.starts_with(needle) {
            return Some(120);
        }
        if haystack.contains(needle) {
            return Some(80);
        }
        let mut needle_chars = needle.chars().peekable();
        let mut consecutive = 0_i32;
        let mut bonus = 0_i32;
        for ch in haystack.chars() {
            if needle_chars.peek() == Some(&ch) {
                needle_chars.next();
                consecutive += 1;
                bonus += consecutive * 3;
                if needle_chars.peek().is_none() {
                    return Some(30 + bonus);
                }
            } else {
                consecutive = 0;
            }
        }
        None
    }

    fn quick_find_matches(&self) -> Vec<CarouselNode> {
        let query = self.quick_find_query.trim().to_ascii_lowercase();
        let status_rank = |st: EffectiveStatus| -> u8 {
            match st {
                EffectiveStatus::Waiting => 0,
                EffectiveStatus::Working => 1,
                EffectiveStatus::Done => 2,
            }
        };
        if query.is_empty() {
            let mut all = self.nodes.clone();
            all.sort_by(|a, b| {
                a.is_chrome()
                    .cmp(&b.is_chrome())
                    .then_with(|| {
                        status_rank(a.effective_status())
                            .cmp(&status_rank(b.effective_status()))
                    })
                    .then_with(|| {
                        a.label
                            .to_ascii_lowercase()
                            .cmp(&b.label.to_ascii_lowercase())
                    })
            });
            return all;
        }

        let tokens: Vec<&str> = query.split_whitespace().collect();
        let mut scored: Vec<(i32, CarouselNode)> = self
            .nodes
            .iter()
            .filter_map(|n| {
                let label_lc = n.label.to_ascii_lowercase();
                let addr_lc = n.address.to_ascii_lowercase();
                let ws_lc = n.workspace.to_ascii_lowercase();
                let kind_lc = n.kind_badge().0.to_ascii_lowercase();
                let st = n.effective_status();
                let status_lc = st.label().to_ascii_lowercase();

                let mut total = 0_i32;
                for tok in &tokens {
                    let best = [
                        Self::fuzzy_subseq_score(&label_lc, tok).map(|s| s + 20),
                        Self::fuzzy_subseq_score(&addr_lc, tok).map(|s| s + 15),
                        Self::fuzzy_subseq_score(&ws_lc, tok).map(|s| s + 8),
                        Self::fuzzy_subseq_score(&kind_lc, tok).map(|s| s + 4),
                        Self::fuzzy_subseq_score(&status_lc, tok),
                    ]
                    .into_iter()
                    .flatten()
                    .max()?;
                    total += best;
                }
                let prio = match st {
                    EffectiveStatus::Waiting => 12,
                    EffectiveStatus::Working => 5,
                    EffectiveStatus::Done => 0,
                };
                Some((total + prio, n.clone()))
            })
            .collect();

        scored.sort_by(|a, b| {
            b.0.cmp(&a.0)
                .then_with(|| {
                    status_rank(a.1.effective_status())
                        .cmp(&status_rank(b.1.effective_status()))
                })
                .then_with(|| {
                    a.1.label
                        .to_ascii_lowercase()
                        .cmp(&b.1.label.to_ascii_lowercase())
                })
        });
        scored.into_iter().map(|(_, n)| n).collect()
    }

    fn send_pty_bytes(&mut self, bytes: &[u8], cx: &mut Context<Self>) {
        self.selection_anchor = None;
        self.selection_head = None;
        self.live_terminal.reset_scrollback();
        if !self.live_terminal.send_bytes(bytes) {
            self.send_feedback = Some(("Connecting live PTY…".into(), Instant::now()));
            self.sync_live_screen_target();
            cx.notify();
        }
    }

    fn on_key_down(&mut self, ev: &KeyDownEvent, _window: &mut Window, cx: &mut Context<Self>) {
        let mods = &ev.keystroke.modifiers;
        let key = ev.keystroke.key.as_str();

        if self.quick_find_open {
            if mods.alt || mods.platform || mods.function {
                return;
            }
            if mods.control && key == "p" {
                // Let the ToggleQuickFind keybinding close the palette cleanly.
                return;
            }
            let matches = self.quick_find_matches();
            if mods.control {
                match key {
                    "n" if !matches.is_empty() => {
                        self.quick_find_selected = (self.quick_find_selected + 1) % matches.len();
                        cx.notify();
                    }
                    "k" if !matches.is_empty() => {
                        self.quick_find_selected =
                            (self.quick_find_selected + matches.len() - 1) % matches.len();
                        cx.notify();
                    }
                    "u" => {
                        self.quick_find_query.clear();
                        self.quick_find_selected = 0;
                        cx.notify();
                    }
                    "v" => {
                        if let Some(item) = cx.read_from_clipboard()
                            && let Some(text) = item.text()
                        {
                            self.quick_find_query.push_str(&text.replace('\n', " "));
                            self.quick_find_selected = 0;
                            cx.notify();
                        }
                    }
                    _ => {}
                }
                cx.stop_propagation();
                return;
            }

            match key {
                "down" if !matches.is_empty() => {
                    self.quick_find_selected = (self.quick_find_selected + 1) % matches.len();
                    cx.notify();
                }
                "up" if !matches.is_empty() => {
                    self.quick_find_selected =
                        (self.quick_find_selected + matches.len() - 1) % matches.len();
                    cx.notify();
                }
                "enter" | "tab" => {
                    self.quick_find_open = false;
                    self.quick_find_query.clear();
                    let sel = self.quick_find_selected.min(matches.len().saturating_sub(1));
                    self.quick_find_selected = 0;
                    if let Some(node) = matches.get(sel) {
                        self.focus_session(node.address.clone(), cx);
                    } else {
                        cx.notify();
                    }
                }
                "escape" => {
                    self.quick_find_open = false;
                    self.quick_find_query.clear();
                    self.quick_find_selected = 0;
                    cx.notify();
                }
                "backspace" => {
                    self.quick_find_query.pop();
                    self.quick_find_selected = 0;
                    cx.notify();
                }
                "space" => {
                    self.quick_find_query.push(' ');
                    self.quick_find_selected = 0;
                    cx.notify();
                }
                _ => {
                    if let Some(ch) = &ev.keystroke.key_char
                        && ch.chars().all(|c| !c.is_control())
                    {
                        self.quick_find_query.push_str(ch);
                        self.quick_find_selected = 0;
                        cx.notify();
                    }
                }
            }
            cx.stop_propagation();
            return;
        }

        if self.overview_mode {
            return;
        }
        if mods.alt || mods.platform || mods.function {
            return;
        }
        let focused_is_herdr = self
            .focused_addr
            .as_deref()
            .is_some_and(|a| !a.starts_with("tab:"));
        if !focused_is_herdr {
            return;
        }

        if self.trm_open {
            if mods.control {
                match key {
                    "v" => {
                        if let Some(item) = cx.read_from_clipboard()
                            && let Some(text) = item.text()
                        {
                            self.input_text.push_str(&text.replace('\n', " "));
                            self.slash_selected = 0;
                            cx.notify();
                        }
                    }
                    "u" => {
                        self.input_text.clear();
                        self.slash_selected = 0;
                        cx.notify();
                    }
                    _ => {}
                }
                cx.stop_propagation();
                return;
            }

            if let Some((_, at_matches)) = self.active_trm_at_completions() {
                match key {
                    "down" => {
                        self.slash_selected = (self.slash_selected + 1) % at_matches.len();
                        cx.stop_propagation();
                        cx.notify();
                        return;
                    }
                    "up" => {
                        self.slash_selected =
                            (self.slash_selected + at_matches.len() - 1) % at_matches.len();
                        cx.stop_propagation();
                        cx.notify();
                        return;
                    }
                    "tab" => {
                        let sel = self.slash_selected.min(at_matches.len() - 1);
                        let (addr, label, _, _) = &at_matches[sel];
                        self.apply_trm_at_completion(label.as_ref(), addr, cx);
                        cx.stop_propagation();
                        return;
                    }
                    _ => {}
                }
            } else if let Some((typed, slash_matches)) = self.active_trm_slash_completions() {
                match key {
                    "down" => {
                        self.slash_selected = (self.slash_selected + 1) % slash_matches.len();
                        cx.stop_propagation();
                        cx.notify();
                        return;
                    }
                    "up" => {
                        self.slash_selected =
                            (self.slash_selected + slash_matches.len() - 1) % slash_matches.len();
                        cx.stop_propagation();
                        cx.notify();
                        return;
                    }
                    "tab" => {
                        let sel = self.slash_selected.min(slash_matches.len() - 1);
                        let chosen = slash_matches[sel].name.to_string();
                        self.apply_trm_slash_completion(&typed, &chosen, cx);
                        cx.stop_propagation();
                        return;
                    }
                    _ => {}
                }
            }

            match key {
                "enter" => {
                    if !self.input_text.trim().is_empty() {
                        self.submit_input(cx);
                    }
                    self.trm_open = false;
                    self.slash_selected = 0;
                    cx.notify();
                }
                "backspace" => {
                    self.input_text.pop();
                    self.slash_selected = 0;
                    cx.notify();
                }
                "escape" => {
                    if !self.input_text.is_empty() {
                        self.input_text.clear();
                    } else {
                        self.trm_open = false;
                    }
                    self.slash_selected = 0;
                    cx.notify();
                }
                "space" => {
                    self.input_text.push(' ');
                    self.slash_selected = 0;
                    cx.notify();
                }
                _ => {
                    if let Some(ch) = &ev.keystroke.key_char
                        && ch.chars().all(|c| !c.is_control())
                    {
                        self.input_text.push_str(ch);
                        self.slash_selected = 0;
                        cx.notify();
                    }
                }
            }
            cx.stop_propagation();
            return;
        }

        if mods.control && key == "c" {
            if mods.shift || self.selected_vt_text().is_some() {
                if self.copy_selection(cx) {
                    self.selection_anchor = None;
                    self.selection_head = None;
                }
                cx.stop_propagation();
                return;
            }
        }

        if mods.control && key == "v" {
            if let Some(item) = cx.read_from_clipboard()
                && let Some(text) = item.text()
            {
                let (_, bracketed_paste, _, _) = self.live_terminal.modes();
                let payload = if bracketed_paste {
                    format!("\x1b[200~{text}\x1b[201~").into_bytes()
                } else {
                    text.into_bytes()
                };
                self.send_pty_bytes(&payload, cx);
            }
            cx.stop_propagation();
            return;
        }

        if !mods.control
            && !mods.shift
            && let Some((query, matches)) = self.active_slash_completions()
        {
            match key {
                "down" => {
                    self.slash_selected = (self.slash_selected + 1) % matches.len();
                    cx.stop_propagation();
                    cx.notify();
                    return;
                }
                "up" => {
                    self.slash_selected = (self.slash_selected + matches.len() - 1) % matches.len();
                    cx.stop_propagation();
                    cx.notify();
                    return;
                }
                "tab" => {
                    let sel = self.slash_selected.min(matches.len() - 1);
                    let chosen = matches[sel].name.to_string();
                    self.complete_slash_in_pty(&query, &chosen, false, cx);
                    cx.stop_propagation();
                    return;
                }
                "enter" => {
                    let sel = self.slash_selected.min(matches.len() - 1);
                    let chosen = matches[sel].name.to_string();
                    self.complete_slash_in_pty(&query, &chosen, true, cx);
                    cx.stop_propagation();
                    return;
                }
                "escape" => {
                    self.slash_dismissed_for = Some(query);
                    self.slash_selected = 0;
                    self.send_pty_bytes(b"\x1b", cx);
                    cx.stop_propagation();
                    cx.notify();
                    return;
                }
                _ => {}
            }
        }

        let (kitty_flags, _, app_cursor, modify_other_keys) = self.live_terminal.modes();
        if let Some(bytes) = encode_pty_key_down(ev, kitty_flags, app_cursor, modify_other_keys) {
            self.send_pty_bytes(&bytes, cx);
            cx.stop_propagation();
        }
    }

    fn on_key_up(&mut self, ev: &KeyUpEvent, _window: &mut Window, cx: &mut Context<Self>) {
        if self.overview_mode || self.trm_open || self.quick_find_open {
            return;
        }
        let mods = &ev.keystroke.modifiers;
        if mods.alt || mods.platform || mods.function {
            return;
        }
        if !self
            .focused_addr
            .as_deref()
            .is_some_and(|a| !a.starts_with("tab:"))
        {
            return;
        }
        let (kitty_flags, _, _, _) = self.live_terminal.modes();
        if let Some(bytes) = encode_pty_key_up(ev, kitty_flags) {
            self.send_pty_bytes(&bytes, cx);
            cx.stop_propagation();
        }
    }

    fn related_cluster_nodes(&self, focused: &CarouselNode) -> Vec<(&'static str, CarouselNode)> {
        if focused.is_chrome() {
            return Vec::new();
        }
        let mut out: Vec<(&'static str, CarouselNode)> = Vec::new();
        let mut seen: HashSet<String> = HashSet::new();
        seen.insert(focused.address.clone());

        if let Some(parent_addr) = focused.parent.as_deref()
            && let Some(p) = self.nodes.iter().find(|n| n.address == parent_addr && !n.is_chrome())
        {
            seen.insert(p.address.clone());
            out.push(("PARENT", p.clone()));
        }

        for n in &self.nodes {
            if !n.is_chrome()
                && !seen.contains(&n.address)
                && n.parent.as_deref() == Some(focused.address.as_str())
            {
                seen.insert(n.address.clone());
                out.push(("CHILD", n.clone()));
                if out.len() >= 6 {
                    return out;
                }
            }
        }

        if let Some(parent_addr) = focused.parent.as_deref() {
            for n in &self.nodes {
                if !n.is_chrome()
                    && !seen.contains(&n.address)
                    && n.parent.as_deref() == Some(parent_addr)
                {
                    seen.insert(n.address.clone());
                    out.push(("PEER", n.clone()));
                    if out.len() >= 6 {
                        return out;
                    }
                }
            }
        }
        out
    }

    fn on_escape(&mut self, _: &EscapeAction, _window: &mut Window, cx: &mut Context<Self>) {
        if self.quick_find_open {
            self.quick_find_open = false;
            self.quick_find_query.clear();
            self.quick_find_selected = 0;
            cx.notify();
        } else if self.overview_mode {
            self.overview_mode = false;
            cx.notify();
        } else if self.curtain_down {
            self.curtain_down = false;
            cx.notify();
        } else {
            self.focused_addr = None;
            self.sync_live_screen_target();
            self.recompute_carousel_targets();
            cx.notify();
        }
    }
}

impl Focusable for HorizonApp {
    fn focus_handle(&self, _cx: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl Render for HorizonApp {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let now = Instant::now();
        let dt = now.duration_since(self.last_frame).as_secs_f32().clamp(0.0005, 0.05);
        self.last_frame = now;
        self.elapsed += dt;
        let _ = window.refresh_interval(cx);

        let vp = window.viewport_size();
        if (f32::from(vp.width) - f32::from(self.viewport.width)).abs() > 1.0
            || (f32::from(vp.height) - f32::from(self.viewport.height)).abs() > 1.0
        {
            self.viewport = vp;
            self.clamp_panel_size();
            self.recompute_carousel_targets();
        }

        let (_, _, chrome_rev) = self.chrome_snapshot();
        if chrome_rev != self.last_chrome_rev {
            self.sync_chrome_nodes();
        }

        let animating = self.step_physics(dt);
        if animating {
            window.request_animation_frame();
        }

        let w = f32::from(self.viewport.width).max(800.0);
        let h = f32::from(self.viewport.height).max(560.0);
        let cam = Camera::for_viewport(w, h);
        let overview_t = self.overview_t;
        let curtain_t = self.curtain_t;
        let tau = self.focus_mode.threshold();
        let focus_accent = self.focus_mode.accent();

        let above_tau_count = self
            .nodes
            .iter()
            .filter(|n| {
                self.focused_addr.as_deref() != Some(n.address.as_str())
                    && !n.is_dismissed_side
                    && n.rank.urgency >= tau
            })
            .count();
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

        let next_addr = self.next_incoming_address();
        let next_node = next_addr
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

        let (chrome_tabs, chrome_connected, _) = self.chrome_snapshot();
        let focused_tabs: Vec<(ChromeTab, SharedString)> = focused_node
            .as_ref()
            .filter(|n| !n.is_chrome())
            .map(|n| match_related_tabs(n, self.focused_screen.as_ref(), &chrome_tabs))
            .unwrap_or_default();

        let cluster_satellites = focused_node
            .as_ref()
            .map(|f| self.related_cluster_nodes(f))
            .unwrap_or_default();

        let base_plane_addrs = self.base_plane_addrs();
        let peek_addr_active = self
            .active_peek_addr()
            .or_else(|| {
                (self.peek_t > 0.01)
                    .then(|| self.last_peek_addr.clone())
                    .flatten()
            })
            .filter(|a| !base_plane_addrs.contains(a) && self.nodes.iter().any(|n| n.address == *a));
        let skip_3d_addrs: Vec<String> = {
            let mut list = base_plane_addrs.clone();
            if self.peek_t >= 0.92
                && let Some(pa) = peek_addr_active.as_ref()
            {
                list.push(pa.clone());
            }
            list
        };

        // Snapshot sorted back-to-front for painter's order, with any hovered card drawn last on top
        let mut draw_nodes = self.nodes.clone();
        let hovered_for_sort = self.hovered_addr.clone();
        draw_nodes.sort_by(|a, b| {
            let a_hov = hovered_for_sort.as_deref() == Some(a.address.as_str());
            let b_hov = hovered_for_sort.as_deref() == Some(b.address.as_str());
            a_hov.cmp(&b_hov).then_with(|| {
                b.depth_z
                    .partial_cmp(&a.depth_z)
                    .unwrap_or(std::cmp::Ordering::Equal)
            })
        });

        // Precompute landscape Gaussian hill peaks under active/waiting nodes
        let peaks: Vec<(Vec3, f32, bool)> = draw_nodes
            .iter()
            .filter(|n| !n.is_chrome() && n.effective_status() != EffectiveStatus::Done)
            .map(|n| {
                let p = Camera::world_pos_on_cylinder(n.theta, n.radius, 0.0);
                let is_wait = n.effective_status() == EffectiveStatus::Waiting;
                (p, if is_wait { 85.0 } else { 36.0 }, is_wait)
            })
            .collect();

        let hovered_addr_copy = self.hovered_addr.clone();
        let skip_3d_copy = skip_3d_addrs.clone();
        let canvas_nodes = draw_nodes.clone();

        // Coplanar Fovea size & position: smoothly expands to Full-Screen Tiled when curtain drops
        let base_w = self.panel_w.clamp(360.0, (w - 80.0).max(400.0));
        let base_h = self.panel_h.clamp(260.0, (h - 110.0).max(300.0));
        let curtain_w = (w - 36.0).max(520.0);
        let curtain_h = (h - 96.0).max(380.0);

        let panel_w = lerp_f32(base_w, curtain_w, curtain_t);
        let panel_h = lerp_f32(base_h, curtain_h, curtain_t);
        let panel_left = w * 0.5 - panel_w * 0.5;
        let panel_top = lerp_f32(h * 0.50 - panel_h * 0.5, 52.0, curtain_t);
        let center_card_alpha = (1.0 - overview_t * 2.5).clamp(0.0, 1.0);

        let focus_theta = focused_node.as_ref().map(|n| n.theta).unwrap_or(0.0);
        let raw_clarify = ((0.10 - focus_theta.abs()) / 0.10).clamp(0.0, 1.0);
        let focus_settle = if base_plane_addrs.len() > 1 {
            1.0
        } else {
            raw_clarify * raw_clarify * (3.0 - 2.0 * raw_clarify)
        };
        let card_alpha = center_card_alpha * focus_settle;
        let card_left = panel_left;
        let allow_vt_resize = self.resize_drag.is_none()
            && (curtain_t <= 0.01 || curtain_t >= 0.99)
            && focus_theta.abs() < 0.05
            && overview_t <= 0.01
            && self.dock_hover_addr.is_none()
            && self.peek_t <= 0.01;

        let mut root = div()
            .id("horizon-root")
            .key_context("Horizon")
            .track_focus(&self.focus_handle)
            .on_key_down(cx.listener(Self::on_key_down))
            .on_key_up(cx.listener(Self::on_key_up))
            .on_action(cx.listener(Self::on_dismiss_next))
            .on_action(cx.listener(Self::on_recall))
            .on_action(cx.listener(Self::on_toggle_overview))
            .on_action(cx.listener(Self::on_toggle_curtain))
            .on_action(cx.listener(Self::on_toggle_show_tabs))
            .on_action(cx.listener(Self::on_close_focused_tab))
            .on_action(cx.listener(Self::on_simulate_waiting))
            .on_action(cx.listener(Self::on_refresh))
            .on_action(cx.listener(Self::on_escape))
            .on_action(cx.listener(Self::on_set_deep_focus))
            .on_action(cx.listener(Self::on_set_flow))
            .on_action(cx.listener(Self::on_set_poll_stack))
            .on_action(cx.listener(Self::on_shrink_fovea))
            .on_action(cx.listener(Self::on_expand_fovea))
            .on_action(cx.listener(Self::on_bring_related_tab))
            .on_action(cx.listener(Self::on_toggle_auto_bring))
            .on_action(cx.listener(Self::on_toggle_trm))
            .on_action(cx.listener(Self::on_toggle_quick_find))
            .on_action(cx.listener(Self::on_toggle_pin_focused))
            .on_action(cx.listener(Self::on_select_related_1))
            .on_action(cx.listener(Self::on_select_related_2))
            .on_action(cx.listener(Self::on_select_related_3))
            .on_action(cx.listener(Self::on_select_related_4))
            .on_action(cx.listener(Self::on_select_related_5))
            .on_action(cx.listener(Self::on_select_related_6))
            .relative()
            .size_full()
            .bg(rgb(0x070a10))
            .text_color(rgb(0xcdd6f4))
            .overflow_hidden()
            .on_mouse_move(cx.listener(|this, ev: &MouseMoveEvent, _, cx| {
                if let Some((edge, start_pos, start_w, start_h)) = this.resize_drag {
                    let dx = f32::from(ev.position.x - start_pos.x);
                    let dy = f32::from(ev.position.y - start_pos.y);
                    // Centered panel: double delta so the dragged edge tracks the cursor
                    match edge {
                        ResizeEdge::Right => this.panel_w = start_w + dx * 2.0,
                        ResizeEdge::Left => this.panel_w = start_w - dx * 2.0,
                        ResizeEdge::Bottom => this.panel_h = start_h + dy * 2.0,
                        ResizeEdge::Top => this.panel_h = start_h - dy * 2.0,
                        ResizeEdge::BottomRight => {
                            this.panel_w = start_w + dx * 2.0;
                            this.panel_h = start_h + dy * 2.0;
                        }
                        ResizeEdge::BottomLeft => {
                            this.panel_w = start_w - dx * 2.0;
                            this.panel_h = start_h + dy * 2.0;
                        }
                    }
                    this.clamp_panel_size();
                    this.recompute_carousel_targets();
                    cx.notify();
                    return;
                }
                if this.dock_hover_addr.is_none() {
                    let hit = this.hit_test(ev.position);
                    if hit != this.hovered_addr {
                        this.hovered_addr = hit;
                        this.recompute_carousel_targets();
                        cx.notify();
                    }
                }
            }))
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(|this, _: &MouseUpEvent, _, cx| {
                    if this.resize_drag.take().is_some() {
                        save_persisted_state(
                            this.panel_w,
                            this.panel_h,
                            Some(this.mono_font_family.as_ref()),
                        );
                    }
                    if this.selecting_mouse {
                        this.selecting_mouse = false;
                        cx.notify();
                    }
                }),
            )
            .on_mouse_up_out(
                MouseButton::Left,
                cx.listener(|this, _: &MouseUpEvent, _, cx| {
                    if this.resize_drag.take().is_some() {
                        save_persisted_state(
                            this.panel_w,
                            this.panel_h,
                            Some(this.mono_font_family.as_ref()),
                        );
                    }
                    if this.selecting_mouse {
                        this.selecting_mouse = false;
                        cx.notify();
                    }
                }),
            )
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, ev: &MouseDownEvent, _, cx| {
                    if let Some(addr) = this.hit_test(ev.position) {
                        this.focus_session(addr, cx);
                    }
                }),
            )
            // Layer 1: Atmospheric sky, 3D topographic contour floor, cylindrical rails, angled planes
            .child(
                canvas(
                    move |_, _, _| {},
                    move |_, _, window, _| {
                        if curtain_t >= 0.98 {
                            return;
                        }
                        // Sky-to-horizon gradient backdrop
                        window.paint_quad(quad(
                            Bounds::new(point(px(0.0), px(0.0)), size(px(w), px(cam.horizon_y + 40.0))),
                            px(0.0),
                            linear_gradient(
                                180.0,
                                linear_color_stop(rgb(0x070a10), 0.0),
                                linear_color_stop(rgb(0x111827), 1.0),
                            ),
                            px(0.0),
                            gpui::transparent_black(),
                            Default::default(),
                        ));

                        // Fade landscape contours smoothly out during Overview zoom
                        let landscape_alpha = 1.0 - overview_t * 0.85;
                        if landscape_alpha > 0.04 {
                            // 12 receding topographic contour ridges
                            for row in 0..12 {
                                let t = row as f32 / 11.0;
                                let z = 280.0 + t * 1120.0;
                                let mut b = PathBuilder::stroke(px(1.1));
                                let mut any_wait_near = false;
                                let mut started = false;

                                for step in 0..=36 {
                                    let u = step as f32 / 36.0;
                                    let x = (u - 0.5) * 2900.0;
                                    let mut y = ((x * 0.0045 + t * 3.0).sin()) * 7.0;

                                    for (pk, amp, is_wait) in &peaks {
                                        let d2 = (x - pk.x).powi(2) + (z - pk.z).powi(2);
                                        let contrib = amp * (-d2 / (180.0 * 180.0)).exp();
                                        y += contrib;
                                        if *is_wait && contrib > 14.0 {
                                            any_wait_near = true;
                                        }
                                    }

                                    if let Some(pt) = cam.project(Vec3::new(x, y, z)) {
                                        let p = point(px(pt.x), px(pt.y));
                                        if !started {
                                            b.move_to(p);
                                            started = true;
                                        } else {
                                            b.line_to(p);
                                        }
                                    }
                                }

                                if started && let Ok(path) = b.build() {
                                    let base: Hsla = if any_wait_near {
                                        rgb(0xfab387).into()
                                    } else {
                                        rgb(0x3b4d70).into()
                                    };
                                    let alpha = (0.34 * (1.0 - t * 0.68)) * landscape_alpha;
                                    window.paint_path(path, base.alpha(alpha));
                                }
                            }

                            // 3 virtual circular floor rails centered at (0, 0, RING_CENTER_Z)
                            for (ring_r, color, width, alpha) in [
                                (500.0, Hsla::from(rgb(0xfab387)), 1.4, 0.28),
                                (565.0, focus_accent, 2.0, 0.45),
                                (615.0, Hsla::from(rgb(0x585b70)), 1.1, 0.16),
                            ] {
                                let mut b = PathBuilder::stroke(px(width));
                                let mut started = false;
                                for step in 0..=40 {
                                    let th = -std::f32::consts::PI
                                        + (step as f32 / 40.0) * std::f32::consts::TAU;
                                    let world = Camera::world_pos_on_cylinder(th, ring_r, 0.0);
                                    if let Some(pt) = cam.project(world) {
                                        let p = point(px(pt.x), px(pt.y));
                                        if !started {
                                            b.move_to(p);
                                            started = true;
                                        } else {
                                            b.line_to(p);
                                        }
                                    }
                                }
                                if started && let Ok(path) = b.build() {
                                    window.paint_path(path, color.alpha(alpha * landscape_alpha));
                                }
                            }
                        }

                        // Depth-sorted angled window planes
                        for node in &canvas_nodes {
                            if overview_t < 0.05
                                && card_alpha > 0.96
                                && skip_3d_copy.iter().any(|a| a == &node.address)
                            {
                                continue;
                            }

                            let q = node.rendered_quad;
                            let px_quad: [Point<Pixels>; 4] = [
                                point(px(q[0].x), px(q[0].y)),
                                point(px(q[1].x), px(q[1].y)),
                                point(px(q[2].x), px(q[2].y)),
                                point(px(q[3].x), px(q[3].y)),
                            ];

                            let status = node.effective_status();
                            let accent = node.accent_color();
                            let is_hovered =
                                hovered_addr_copy.as_deref() == Some(node.address.as_str());
                            let is_next = node.queue_pos == Some(1);

                            // Opaque ramp in Overview mode; depth-weighted opacity on the cylinder
                            let mut op = lerp_f32(node.opacity, 0.94, overview_t);
                            if is_hovered {
                                op = (op + 0.24).min(0.98);
                            }

                            // 1. Glass window body
                            let mut body = PathBuilder::fill();
                            body.add_polygon(&px_quad, true);
                            if let Ok(path) = body.build() {
                                window.paint_path(
                                    path,
                                    Hsla::from(rgb(0x131826)).alpha(op),
                                );
                            }

                            // 2. Titlebar strip (top 17% of the projected plane)
                            let hdr_quad = [
                                px_quad[0],
                                px_quad[1],
                                {
                                    let p = bilerp_quad(&q, 1.0, 0.17);
                                    point(px(p.x), px(p.y))
                                },
                                {
                                    let p = bilerp_quad(&q, 0.0, 0.17);
                                    point(px(p.x), px(p.y))
                                },
                            ];
                            let mut hdr = PathBuilder::fill();
                            hdr.add_polygon(&hdr_quad, true);
                            if let Ok(path) = hdr.build() {
                                window.paint_path(
                                    path,
                                    Hsla::from(rgb(0x1c2336)).alpha((op + 0.08).min(0.98)),
                                );
                            }

                            // 3. Top status glow bar (top 3.5%)
                            let bar_quad = [
                                px_quad[0],
                                px_quad[1],
                                {
                                    let p = bilerp_quad(&q, 1.0, 0.035);
                                    point(px(p.x), px(p.y))
                                },
                                {
                                    let p = bilerp_quad(&q, 0.0, 0.035);
                                    point(px(p.x), px(p.y))
                                },
                            ];
                            let mut bar = PathBuilder::fill();
                            bar.add_polygon(&bar_quad, true);
                            if let Ok(path) = bar.build() {
                                let glow_alpha = if is_hovered || is_next {
                                    (op + 0.15).min(1.0)
                                } else {
                                    lerp_f32(op * 0.78, (op + 0.15).min(1.0), overview_t)
                                };
                                window.paint_path(path, accent.alpha(glow_alpha));
                            }

                            // 4. Perspective-projected miniature content lines so you recognize windows at an angle
                            let hash = node
                                .address
                                .bytes()
                                .fold(17u32, |acc, b| acc.wrapping_mul(31).wrapping_add(b as u32));
                            for line_ix in 0..3 {
                                let v = 0.28 + line_ix as f32 * 0.16;
                                let len = 0.35 + (((hash >> (line_ix * 3)) & 7) as f32 / 7.0) * 0.48;
                                let p0 = bilerp_quad(&q, 0.10, v);
                                let p1 = bilerp_quad(&q, (0.10 + len).min(0.88), v);
                                let mut lb = PathBuilder::stroke(px(1.6));
                                lb.move_to(point(px(p0.x), px(p0.y)));
                                lb.line_to(point(px(p1.x), px(p1.y)));
                                if let Ok(path) = lb.build() {
                                    let line_color: Hsla = if line_ix == 2 && status == EffectiveStatus::Waiting {
                                        accent
                                    } else {
                                        rgb(0x6c7086).into()
                                    };
                                    let line_alpha = if is_hovered || is_next {
                                        op * 0.72
                                    } else {
                                        op * lerp_f32(0.45, 0.72, overview_t)
                                    };
                                    window.paint_path(path, line_color.alpha(line_alpha));
                                }
                            }

                            // 5. Crisp border stroke
                            let mut border = PathBuilder::stroke(px(if is_hovered {
                                2.6
                            } else if is_next {
                                1.9
                            } else {
                                1.0
                            }));
                            border.add_polygon(&px_quad, true);
                            if let Ok(path) = border.build() {
                                let stroke_col: Hsla = if is_hovered {
                                    rgb(0x61afef).into()
                                } else if is_next {
                                    rgb(0xf9e2af).into()
                                } else {
                                    accent
                                };
                                window.paint_path(
                                    path,
                                    stroke_col.alpha(if is_hovered || is_next {
                                        0.96
                                    } else {
                                        op * lerp_f32(0.55, 0.85, overview_t)
                                    }),
                                );
                            }
                        }
                    },
                )
                .size_full(),
            );

        // Layer 2A: Compact floating labels & raised hover wing card
        if curtain_t < 0.96 {
            let fovea_x0 = panel_left;
            let fovea_x1 = panel_left + panel_w;
            for node in &draw_nodes {
                if overview_t < 0.05 && skip_3d_addrs.iter().any(|a| a == &node.address) && card_alpha > 0.90 {
                    continue;
                }
                let q = node.rendered_quad;
                let top_mid = lerp_pt(q[0], q[1], 0.5);
                let width_px = (q[1].x - q[0].x).abs();
                if width_px < 42.0 {
                    continue;
                }

                let accent = node.accent_color();
                let op = lerp_f32(node.opacity, 0.96, overview_t);
                let is_hovered = self.hovered_addr.as_deref() == Some(node.address.as_str());

                if overview_t > 0.55 {
                    // Full readable card overlay when zoomed out into Overview
                    let tile_h = (q[3].y - q[0].y).abs();
                    root = root.child(
                        div()
                            .absolute()
                            .left(px(q[0].x + 6.0))
                            .top(px(q[0].y + 8.0))
                            .w(px((width_px - 12.0).max(40.0)))
                            .h(px((tile_h - 14.0).max(28.0)))
                            .opacity(((overview_t - 0.55) / 0.45).clamp(0.0, 1.0))
                            .flex()
                            .flex_col()
                            .justify_between()
                            .p_1p5()
                            .child(
                                div()
                                    .flex()
                                    .justify_between()
                                    .items_center()
                                    .child(
                                        div()
                                            .text_xs()
                                            .font_weight(gpui::FontWeight::BOLD)
                                            .text_color(rgb(0xcdd6f4))
                                            .child(node.label.clone()),
                                    )
                                    .child(
                                        div()
                                            .text_xs()
                                            .text_color(accent)
                                            .child(node.address.clone()),
                                    ),
                            )
                            .child(
                                div()
                                    .text_xs()
                                    .text_color(rgb(0xa6adc8))
                                    .child(format!("{} · {}", node.kind_badge().0, node.workspace)),
                            )
                            .child(
                                div()
                                    .text_xs()
                                    .text_color(rgb(0x7f849c))
                                    .child(node.rank.reason.clone()),
                            ),
                    );
                } else if is_hovered {
                    // Raised hover wing card positioned cleanly outside `[fovea_x0, fovea_x1]`
                    let (kind_tag, kind_col) = node.kind_badge();
                    let st = node.effective_status();
                    let card_w = 256.0_f32;
                    let left_space = fovea_x0 - if self.dock_open { 268.0 } else { 14.0 };
                    let right_space = (w - 14.0) - fovea_x1;
                    let card_x = if top_mid.x < w * 0.5 && left_space >= 180.0 {
                        let lo = if self.dock_open { 268.0 } else { 14.0 };
                        let hi = (fovea_x0 - card_w - 12.0).max(lo);
                        (top_mid.x - card_w * 0.5).clamp(lo, hi)
                    } else if right_space >= 180.0 {
                        let lo = fovea_x1 + 12.0;
                        let hi = (w - card_w - 14.0).max(lo);
                        (top_mid.x - card_w * 0.5).clamp(lo, hi)
                    } else {
                        (top_mid.x - card_w * 0.5).clamp(14.0, (w - card_w - 14.0).max(14.0))
                    };
                    let card_y = (top_mid.y - 82.0).clamp(52.0, (h - 140.0).max(52.0));

                    root = root.child(
                        div()
                            .absolute()
                            .left(px(card_x))
                            .top(px(card_y))
                            .w(px(card_w))
                            .p_2p5()
                            .rounded_lg()
                            .bg(rgb(0x111726))
                            .border_1()
                            .border_color(rgb(0x61afef))
                            .flex()
                            .flex_col()
                            .gap_1()
                            .child(
                                div()
                                    .flex()
                                    .justify_between()
                                    .items_center()
                                    .gap_1p5()
                                    .child(
                                        div()
                                            .flex()
                                            .items_center()
                                            .gap_1p5()
                                            .child(div().size_2().rounded_full().bg(st.color()))
                                            .child(
                                                div()
                                                    .px_1()
                                                    .rounded_sm()
                                                    .bg(rgb(0x1c2130))
                                                    .text_xs()
                                                    .font_weight(FontWeight::BOLD)
                                                    .text_color(kind_col)
                                                    .child(kind_tag),
                                            )
                                            .child(
                                                div()
                                                    .text_xs()
                                                    .font_weight(FontWeight::BOLD)
                                                    .text_color(rgb(0xffffff))
                                                    .child(node.label.clone()),
                                            ),
                                    )
                                    .child(
                                        div()
                                            .text_xs()
                                            .text_color(rgb(0x89b4fa))
                                            .child(node.address.clone()),
                                    ),
                            )
                            .child(
                                div()
                                    .text_xs()
                                    .text_color(rgb(0xa6adc8))
                                    .overflow_hidden()
                                    .child(format!("{} · {}", st.label(), node.workspace)),
                            )
                            .child(
                                div()
                                    .text_xs()
                                    .text_color(rgb(0x7f849c))
                                    .child("Click to open in Fovea"),
                            ),
                    );
                } else if op > 0.36 || node.queue_pos == Some(1) {
                    // Sleek header badge on prominent circular ring planes
                    let (kind_tag, kind_col) = node.kind_badge();
                    let tag_w = width_px.clamp(110.0, 195.0);
                    let tag_text = if let Some(qpos) = node.queue_pos
                        && qpos <= 3
                    {
                        format!("#{qpos} {}", node.label)
                    } else {
                        node.label.to_string()
                    };
                    root = root.child(
                        div()
                            .absolute()
                            .left(px((top_mid.x - tag_w * 0.5).clamp(8.0, w - tag_w - 8.0)))
                            .top(px((top_mid.y - 22.0).max(48.0)))
                            .w(px(tag_w))
                            .px_2()
                            .py_0p5()
                            .rounded_sm()
                            .bg(rgb(0x111622))
                            .border_1()
                            .border_color(accent.alpha(0.6))
                            .opacity((op + 0.15).min(0.95) * (1.0 - overview_t * 1.8).clamp(0.0, 1.0))
                            .flex()
                            .items_center()
                            .gap_1p5()
                            .child(div().size_1p5().rounded_full().bg(accent))
                            .child(
                                div()
                                    .px_1()
                                    .rounded_sm()
                                    .bg(rgb(0x1b2234))
                                    .text_xs()
                                    .font_weight(FontWeight::BOLD)
                                    .text_color(kind_col)
                                    .child(kind_tag),
                            )
                            .child(
                                div()
                                    .flex_1()
                                    .text_xs()
                                    .text_color(rgb(0xcdd6f4))
                                    .overflow_hidden()
                                    .child(tag_text),
                            ),
                    );
                }
            }
        }

        // Layer 2B: Top-left & Top-right HUDs
        let mut focus_pill = div()
            .flex()
            .items_center()
            .gap_1()
            .p_0p5()
            .rounded_md()
            .bg(rgb(0x0b0e16))
            .border_1()
            .border_color(rgb(0x23293a));
        for mode in FocusMode::ALL {
            let active = self.focus_mode == mode;
            let accent = mode.accent();
            focus_pill = focus_pill.child(
                div()
                    .id(mode.short_label())
                    .px_2()
                    .py_0p5()
                    .rounded_sm()
                    .cursor_pointer()
                    .text_xs()
                    .bg(if active { accent.alpha(0.22) } else { Hsla::transparent_black() })
                    .text_color(if active { accent } else { rgb(0x7f849c).into() })
                    .hover(|s| s.text_color(rgb(0xcdd6f4)))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.set_focus_mode(mode, cx);
                    }))
                    .child(mode.short_label()),
            );
        }

        root = root
            .child(
                div()
                    .absolute()
                    .top_3()
                    .left_4()
                    .px_3()
                    .py_1p5()
                    .rounded_lg()
                    .bg(rgb(0x111622))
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
                            .child("HORIZON"),
                    )
                    .child(focus_pill)
                    .child(div().text_xs().text_color(rgb(0xa6adc8)).child(format!(
                        "{} above τ · {} live · {} · {} wait · {} work",
                        above_tau_count,
                        self.nodes.len(),
                        self.machines_summary,
                        waiting_count,
                        working_count,
                    )))
                    .child(
                        div()
                            .id("hud-chrome-toggle")
                            .px_2()
                            .py_0p5()
                            .rounded_sm()
                            .bg(rgb(0x0b0e16))
                            .border_1()
                            .border_color(if chrome_connected && self.show_chrome_tabs {
                                rgb(0x94e2d5)
                            } else if chrome_connected {
                                rgb(0xa6e3a1)
                            } else {
                                rgb(0x313244)
                            })
                            .cursor_pointer()
                            .text_xs()
                            .text_color(if chrome_connected {
                                rgb(0x94e2d5)
                            } else {
                                rgb(0x6c7086)
                            })
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.show_chrome_tabs = !this.show_chrome_tabs;
                                this.sync_chrome_nodes();
                                cx.notify();
                            }))
                            .child(if chrome_connected {
                                let state = if self.show_chrome_tabs { "on wall" } else { "hidden" };
                                format!("Chrome: {} tabs ({state})", chrome_tabs.len())
                            } else {
                                "Chrome: load chrome-bridge/".to_string()
                            }),
                    ),
            )
            .child(
                div()
                    .absolute()
                    .top_3()
                    .right_4()
                    .flex()
                    .items_center()
                    .gap_2()
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .when_some(next_node, |el, next| {
                        let next_addr = next.address.clone();
                        let dot_col = next.accent_color();
                        el.child(
                            div()
                                .id("hud-next-left")
                                .px_3()
                                .py_1p5()
                                .rounded_lg()
                                .bg(rgb(0x111622))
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
                                .child(div().size_2().rounded_full().bg(dot_col))
                                .child(
                                    div()
                                        .text_xs()
                                        .text_color(rgb(0x9399b2))
                                        .child("Incoming Left:"),
                                )
                                .child(
                                    div()
                                        .text_xs()
                                        .font_weight(gpui::FontWeight::SEMIBOLD)
                                        .text_color(rgb(0xcdd6f4))
                                        .child(format!("{} ({})", next.label, next.address)),
                                ),
                        )
                    })
                    .child(horizon_btn(
                        "hud-curtain",
                        if self.curtain_down {
                            "Pull Back Curtain (Alt+F)"
                        } else {
                            "Full-Screen Curtain (Alt+F)"
                        },
                        self.curtain_down,
                        cx.listener(|this, _, _, cx| {
                            this.curtain_down = !this.curtain_down;
                            if this.curtain_down {
                                this.overview_mode = false;
                            }
                            cx.notify();
                        }),
                    ))
                    .child(horizon_btn(
                        "hud-overview",
                        if self.overview_mode {
                            "Return to Fovea (Alt+O)"
                        } else {
                            "Overview Grid (Alt+O)"
                        },
                        self.overview_mode,
                        cx.listener(|this, _, _, cx| {
                            this.overview_mode = !this.overview_mode;
                            if this.overview_mode {
                                this.curtain_down = false;
                            }
                            this.recompute_carousel_targets();
                            cx.notify();
                        }),
                    )),
            );

        // Layer 2B.5: Opaque Curtain behind active Fovea when curtain is dropped
        if curtain_t > 0.01 && center_card_alpha > 0.05 {
            root = root.child(
                div()
                    .absolute()
                    .inset_0()
                    .bg(Hsla::from(rgb(0x05070b)).alpha(curtain_t * 0.96 * center_card_alpha))
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation()),
            );
        }

        // Layer 2C: Resizable Coplanar Fovea Plane (1 card centered, or up to 4 pinned cards sharing space equally + side-by-side hover peek)
        if card_alpha > 0.04 {
            let dock_clear_x = lerp_f32(if self.dock_open { 268.0 } else { 18.0 }, 18.0, curtain_t);
            let stage_x = dock_clear_x;
            let stage_y = panel_top;
            let stage_w = (w - dock_clear_x - 20.0).max(520.0);
            let stage_h = panel_h;

            let multi_or_pinned = base_plane_addrs.len() > 1
                || (!self.pinned_addrs.is_empty() && !base_plane_addrs.is_empty());

            // Build (node_opt, (x, y, w, h), alpha, is_focused, is_peek, is_pinned) slots
            enum PlaneSlotKind {
                Focused(Option<CarouselNode>),
                Secondary {
                    node: CarouselNode,
                    is_peek: bool,
                    is_pinned: bool,
                },
            }
            let mut plane_slots: Vec<(PlaneSlotKind, (f32, f32, f32, f32), f32)> = Vec::new();
            let mut primary_rect = (card_left.max(dock_clear_x), panel_top, panel_w.min(stage_w), panel_h);

            if base_plane_addrs.is_empty() {
                plane_slots.push((PlaneSlotKind::Focused(None), primary_rect, card_alpha));
            } else if base_plane_addrs.len() == 1 {
                let addr0 = &base_plane_addrs[0];
                let n0 = self.nodes.iter().find(|n| &n.address == addr0).cloned();
                let rect0 = if let Some(ref pa) = peek_addr_active
                    && self.peek_t > 0.005
                {
                    let two = compute_equal_plane_rects(2, stage_x, stage_y, stage_w, stage_h);
                    let interpolated0 = lerp_rect(primary_rect, two[0], self.peek_t);
                    primary_rect = interpolated0;
                    if let Some(p_node) = self.nodes.iter().find(|n| &n.address == pa).cloned() {
                        let start_peek = (
                            two[1].0 + 48.0,
                            two[1].1 + 36.0,
                            two[1].2 * 0.94,
                            two[1].3 * 0.94,
                        );
                        let peek_rect = lerp_rect(start_peek, two[1], self.peek_t);
                        plane_slots.push((
                            PlaneSlotKind::Secondary {
                                node: p_node,
                                is_peek: true,
                                is_pinned: false,
                            },
                            peek_rect,
                            card_alpha * self.peek_t,
                        ));
                    }
                    interpolated0
                } else {
                    primary_rect
                };
                let is_f = self.focused_addr.as_deref() == Some(addr0.as_str());
                let kind0 = if is_f || n0.is_none() {
                    PlaneSlotKind::Focused(n0)
                } else if let Some(node) = n0 {
                    PlaneSlotKind::Secondary {
                        node,
                        is_peek: false,
                        is_pinned: self.is_pinned(addr0),
                    }
                } else {
                    PlaneSlotKind::Focused(None)
                };
                plane_slots.insert(0, (kind0, rect0, card_alpha));
            } else {
                let n_base = base_plane_addrs.len();
                let has_peek = peek_addr_active.is_some() && self.peek_t > 0.005 && n_base < 4;
                let base_rects = compute_equal_plane_rects(n_base, stage_x, stage_y, stage_w, stage_h);
                let target_rects = if has_peek {
                    compute_equal_plane_rects(n_base + 1, stage_x, stage_y, stage_w, stage_h)
                } else {
                    base_rects.clone()
                };
                for (idx, addr) in base_plane_addrs.iter().enumerate() {
                    let r = if has_peek {
                        lerp_rect(base_rects[idx], target_rects[idx], self.peek_t)
                    } else {
                        base_rects[idx]
                    };
                    let is_f = self.focused_addr.as_deref() == Some(addr.as_str());
                    if is_f {
                        primary_rect = r;
                    }
                    if let Some(node) = self.nodes.iter().find(|n| &n.address == addr).cloned() {
                        let kind = if is_f {
                            PlaneSlotKind::Focused(Some(node))
                        } else {
                            PlaneSlotKind::Secondary {
                                node,
                                is_peek: false,
                                is_pinned: self.is_pinned(addr),
                            }
                        };
                        plane_slots.push((kind, r, card_alpha));
                    }
                }
                if has_peek
                    && let Some(pa) = peek_addr_active.as_ref()
                    && let Some(p_node) = self.nodes.iter().find(|n| &n.address == pa).cloned()
                {
                    let dst = target_rects[n_base];
                    let start_peek = (dst.0 + 42.0, dst.1 + 30.0, dst.2 * 0.94, dst.3 * 0.94);
                    plane_slots.push((
                        PlaneSlotKind::Secondary {
                            node: p_node,
                            is_peek: true,
                            is_pinned: false,
                        },
                        lerp_rect(start_peek, dst, self.peek_t),
                        card_alpha * self.peek_t,
                    ));
                }
            }

            let compact_font = plane_slots.len() >= 3;
            let show_single_resize =
                curtain_t < 0.25 && !multi_or_pinned && self.peek_t < 0.05 && plane_slots.len() == 1;

            for (kind, (sx, sy, sw, sh), slot_alpha) in plane_slots {
                if slot_alpha <= 0.02 {
                    continue;
                }
                match kind {
                    PlaneSlotKind::Focused(f_opt) => {
                        let mut card = div()
                            .absolute()
                            .left(px(sx))
                            .top(px(sy))
                            .w(px(sw))
                            .h(px(sh))
                            .rounded_xl()
                            .bg(rgb(0x13161b))
                            .border_1()
                            .border_color(match f_opt.as_ref() {
                                Some(_) if base_plane_addrs.len() > 1 => rgb(0x61afef).into(),
                                Some(n) => n.accent_color().alpha(0.65),
                                None => rgb(0x323844).into(),
                            })
                            .shadow_lg()
                            .when(slot_alpha < 0.995, |el| el.opacity(slot_alpha))
                            .overflow_hidden()
                            .flex()
                            .flex_col()
                            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                            .on_mouse_move(cx.listener(|this, _, _, cx| {
                                cx.stop_propagation();
                                if this.dock_hover_addr.is_none() && this.hovered_addr.is_some() {
                                    this.hovered_addr = None;
                                    this.recompute_carousel_targets();
                                    cx.notify();
                                }
                            }))
                            .child(match f_opt {
                                Some(node) => self.render_focused_card(
                                    node,
                                    children_of_focused.clone(),
                                    focused_tabs.clone(),
                                    chrome_connected,
                                    curtain_t,
                                    allow_vt_resize,
                                    cx,
                                ),
                                None => self.render_empty_card(cx),
                            });

                        if show_single_resize {
                            card = card
                                .child(resize_strip(
                                    "resize-left",
                                    CursorStyle::ResizeLeftRight,
                                    ResizeEdge::Left,
                                    cx,
                                ))
                                .child(resize_strip(
                                    "resize-right",
                                    CursorStyle::ResizeLeftRight,
                                    ResizeEdge::Right,
                                    cx,
                                ))
                                .child(resize_strip(
                                    "resize-top",
                                    CursorStyle::ResizeUpDown,
                                    ResizeEdge::Top,
                                    cx,
                                ))
                                .child(resize_strip(
                                    "resize-bottom",
                                    CursorStyle::ResizeUpDown,
                                    ResizeEdge::Bottom,
                                    cx,
                                ))
                                .child(corner_grip(
                                    "resize-br",
                                    CursorStyle::ResizeUpRightDownLeft,
                                    ResizeEdge::BottomRight,
                                    cx,
                                ))
                                .child(corner_grip(
                                    "resize-bl",
                                    CursorStyle::ResizeUpLeftDownRight,
                                    ResizeEdge::BottomLeft,
                                    cx,
                                ));
                        }
                        root = root.child(card);
                    }
                    PlaneSlotKind::Secondary {
                        node,
                        is_peek,
                        is_pinned,
                    } => {
                        let border_col: Hsla = if is_peek {
                            rgb(0x61afef).into()
                        } else if is_pinned {
                            rgb(0xf9e2af).into()
                        } else {
                            node.accent_color().alpha(0.55)
                        };
                        root = root.child(
                            div()
                                .absolute()
                                .left(px(sx))
                                .top(px(sy))
                                .w(px(sw))
                                .h(px(sh))
                                .rounded_xl()
                                .bg(rgb(0x13161b))
                                .border_1()
                                .border_color(border_col)
                                .shadow_lg()
                                .when(slot_alpha < 0.995, |el| el.opacity(slot_alpha))
                                .overflow_hidden()
                                .flex()
                                .flex_col()
                                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                                .on_mouse_move(cx.listener(|this, _, _, cx| {
                                    cx.stop_propagation();
                                    if this.dock_hover_addr.is_none() && this.hovered_addr.is_some() {
                                        this.hovered_addr = None;
                                        this.recompute_carousel_targets();
                                        cx.notify();
                                    }
                                }))
                                .child(self.render_plane_secondary_card(
                                    node,
                                    is_peek,
                                    is_pinned,
                                    compact_font,
                                    cx,
                                )),
                        );
                    }
                }
            }

            // Orbiting Satellite Cluster: only when centered single-card Fovea without hover-peek
            if !cluster_satellites.is_empty()
                && curtain_t < 0.35
                && overview_t < 0.15
                && base_plane_addrs.len() <= 1
                && self.peek_t < 0.08
            {
                let sat_w = 248.0_f32;
                let sat_h = 84.0_f32;
                let sat_gap = 12.0_f32;
                let dock_clear = if self.dock_open { 264.0 } else { 12.0 };
                let left_fits = primary_rect.0 - sat_w - 16.0 >= dock_clear;
                let right_fits = primary_rect.0 + primary_rect.2 + 16.0 + sat_w <= w - 12.0;
                let sat_alpha = card_alpha * (1.0 - curtain_t * 2.5).clamp(0.0, 1.0);

                if left_fits || right_fits {
                    let mut left_sats = Vec::new();
                    let mut right_sats = Vec::new();
                    for (idx, (rel, sat)) in cluster_satellites.into_iter().enumerate() {
                        let num = idx + 1;
                        if left_fits && (!right_fits || idx % 2 == 0) {
                            if left_sats.len() < 3 {
                                left_sats.push((num, rel, sat));
                            } else if right_fits {
                                right_sats.push((num, rel, sat));
                            }
                        } else if right_fits && right_sats.len() < 3 {
                            right_sats.push((num, rel, sat));
                        }
                    }

                    for (side_x, list) in [
                        (primary_rect.0 - sat_w - 16.0, left_sats),
                        (primary_rect.0 + primary_rect.2 + 16.0, right_sats),
                    ] {
                        if list.is_empty() {
                            continue;
                        }
                        let total_h =
                            list.len() as f32 * sat_h + list.len().saturating_sub(1) as f32 * sat_gap;
                        let start_y = (primary_rect.1 + primary_rect.3 * 0.5 - total_h * 0.5)
                            .clamp(56.0, h - total_h - 48.0);
                        for (i, (num, rel, sat)) in list.into_iter().enumerate() {
                            let sy = start_y + i as f32 * (sat_h + sat_gap);
                            let sat_addr = sat.address.clone();
                            let sat_accent = sat.accent_color();
                            let (kind_tag, kind_col) = sat.kind_badge();
                            let sat_status = sat.effective_status();
                            root = root.child(
                                div()
                                    .id(SharedString::from(format!("sat-{sat_addr}")))
                                    .absolute()
                                    .left(px(side_x))
                                    .top(px(sy))
                                    .w(px(sat_w))
                                    .h(px(sat_h))
                                    .p_2p5()
                                    .rounded_lg()
                                    .bg(rgb(0x11151d))
                                    .border_1()
                                    .border_color(sat_accent.alpha(0.55))
                                    .opacity(sat_alpha)
                                    .cursor_pointer()
                                    .hover(|s| s.bg(rgb(0x19202e)).border_color(rgb(0x61afef)))
                                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        this.focus_session(sat_addr.clone(), cx);
                                    }))
                                    .flex()
                                    .flex_col()
                                    .justify_between()
                                    .child(
                                        div()
                                            .flex()
                                            .justify_between()
                                            .items_center()
                                            .gap_1()
                                            .child(
                                                div()
                                                    .flex()
                                                    .items_center()
                                                    .gap_1()
                                                    .child(
                                                        div()
                                                            .px_1p5()
                                                            .rounded_sm()
                                                            .bg(rgb(0x253554))
                                                            .text_xs()
                                                            .font_weight(FontWeight::BOLD)
                                                            .text_color(rgb(0xf9e2af))
                                                            .child(format!("Alt+{num}")),
                                                    )
                                                    .child(
                                                        div()
                                                            .px_1()
                                                            .rounded_sm()
                                                            .bg(rgb(0x1a2234))
                                                            .text_xs()
                                                            .font_weight(FontWeight::BOLD)
                                                            .text_color(rgb(0x89b4fa))
                                                            .child(rel),
                                                    )
                                                    .child(
                                                        div()
                                                            .px_1()
                                                            .rounded_sm()
                                                            .bg(rgb(0x1a1e28))
                                                            .text_xs()
                                                            .font_weight(FontWeight::BOLD)
                                                            .text_color(kind_col)
                                                            .child(kind_tag),
                                                    ),
                                            )
                                            .child(
                                                div()
                                                    .flex()
                                                    .items_center()
                                                    .gap_1()
                                                    .child(
                                                        div()
                                                            .size_1p5()
                                                            .rounded_full()
                                                            .bg(sat_status.color()),
                                                    )
                                                    .child(
                                                        div()
                                                            .text_xs()
                                                            .text_color(sat_status.color())
                                                            .child(sat_status.label()),
                                                    ),
                                            ),
                                    )
                                    .child(
                                        div()
                                            .text_sm()
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .text_color(rgb(0xd4dae6))
                                            .overflow_hidden()
                                            .child(format!("{} ({})", sat.label, sat.address)),
                                    )
                                    .child(
                                        div()
                                            .text_xs()
                                            .text_color(rgb(0x7f849c))
                                            .overflow_hidden()
                                            .child(sat.workspace),
                                    ),
                            );
                        }
                    }
                } else {
                    // Wide Fovea fallback: dock satellite pills neatly above the card
                    let mut strip = div()
                        .absolute()
                        .left(px(primary_rect.0))
                        .top(px((primary_rect.1 - 42.0).max(48.0)))
                        .w(px(primary_rect.2))
                        .opacity(sat_alpha)
                        .flex()
                        .items_center()
                        .gap_2()
                        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation());
                    for (idx, (rel, sat)) in cluster_satellites.into_iter().enumerate() {
                        let num = idx + 1;
                        let sat_addr = sat.address.clone();
                        let (kind_tag, kind_col) = sat.kind_badge();
                        let sat_status = sat.effective_status();
                        strip = strip.child(
                            div()
                                .id(SharedString::from(format!("sat-top-{sat_addr}")))
                                .px_2()
                                .py_1()
                                .rounded_md()
                                .bg(rgb(0x11151d))
                                .border_1()
                                .border_color(sat_status.color().alpha(0.5))
                                .cursor_pointer()
                                .hover(|s| s.bg(rgb(0x19202e)))
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.focus_session(sat_addr.clone(), cx);
                                }))
                                .flex()
                                .items_center()
                                .gap_1p5()
                                .child(
                                    div()
                                        .px_1()
                                        .rounded_sm()
                                        .bg(rgb(0x253554))
                                        .text_xs()
                                        .font_weight(FontWeight::BOLD)
                                        .text_color(rgb(0xf9e2af))
                                        .child(format!("Alt+{num}")),
                                )
                                .child(
                                    div()
                                        .text_xs()
                                        .font_weight(FontWeight::BOLD)
                                        .text_color(rgb(0x89b4fa))
                                        .child(rel),
                                )
                                .child(
                                    div()
                                        .text_xs()
                                        .font_weight(FontWeight::BOLD)
                                        .text_color(kind_col)
                                        .child(kind_tag),
                                )
                                .child(
                                    div()
                                        .text_xs()
                                        .text_color(rgb(0xd4dae6))
                                        .child(format!("{} ({})", sat.label, sat.address)),
                                ),
                        );
                    }
                    root = root.child(strip);
                }
            }
        }

        // Layer 2C.5: Left-side Card & Window Index Rail
        if curtain_t < 0.5 && overview_t < 0.5 {
            root = root.child(self.render_left_dock(h, next_addr.as_deref(), cx));
        }

        // Layer 2D: Bottom control bar
        root = root.child(
            div()
                .absolute()
                .bottom_3()
                .left(px((w * 0.5 - 460.0).max(16.0)))
                .w(px(920.0))
                .flex()
                .justify_center()
                .child(
                    div()
                        .px_3()
                        .py_1()
                        .rounded_full()
                        .bg(rgb(0x111622))
                        .border_1()
                        .border_color(rgb(0x283044))
                        .text_xs()
                        .text_color(rgb(0x7f849c))
                        .child(
                            "Alt+G: Go  ·  Alt+I: Pin (≤4)  ·  Alt+N/→: Next  ·  Alt+P/←: Recall  ·  Alt+F: Curtain  ·  Alt+O: Overview  ·  Alt+T: TRM",
                        ),
                ),
        );

        // Layer 3: Quick Go Palette (`Alt+G` / `Ctrl+P`)
        if self.quick_find_open {
            root = root.child(self.render_quick_find_overlay(w, cx));
        }

        root
    }
}

impl HorizonApp {
    fn render_focused_card(
        &self,
        node: CarouselNode,
        children: Vec<(String, SharedString, EffectiveStatus)>,
        related_tabs: Vec<(ChromeTab, SharedString)>,
        chrome_connected: bool,
        curtain_t: f32,
        allow_vt_resize: bool,
        cx: &mut Context<Self>,
    ) -> gpui::AnyElement {
        if let NodeOrigin::Chrome(ref tab) = node.origin {
            return self.render_chrome_tab_card(node.clone(), tab.clone(), cx);
        }

        let status = node.effective_status();
        let parent_addr = node.parent.clone();
        let has_lineage = parent_addr.is_some() || !children.is_empty();
        let show_companions_pane =
            curtain_t > 0.35 && (!children.is_empty() || !related_tabs.is_empty());

        let terminal_viewport = self.render_vt_terminal(&node.address, allow_vt_resize, cx);

        let main_body = if show_companions_pane {
            let mut companion_col = div()
                .w(px(360.0))
                .h_full()
                .bg(rgb(0x0f131f))
                .border_l_1()
                .border_color(rgb(0x283044))
                .p_3()
                .flex()
                .flex_col()
                .gap_3()
                .overflow_hidden()
                .child(
                    div()
                        .text_xs()
                        .font_weight(gpui::FontWeight::BOLD)
                        .text_color(rgb(0x89b4fa))
                        .child("Tiled Companions"),
                );

            if !children.is_empty() {
                companion_col = companion_col.child(
                    div()
                        .text_xs()
                        .text_color(rgb(0x7f849c))
                        .child("Child Sub-Agents"),
                );
                for (c_addr, c_label, c_status) in children.iter().cloned() {
                    let target = c_addr.clone();
                    companion_col = companion_col.child(
                        div()
                            .id(SharedString::from(format!("comp-child-{c_addr}")))
                            .p_2()
                            .rounded_md()
                            .bg(rgb(0x161b2a))
                            .border_1()
                            .border_color(c_status.color().alpha(0.45))
                            .cursor_pointer()
                            .hover(|s| s.bg(rgb(0x1f263b)))
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.focus_session(target.clone(), cx);
                            }))
                            .flex()
                            .justify_between()
                            .items_center()
                            .child(
                                div()
                                    .text_xs()
                                    .font_weight(gpui::FontWeight::SEMIBOLD)
                                    .text_color(rgb(0xcdd6f4))
                                    .child(format!("↳ {c_label} ({c_addr})")),
                            )
                            .child(
                                div()
                                    .text_xs()
                                    .text_color(c_status.color())
                                    .child(c_status.label()),
                            ),
                    );
                }
            }

            if !related_tabs.is_empty() {
                companion_col = companion_col.child(
                    div()
                        .text_xs()
                        .text_color(rgb(0x7f849c))
                        .child("Related Chrome Tabs"),
                );
                for (tab, reason) in related_tabs.iter().cloned() {
                    let focus_t = tab.clone();
                    let pop_t = tab.clone();
                    let close_t = tab.clone();
                    let title = if tab.title.is_empty() {
                        tab.url.clone()
                    } else {
                        tab.title.clone()
                    };
                    companion_col = companion_col.child(
                        div()
                            .p_2()
                            .rounded_md()
                            .bg(rgb(0x161b2a))
                            .border_1()
                            .border_color(rgb(0x94e2d5).alpha(0.45))
                            .flex()
                            .flex_col()
                            .gap_1()
                            .child(
                                div()
                                    .text_xs()
                                    .font_weight(gpui::FontWeight::SEMIBOLD)
                                    .text_color(rgb(0xcdd6f4))
                                    .child(truncate_chars(&title, 42)),
                            )
                            .child(
                                div()
                                    .text_xs()
                                    .text_color(rgb(0x7f849c))
                                    .child(format!("{} · {reason}", truncate_chars(&tab.url, 42))),
                            )
                            .child(
                                div()
                                    .flex()
                                    .gap_1p5()
                                    .child(horizon_btn(
                                        "comp-focus",
                                        "Focus",
                                        true,
                                        cx.listener(move |this, _, _, _| {
                                            this.send_chrome_cmd("focus", &focus_t);
                                        }),
                                    ))
                                    .child(horizon_btn(
                                        "comp-pop",
                                        "Pop Out ↗",
                                        false,
                                        cx.listener(move |this, _, _, _| {
                                            this.send_chrome_cmd("popout", &pop_t);
                                        }),
                                    ))
                                    .child(horizon_btn(
                                        "comp-close",
                                        "Close ×",
                                        false,
                                        cx.listener(move |this, _, _, cx| {
                                            this.close_chrome_tab(&close_t, cx);
                                        }),
                                    )),
                            ),
                    );
                }
            }

            div()
                .flex_1()
                .flex()
                .flex_row()
                .overflow_hidden()
                .child(terminal_viewport)
                .child(companion_col)
                .into_any_element()
        } else {
            terminal_viewport.into_any_element()
        };

        div()
            .size_full()
            .flex()
            .flex_col()
            .child(
                div()
                    .px_4()
                    .py_3()
                    .bg(rgb(0x181d2c))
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
                            .child({
                                let (kind_tag, kind_col) = node.kind_badge();
                                div()
                                    .px_1p5()
                                    .py_0p5()
                                    .rounded_sm()
                                    .bg(rgb(0x1c2130))
                                    .border_1()
                                    .border_color(kind_col)
                                    .text_xs()
                                    .font_weight(FontWeight::BOLD)
                                    .text_color(kind_col)
                                    .child(kind_tag)
                            })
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
                            )
                            .child(horizon_btn(
                                "btn-pin-focused",
                                if self.is_pinned(&node.address) {
                                    "Pinned × (Alt+I)"
                                } else {
                                    "Pin (Alt+I)"
                                },
                                self.is_pinned(&node.address),
                                {
                                    let p_addr = node.address.clone();
                                    cx.listener(move |this, _, _, cx| {
                                        this.toggle_pin(p_addr.clone(), cx);
                                    })
                                },
                            ))
                            .child(horizon_btn(
                                "btn-cycle-size",
                                format!("{}×{}", self.panel_w as i32, self.panel_h as i32),
                                false,
                                cx.listener(|this, _, _, cx| this.cycle_fovea_preset(cx)),
                            )),
                    ),
            )
            .child(
                div()
                    .px_4()
                    .py_1p5()
                    .bg(rgb(0x141926))
                    .border_b_1()
                    .border_color(rgb(0x23293a))
                    .flex()
                    .justify_between()
                    .text_xs()
                    .child(div().text_color(rgb(0x7f849c)).child(node.cwd.clone()))
                    .child(
                        div()
                            .text_color(rgb(0xf9e2af))
                            .child(node.rank.reason.clone()),
                    ),
            )
            .when(has_lineage, |el| {
                let mut row = div()
                    .px_4()
                    .py_1p5()
                    .bg(rgb(0x131722))
                    .border_b_1()
                    .border_color(rgb(0x23293a))
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .gap_1p5();
                if let Some(p_addr) = parent_addr {
                    row = row.child(lineage_btn(
                        format!("↑ parent: {p_addr}"),
                        p_addr,
                        rgb(0x89b4fa).into(),
                        cx,
                    ));
                }
                for (c_addr, c_label, c_status) in children {
                    row = row.child(lineage_btn(
                        format!("↳ {c_label}"),
                        c_addr,
                        c_status.color(),
                        cx,
                    ));
                }
                el.child(row)
            })
            // Related Chrome Tabs bar
            .when(chrome_connected || !related_tabs.is_empty(), |el| {
                let mut bar = div()
                    .px_4()
                    .py_1p5()
                    .bg(rgb(0x111622))
                    .border_b_1()
                    .border_color(rgb(0x23293a))
                    .flex()
                    .justify_between()
                    .items_center()
                    .gap_2();

                let mut tabs_row = div().flex_1().flex().flex_wrap().items_center().gap_1p5();
                if related_tabs.is_empty() {
                    tabs_row = tabs_row.child(
                        div()
                            .text_xs()
                            .text_color(rgb(0x6c7086))
                            .child(format!(
                                "No matching Chrome tab · link with `hc label {} ref_url=...`",
                                node.address
                            )),
                    );
                } else {
                    for (tab, reason) in related_tabs {
                        let short_title = truncate_chars(
                            if tab.title.is_empty() {
                                &tab.url
                            } else {
                                &tab.title
                            },
                            28,
                        );
                        let focus_tab = tab.clone();
                        let pop_tab = tab.clone();
                        let close_tab = tab;
                        tabs_row = tabs_row.child(
                            div()
                                .flex()
                                .items_center()
                                .rounded_sm()
                                .bg(rgb(0x1b2333))
                                .border_1()
                                .border_color(rgb(0x94e2d5).alpha(0.45))
                                .overflow_hidden()
                                .child(
                                    div()
                                        .id(SharedString::from(format!("tab-focus-{}", focus_tab.id)))
                                        .px_2()
                                        .py_0p5()
                                        .cursor_pointer()
                                        .text_xs()
                                        .text_color(rgb(0x94e2d5))
                                        .hover(|s| s.bg(rgb(0x253047)))
                                        .on_click(cx.listener(move |this, _, _, _| {
                                            this.send_chrome_cmd("focus", &focus_tab);
                                        }))
                                        .child(format!("Tab: {short_title} ({reason})")),
                                )
                                .child(
                                    div()
                                        .id(SharedString::from(format!("tab-pop-{}", pop_tab.id)))
                                        .px_1p5()
                                        .py_0p5()
                                        .border_l_1()
                                        .border_color(rgb(0x2d384f))
                                        .cursor_pointer()
                                        .text_xs()
                                        .text_color(rgb(0xa6adc8))
                                        .hover(|s| s.bg(rgb(0x253047)).text_color(gpui::white()))
                                        .on_click(cx.listener(move |this, _, _, _| {
                                            this.send_chrome_cmd("popout", &pop_tab);
                                        }))
                                        .child("↗"),
                                )
                                .child(
                                    div()
                                        .id(SharedString::from(format!("tab-close-{}", close_tab.id)))
                                        .px_1p5()
                                        .py_0p5()
                                        .border_l_1()
                                        .border_color(rgb(0x2d384f))
                                        .cursor_pointer()
                                        .text_xs()
                                        .text_color(rgb(0xa6adc8))
                                        .hover(|s| s.bg(rgb(0x3a2029)).text_color(rgb(0xf38ba8)))
                                        .on_click(cx.listener(move |this, _, _, cx| {
                                            this.close_chrome_tab(&close_tab, cx);
                                        }))
                                        .child("×"),
                                ),
                        );
                    }
                }

                bar = bar.child(tabs_row).child(horizon_btn(
                    "btn-auto-bring",
                    if self.auto_bring_tab {
                        "Auto-bring: ON (Alt+A)"
                    } else {
                        "Auto-bring: OFF (Alt+A)"
                    },
                    self.auto_bring_tab,
                    cx.listener(|this, _, _, cx| {
                        this.auto_bring_tab = !this.auto_bring_tab;
                        if this.auto_bring_tab
                            && let Some(addr) = this.focused_addr.clone()
                        {
                            this.auto_brought_for_addr = None;
                            this.maybe_auto_bring_tab(&addr);
                        }
                        cx.notify();
                    }),
                ));

                el.child(bar)
            })
            .child(main_body)
            // Native Slash-Command / TRM @target Autocomplete Overlay
            .when_some(self.active_trm_at_completions(), |el, (_, at_matches)| {
                let sel = self.slash_selected.min(at_matches.len().saturating_sub(1));
                let mut panel = div()
                    .mx_4()
                    .mb_1()
                    .rounded_md()
                    .bg(rgb(0x0f131c))
                    .border_1()
                    .border_color(rgb(0x323844))
                    .overflow_hidden()
                    .flex()
                    .flex_col()
                    .child(
                        div()
                            .px_3()
                            .py_1()
                            .bg(rgb(0x131926))
                            .border_b_1()
                            .border_color(rgb(0x232b3b))
                            .flex()
                            .justify_between()
                            .items_center()
                            .child(
                                div()
                                    .text_xs()
                                    .font_weight(FontWeight::BOLD)
                                    .text_color(rgb(0x61afef))
                                    .child("Route @session"),
                            )
                            .child(
                                div()
                                    .text_xs()
                                    .text_color(rgb(0x7f849c))
                                    .child("↑↓ select · Tab insert"),
                            ),
                    );
                for (i, (addr, label, ws, st)) in at_matches.into_iter().enumerate() {
                    let is_sel = i == sel;
                    let lbl_c = label.clone();
                    let addr_c = addr.clone();
                    panel = panel.child(
                        div()
                            .id(SharedString::from(format!("trm-at-{i}")))
                            .px_3()
                            .py_1()
                            .bg(if is_sel { rgb(0x1c263b) } else { rgb(0x0f131c) })
                            .border_l_2()
                            .border_color(if is_sel {
                                rgb(0x61afef)
                            } else {
                                rgb(0x0f131c)
                            })
                            .cursor_pointer()
                            .hover(|s| s.bg(rgb(0x1a2234)))
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.apply_trm_at_completion(lbl_c.as_ref(), &addr_c, cx);
                            }))
                            .flex()
                            .justify_between()
                            .items_center()
                            .gap_3()
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap_2()
                                    .child(
                                        div()
                                            .font_family(self.mono_font_family.clone())
                                            .text_sm()
                                            .font_weight(if is_sel {
                                                FontWeight::BOLD
                                            } else {
                                                FontWeight::MEDIUM
                                            })
                                            .text_color(if is_sel {
                                                rgb(0xffffff)
                                            } else {
                                                rgb(0x61afef)
                                            })
                                            .child(format!("@{label}")),
                                    )
                                    .child(
                                        div()
                                            .text_xs()
                                            .text_color(rgb(0x7f849c))
                                            .child(format!("{addr} · {ws}")),
                                    ),
                            )
                            .child(
                                div()
                                    .text_xs()
                                    .text_color(st.color())
                                    .child(st.label()),
                            ),
                    );
                }
                el.child(panel)
            })
            .when_some(
                if self.trm_open {
                    self.active_trm_slash_completions()
                        .map(|(q, m)| (true, q, m))
                } else {
                    self.active_slash_completions()
                        .map(|(q, m)| (false, q, m))
                },
                |el, (is_trm, query, matches)| {
                    let sel = self.slash_selected.min(matches.len().saturating_sub(1));
                    let mut panel = div()
                        .mx_4()
                        .mb_1()
                        .rounded_md()
                        .bg(rgb(0x0f131c))
                        .border_1()
                        .border_color(rgb(0x323844))
                        .overflow_hidden()
                        .flex()
                        .flex_col()
                        .child(
                            div()
                                .px_3()
                                .py_1()
                                .bg(rgb(0x131926))
                                .border_b_1()
                                .border_color(rgb(0x232b3b))
                                .flex()
                                .justify_between()
                                .items_center()
                                .child(
                                    div()
                                        .text_xs()
                                        .font_weight(FontWeight::BOLD)
                                        .text_color(rgb(0x56b6c2))
                                        .child(format!("Slash Commands ({query})")),
                                )
                                .child(
                                    div()
                                        .text_xs()
                                        .text_color(rgb(0x7f849c))
                                        .child(if is_trm {
                                            "↑↓ select · Tab complete"
                                        } else {
                                            "↑↓ select · Tab complete · ↵ run · Esc close"
                                        }),
                                ),
                        );

                    for (i, cmd) in matches.into_iter().enumerate() {
                        let is_sel = i == sel;
                        let q_c = query.clone();
                        let name_c = cmd.name.to_string();
                        panel = panel.child(
                            div()
                                .id(SharedString::from(format!("slash-row-{i}")))
                                .px_3()
                                .py_1()
                                .bg(if is_sel { rgb(0x1c263b) } else { rgb(0x0f131c) })
                                .border_l_2()
                                .border_color(if is_sel {
                                    rgb(0x61afef)
                                } else {
                                    rgb(0x0f131c)
                                })
                                .cursor_pointer()
                                .hover(|s| s.bg(rgb(0x1a2234)))
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    if is_trm {
                                        this.apply_trm_slash_completion(&q_c, &name_c, cx);
                                    } else {
                                        this.complete_slash_in_pty(&q_c, &name_c, false, cx);
                                    }
                                }))
                                .flex()
                                .justify_between()
                                .items_center()
                                .gap_3()
                                .child(
                                    div()
                                        .flex()
                                        .items_center()
                                        .gap_2()
                                        .child(
                                            div()
                                                .font_family(self.mono_font_family.clone())
                                                .text_sm()
                                                .font_weight(if is_sel {
                                                    FontWeight::BOLD
                                                } else {
                                                    FontWeight::MEDIUM
                                                })
                                                .text_color(if is_sel {
                                                    rgb(0xffffff)
                                                } else {
                                                    rgb(0x56b6c2)
                                                })
                                                .child(cmd.name),
                                        )
                                        .child(
                                            div()
                                                .px_1p5()
                                                .rounded_sm()
                                                .bg(rgb(0x171d2b))
                                                .text_xs()
                                                .text_color(match cmd.source {
                                                    "project" => rgb(0xe5c07b),
                                                    "skill" => rgb(0xc678dd),
                                                    "cmd" => rgb(0x98c379),
                                                    _ => rgb(0x7f849c),
                                                })
                                                .child(cmd.source),
                                        ),
                                )
                                .child(
                                    div()
                                        .flex_1()
                                        .overflow_hidden()
                                        .text_xs()
                                        .text_color(rgb(0x9aa5be))
                                        .child(cmd.description),
                                ),
                        );
                    }
                    el.child(panel)
                },
            )
            // Live PTY control strip + collapsible `@target` TRM bar (`Alt+T`)
            .child({
                let feedback = self
                    .send_feedback
                    .as_ref()
                    .filter(|(_, at)| at.elapsed() < Duration::from_secs(4))
                    .map(|(msg, _)| msg.clone());
                let pty_attached = self.live_terminal.is_attached(&node.address);
                let (kitty_flags, _, _, _) = self.live_terminal.modes();
                let has_selection = self.selected_vt_text().is_some();
                let mono_family = self.mono_font_family.clone();
                let is_empty = self.input_text.is_empty();
                let prompt_text = if is_empty {
                    format!("TRM to @name msg (or {}): · Enter to send · Esc to close", node.address)
                } else {
                    self.input_text.clone()
                };

                div()
                    .px_4()
                    .py_2()
                    .bg(rgb(0x161a21))
                    .border_t_1()
                    .border_color(rgb(0x323844))
                    .flex()
                    .flex_col()
                    .gap_1p5()
                    .when(self.trm_open, |col| {
                        col.child(
                            div()
                                .flex()
                                .items_center()
                                .gap_2()
                                .px_3()
                                .py_2()
                                .rounded_md()
                                .bg(rgb(0x0d1015))
                                .border_1()
                                .border_color(if is_empty { rgb(0x61afef) } else { rgb(0x98c379) })
                                .child(
                                    div()
                                        .font_family(mono_family.clone())
                                        .text_size(px(15.0))
                                        .font_weight(FontWeight::BOLD)
                                        .text_color(rgb(0x61afef))
                                        .child("TRM ❯"),
                                )
                                .child(
                                    div()
                                        .flex_1()
                                        .font_family(mono_family)
                                        .text_size(px(15.0))
                                        .text_color(if is_empty {
                                            rgb(0x767676)
                                        } else {
                                            rgb(0xd4dae6)
                                        })
                                        .child(if is_empty {
                                            prompt_text
                                        } else {
                                            format!("{prompt_text}▌")
                                        }),
                                )
                                .child(horizon_btn(
                                    "btn-send-input",
                                    "Send ↵",
                                    !is_empty,
                                    cx.listener(|this, _, _, cx| {
                                        this.submit_input(cx);
                                        this.trm_open = false;
                                        cx.notify();
                                    }),
                                )),
                        )
                    })
                    .child(
                        div()
                            .flex()
                            .justify_between()
                            .items_center()
                            .gap_2()
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap_1p5()
                                    .child(
                                        div()
                                            .px_2()
                                            .py_0p5()
                                            .rounded_sm()
                                            .bg(rgb(0x0d1015))
                                            .border_1()
                                            .border_color(if pty_attached {
                                                rgb(0x98c379)
                                            } else {
                                                rgb(0xe5c07b)
                                            })
                                            .text_xs()
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .text_color(if pty_attached {
                                                rgb(0x98c379)
                                            } else {
                                                rgb(0xe5c07b)
                                            })
                                            .child(if pty_attached {
                                                "● LIVE PTY"
                                            } else {
                                                "○ ATTACHING…"
                                            }),
                                    )
                                    .when(kitty_flags != 0, |row| {
                                        row.child(
                                            div()
                                                .px_1p5()
                                                .py_0p5()
                                                .rounded_sm()
                                                .bg(rgb(0x161f33))
                                                .text_xs()
                                                .text_color(rgb(0x56b6c2))
                                                .child(format!("KITTY {kitty_flags}")),
                                        )
                                    })
                                    .child(
                                        div()
                                            .text_xs()
                                            .text_color(rgb(0x7f849c))
                                            .child("/commands · Hold Space: voice · Shift+↵: newline"),
                                    ),
                            )
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap_1p5()
                                    .when_some(feedback, |row, msg| {
                                        row.child(
                                            div()
                                                .text_xs()
                                                .text_color(rgb(0x98c379))
                                                .child(msg),
                                        )
                                    })
                                    .child(horizon_btn(
                                        "key-esc",
                                        "Esc",
                                        false,
                                        cx.listener(|this, _, _, cx| {
                                            this.send_pty_bytes(b"\x1b", cx);
                                        }),
                                    ))
                                    .child(horizon_btn(
                                        "key-tab",
                                        "Tab",
                                        false,
                                        cx.listener(|this, _, _, cx| {
                                            this.send_pty_bytes(b"\t", cx);
                                        }),
                                    ))
                                    .child(horizon_btn(
                                        "key-ctrlc",
                                        "Ctrl+C",
                                        false,
                                        cx.listener(|this, _, _, cx| {
                                            this.send_pty_bytes(b"\x03", cx);
                                        }),
                                    ))
                                    .child(horizon_btn(
                                        "key-up",
                                        "↑",
                                        false,
                                        cx.listener(|this, _, _, cx| {
                                            let (_, _, app_cursor, _) = this.live_terminal.modes();
                                            let bytes = if app_cursor { b"\x1bOA" } else { b"\x1b[A" };
                                            this.send_pty_bytes(bytes, cx);
                                        }),
                                    ))
                                    .child(horizon_btn(
                                        "key-down",
                                        "↓",
                                        false,
                                        cx.listener(|this, _, _, cx| {
                                            let (_, _, app_cursor, _) = this.live_terminal.modes();
                                            let bytes = if app_cursor { b"\x1bOB" } else { b"\x1b[B" };
                                            this.send_pty_bytes(bytes, cx);
                                        }),
                                    ))
                                    .child(horizon_btn(
                                        "key-enter",
                                        "Enter",
                                        false,
                                        cx.listener(|this, _, _, cx| {
                                            this.send_pty_bytes(b"\r", cx);
                                        }),
                                    ))
                                    .when(has_selection, |row| {
                                        row.child(horizon_btn(
                                            "btn-copy-sel",
                                            "Copy",
                                            true,
                                            cx.listener(|this, _, _, cx| {
                                                if this.copy_selection(cx) {
                                                    this.selection_anchor = None;
                                                    this.selection_head = None;
                                                }
                                            }),
                                        ))
                                    })
                                    .child(horizon_btn(
                                        "btn-toggle-trm",
                                        "TRM @route (Alt+T)",
                                        self.trm_open,
                                        cx.listener(|this, _, _, cx| {
                                            this.trm_open = !this.trm_open;
                                            cx.notify();
                                        }),
                                    )),
                            ),
                    )
            })
            .child(
                div()
                    .px_4()
                    .py_2()
                    .bg(rgb(0x0f1217))
                    .border_t_1()
                    .border_color(rgb(0x323844))
                    .flex()
                    .justify_between()
                    .items_center()
                    .child(
                        div()
                            .flex()
                            .gap_2()
                            .child(horizon_btn(
                                "btn-sim-wait",
                                "Sim Waiting (Alt+W)",
                                false,
                                cx.listener(|this, _, _, cx| this.simulate_waiting(cx)),
                            ))
                            .child(horizon_btn(
                                "btn-recall",
                                "← Recall (Alt+P)",
                                false,
                                cx.listener(|this, _, _, cx| this.recall_dismissed(cx)),
                            )),
                    )
                    .child(horizon_btn(
                        "btn-dismiss-next",
                        "Next → (Alt+N)",
                        true,
                        cx.listener(|this, _, _, cx| this.dismiss_and_pull_next(cx)),
                    )),
            )
            .into_any_element()
    }

    fn render_vt_terminal(
        &self,
        expected_addr: &str,
        allow_vt_resize: bool,
        cx: &mut Context<Self>,
    ) -> gpui::AnyElement {
        let frame_opt = self
            .vt_frame
            .as_ref()
            .filter(|f| f.addr == expected_addr)
            .cloned();
        let scrollback_offset = frame_opt.as_ref().map(|f| f.scrollback_offset).unwrap_or(0);
        let selection = self.normalized_selection();
        let term_bounds_ref = Arc::clone(&self.term_bounds);
        let live_terminal = self.live_terminal.clone();
        let entity = cx.entity().clone();
        let fallback_msg = self.focused_screen.clone();
        let active_mono_family = self.mono_font_family.clone();

        div()
            .id("horizon-vt-viewport")
            .relative()
            .flex_1()
            .bg(rgb(0x13161b))
            .overflow_hidden()
            .cursor(CursorStyle::IBeam)
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, ev: &MouseDownEvent, _, cx| {
                    cx.stop_propagation();
                    let Some((r, c)) = this.pixel_to_cell(ev.position) else {
                        return;
                    };
                    let now = Instant::now();
                    let clicks = match this.last_click {
                        Some((prev_t, pr, pc, count))
                            if now.duration_since(prev_t) < Duration::from_millis(380)
                                && pr == r
                                && pc == c =>
                        {
                            (count % 3) + 1
                        }
                        _ => 1,
                    };
                    this.last_click = Some((now, r, c, clicks));
                    if clicks == 2 {
                        this.select_word_at(r, c);
                        this.selecting_mouse = false;
                    } else if clicks == 3 {
                        if let Some(frame) = this.vt_frame.as_ref()
                            && let Some(row_data) = frame.lines.get(r)
                        {
                            let end_c = row_data.plain_cells.len().saturating_sub(1);
                            this.selection_anchor = Some((r, 0));
                            this.selection_head = Some((r, end_c));
                        }
                        this.selecting_mouse = false;
                    } else {
                        this.selection_anchor = Some((r, c));
                        this.selection_head = Some((r, c));
                        this.selecting_mouse = true;
                    }
                    cx.notify();
                }),
            )
            .on_mouse_move(cx.listener(|this, ev: &MouseMoveEvent, _, cx| {
                if !this.selecting_mouse {
                    return;
                }
                cx.stop_propagation();
                if let Some((r, c)) = this.pixel_to_cell(ev.position)
                    && this.selection_head != Some((r, c))
                {
                    this.selection_head = Some((r, c));
                    cx.notify();
                }
            }))
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(|this, _: &MouseUpEvent, _, cx| {
                    if this.selecting_mouse {
                        this.selecting_mouse = false;
                        if this.selection_anchor == this.selection_head {
                            this.selection_anchor = None;
                            this.selection_head = None;
                        }
                        cx.notify();
                    }
                }),
            )
            .on_scroll(cx.listener(|this, ev: &ScrollEvent, _, cx| {
                cx.stop_propagation();
                let dy = match ev.delta {
                    ScrollDelta::Lines(p) => p.y,
                    ScrollDelta::Pixels(p) => f32::from(p.y) / this.term_cell_h.max(12.0),
                };
                let steps = (dy.abs().ceil() as i32).max(1) * 3;
                if dy > 0.05 {
                    this.live_terminal.scroll_delta(steps);
                } else if dy < -0.05 {
                    this.live_terminal.scroll_delta(-steps);
                }
            }))
            .child(
                canvas(
                    move |bounds, window, cx| {
                        if let Ok(mut g) = term_bounds_ref.lock() {
                            *g = Some(bounds);
                        }
                        let installed = installed_mono_fonts(window);
                        let target_family = if active_mono_family.is_empty() {
                            default_mono_font_family(window)
                        } else {
                            active_mono_family.clone()
                        };
                        let base_font = terminal_mono_font(target_family.clone());
                        let (measured_w, cell_h) =
                            measure_mono_cell(window, &base_font, TERM_FONT_SIZE);
                        if allow_vt_resize {
                            let usable_w = (f32::from(bounds.size.width) - 20.0).max(120.0);
                            let usable_h = (f32::from(bounds.size.height) - 16.0).max(80.0);
                            let cols = (usable_w / measured_w).floor().clamp(30.0, 260.0) as u16;
                            let rows = (usable_h / cell_h).floor().clamp(10.0, 100.0) as u16;
                            live_terminal.resize(cols, rows);
                        }
                        let _ = entity.update(cx, |app, _| {
                            if app.available_mono_fonts.is_empty() {
                                app.available_mono_fonts = installed.to_vec();
                            }
                            if !app.font_initialized {
                                app.mono_font_family = installed
                                    .first()
                                    .cloned()
                                    .map(SharedString::from)
                                    .unwrap_or(target_family);
                                app.font_initialized = true;
                            }
                            if (app.term_cell_w - measured_w).abs() > 0.01
                                || (app.term_cell_h - cell_h).abs() > 0.01
                            {
                                app.term_cell_w = measured_w;
                                app.term_cell_h = cell_h;
                            }
                        });
                        (measured_w, cell_h, base_font)
                    },
                    move |bounds, (cell_w, cell_h, base_font), window, cx| {
                        paint_vt_frame(
                            bounds,
                            frame_opt.as_ref(),
                            &fallback_msg,
                            TERM_FONT_SIZE,
                            cell_w,
                            cell_h,
                            &base_font,
                            selection,
                            window,
                            cx,
                        );
                    },
                )
                .size_full(),
            )
            .when(scrollback_offset > 0, |el| {
                el.child(
                    div()
                        .id("vt-scrollback-pill")
                        .absolute()
                        .top_2()
                        .right_3()
                        .px_2()
                        .py_0p5()
                        .rounded_md()
                        .bg(rgb(0x1b2333))
                        .border_1()
                        .border_color(rgb(0x61afef))
                        .text_xs()
                        .text_color(rgb(0x89b4fa))
                        .cursor_pointer()
                        .on_click(cx.listener(|this, _, _, _| {
                            this.live_terminal.reset_scrollback();
                        }))
                        .child(format!("↑ scrollback +{scrollback_offset} (click for live)")),
                )
            })
            .into_any_element()
    }

    fn render_chrome_tab_card(
        &self,
        node: CarouselNode,
        tab: ChromeTab,
        cx: &mut Context<Self>,
    ) -> gpui::AnyElement {
        let focus_t = tab.clone();
        let pop_t = tab.clone();
        let close_t = tab.clone();
        let accent: Hsla = rgb(0x94e2d5).into();

        div()
            .size_full()
            .flex()
            .flex_col()
            .child(
                div()
                    .px_4()
                    .py_3()
                    .bg(rgb(0x181d2c))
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
                            .child(div().size_2p5().rounded_full().bg(accent))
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
                                    .bg(rgb(0x1b2b34))
                                    .text_xs()
                                    .text_color(accent)
                                    .child(node.address.clone()),
                            ),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_2()
                            .child(
                                div()
                                    .px_2()
                                    .py_0p5()
                                    .rounded_full()
                                    .bg(accent.alpha(0.18))
                                    .text_xs()
                                    .font_weight(gpui::FontWeight::SEMIBOLD)
                                    .text_color(accent)
                                    .child(format!("window {}", tab.window_id)),
                            )
                            .child(horizon_btn(
                                "tab-pin-focused",
                                if self.is_pinned(&node.address) {
                                    "Pinned × (Alt+I)"
                                } else {
                                    "Pin (Alt+I)"
                                },
                                self.is_pinned(&node.address),
                                {
                                    let p_addr = node.address.clone();
                                    cx.listener(move |this, _, _, cx| {
                                        this.toggle_pin(p_addr.clone(), cx);
                                    })
                                },
                            )),
                    ),
            )
            .child(
                div()
                    .flex_1()
                    .p_5()
                    .bg(rgb(0x0b0e16))
                    .flex()
                    .flex_col()
                    .justify_center()
                    .gap_4()
                    .child(
                        div()
                            .text_lg()
                            .font_weight(gpui::FontWeight::BOLD)
                            .text_color(rgb(0xcdd6f4))
                            .child(if tab.title.is_empty() {
                                tab.url.clone()
                            } else {
                                tab.title.clone()
                            }),
                    )
                    .child(
                        div()
                            .p_3()
                            .rounded_md()
                            .bg(rgb(0x121622))
                            .border_1()
                            .border_color(rgb(0x23293a))
                            .font_family(self.mono_font_family.clone())
                            .text_xs()
                            .text_color(rgb(0x94e2d5))
                            .child(tab.url.clone()),
                    )
                    .child(
                        div()
                            .flex()
                            .gap_2()
                            .child(horizon_btn(
                                "tab-card-focus",
                                "Focus in Chrome (Alt+B)",
                                true,
                                cx.listener(move |this, _, _, _| {
                                    this.send_chrome_cmd("focus", &focus_t);
                                }),
                            ))
                            .child(horizon_btn(
                                "tab-card-popout",
                                "Pop Out Window ↗",
                                false,
                                cx.listener(move |this, _, _, _| {
                                    this.send_chrome_cmd("popout", &pop_t);
                                }),
                            ))
                            .child(horizon_btn(
                                "tab-card-close",
                                "Close Chrome Tab (Alt+X)",
                                false,
                                cx.listener(move |this, _, _, cx| {
                                    this.close_chrome_tab(&close_t, cx);
                                }),
                            )),
                    ),
            )
            .child(
                div()
                    .px_4()
                    .py_2p5()
                    .bg(rgb(0x181d2c))
                    .border_t_1()
                    .border_color(rgb(0x283044))
                    .flex()
                    .justify_between()
                    .items_center()
                    .child(horizon_btn(
                        "tab-card-recall",
                        "← Recall (Alt+P)",
                        false,
                        cx.listener(|this, _, _, cx| this.recall_dismissed(cx)),
                    ))
                    .child(horizon_btn(
                        "tab-card-dismiss",
                        "Next → (Alt+N)",
                        true,
                        cx.listener(|this, _, _, cx| this.dismiss_and_pull_next(cx)),
                    )),
            )
            .into_any_element()
    }

    fn render_plane_secondary_card(
        &self,
        node: CarouselNode,
        is_peek: bool,
        is_pinned: bool,
        compact_font: bool,
        cx: &mut Context<Self>,
    ) -> gpui::AnyElement {
        let addr = node.address.clone();
        let hover_addr = node.address.clone();
        let pin_addr = node.address.clone();
        let focus_addr = node.address.clone();
        let st = node.effective_status();
        let (kind_tag, kind_col) = node.kind_badge();
        let accent = node.accent_color();
        let tag_label = if is_peek {
            "PEEK"
        } else if is_pinned {
            "PINNED"
        } else {
            st.label()
        };
        let tag_col: Hsla = if is_peek {
            rgb(0x61afef).into()
        } else if is_pinned {
            rgb(0xf9e2af).into()
        } else {
            st.color()
        };

        let body: gpui::AnyElement = match &node.origin {
            NodeOrigin::Chrome(tab) => {
                let focus_t = tab.clone();
                let pop_t = tab.clone();
                let close_t = tab.clone();
                div()
                    .flex_1()
                    .p_4()
                    .bg(rgb(0x0b0e16))
                    .flex()
                    .flex_col()
                    .justify_center()
                    .gap_3()
                    .child(
                        div()
                            .text_base()
                            .font_weight(FontWeight::BOLD)
                            .text_color(rgb(0xcdd6f4))
                            .child(if tab.title.is_empty() {
                                tab.url.clone()
                            } else {
                                tab.title.clone()
                            }),
                    )
                    .child(
                        div()
                            .p_2p5()
                            .rounded_md()
                            .bg(rgb(0x121622))
                            .border_1()
                            .border_color(rgb(0x23293a))
                            .font_family(self.mono_font_family.clone())
                            .text_xs()
                            .text_color(rgb(0x94e2d5))
                            .child(tab.url.clone()),
                    )
                    .child(
                        div()
                            .flex()
                            .gap_2()
                            .child(horizon_btn(
                                "sec-tab-focus",
                                "Focus in Chrome",
                                true,
                                cx.listener(move |this, _, _, _| {
                                    this.send_chrome_cmd("focus", &focus_t);
                                }),
                            ))
                            .child(horizon_btn(
                                "sec-tab-popout",
                                "Pop Out ↗",
                                false,
                                cx.listener(move |this, _, _, _| {
                                    this.send_chrome_cmd("popout", &pop_t);
                                }),
                            ))
                            .child(horizon_btn(
                                "sec-tab-close",
                                "Close",
                                false,
                                cx.listener(move |this, _, _, cx| {
                                    this.close_chrome_tab(&close_t, cx);
                                }),
                            )),
                    )
                    .into_any_element()
            }
            NodeOrigin::Herdr => {
                let frame_opt = self.vt_frames.get(&node.address).cloned();
                let fallback_msg: SharedString =
                    format!("Streaming live output from {} ({})…", node.label, node.address).into();
                let font_size = if compact_font { 16.0_f32 } else { TERM_FONT_SIZE };
                let mono_family = self.mono_font_family.clone();
                div()
                    .flex_1()
                    .bg(rgb(0x13161b))
                    .overflow_hidden()
                    .child(
                        canvas(
                            move |_bounds, window, _cx| {
                                let base_font = terminal_mono_font(mono_family.clone());
                                let (cell_w, cell_h) = measure_mono_cell(window, &base_font, font_size);
                                (cell_w, cell_h, base_font)
                            },
                            move |bounds, (cell_w, cell_h, base_font), window, cx| {
                                paint_vt_frame(
                                    bounds,
                                    frame_opt.as_ref(),
                                    &fallback_msg,
                                    font_size,
                                    cell_w,
                                    cell_h,
                                    &base_font,
                                    None,
                                    window,
                                    cx,
                                );
                            },
                        )
                        .size_full(),
                    )
                    .into_any_element()
            }
        };

        div()
            .id(SharedString::from(format!("plane-sec-{addr}")))
            .size_full()
            .flex()
            .flex_col()
            .when(!is_peek, |el| {
                el.cursor_pointer().on_click(cx.listener(move |this, _, _, cx| {
                    this.focus_session(focus_addr.clone(), cx);
                }))
            })
            .child(
                div()
                    .px_3()
                    .py_2()
                    .bg(rgb(0x181d2c))
                    .border_b_1()
                    .border_color(rgb(0x283044))
                    .flex()
                    .justify_between()
                    .items_center()
                    .gap_2()
                    .child(
                        div()
                            .flex_1()
                            .flex()
                            .items_center()
                            .gap_1p5()
                            .overflow_hidden()
                            .child(div().size_2().rounded_full().bg(accent))
                            .child(
                                div()
                                    .px_1()
                                    .rounded_sm()
                                    .bg(rgb(0x1c2130))
                                    .border_1()
                                    .border_color(kind_col)
                                    .text_xs()
                                    .font_weight(FontWeight::BOLD)
                                    .text_color(kind_col)
                                    .child(kind_tag),
                            )
                            .child(
                                div()
                                    .text_sm()
                                    .font_weight(FontWeight::BOLD)
                                    .text_color(rgb(0xcdd6f4))
                                    .overflow_hidden()
                                    .child(node.label.clone()),
                            )
                            .child(
                                div()
                                    .px_1()
                                    .rounded_sm()
                                    .bg(rgb(0x242938))
                                    .text_xs()
                                    .text_color(rgb(0x89b4fa))
                                    .child(node.address.clone()),
                            ),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_1p5()
                            .child(
                                div()
                                    .px_1p5()
                                    .py_0p5()
                                    .rounded_full()
                                    .bg(tag_col.alpha(0.18))
                                    .text_xs()
                                    .font_weight(FontWeight::BOLD)
                                    .text_color(tag_col)
                                    .child(tag_label),
                            )
                            .child(
                                div()
                                    .id(SharedString::from(format!("sec-pin-{pin_addr}")))
                                    .px_2()
                                    .py_0p5()
                                    .rounded_sm()
                                    .bg(if is_pinned { rgb(0x3a2f16) } else { rgb(0x212838) })
                                    .border_1()
                                    .border_color(if is_pinned {
                                        rgb(0xf9e2af)
                                    } else {
                                        rgb(0x323b52)
                                    })
                                    .text_xs()
                                    .font_weight(FontWeight::BOLD)
                                    .text_color(if is_pinned {
                                        rgb(0xf9e2af)
                                    } else {
                                        rgb(0xcdd6f4)
                                    })
                                    .cursor_pointer()
                                    .hover(|s| s.bg(rgb(0x2b364d)))
                                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        cx.stop_propagation();
                                        this.toggle_pin(pin_addr.clone(), cx);
                                    }))
                                    .child(if is_pinned { "Unpin" } else { "Pin" }),
                            )
                            .child(
                                div()
                                    .id(SharedString::from(format!("sec-focus-{hover_addr}")))
                                    .px_2()
                                    .py_0p5()
                                    .rounded_sm()
                                    .bg(rgb(0x1f2d47))
                                    .text_xs()
                                    .font_weight(FontWeight::BOLD)
                                    .text_color(rgb(0x89b4fa))
                                    .cursor_pointer()
                                    .hover(|s| s.bg(rgb(0x2c4266)))
                                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        cx.stop_propagation();
                                        this.focus_session(hover_addr.clone(), cx);
                                    }))
                                    .child("Focus"),
                            ),
                    ),
            )
            .child(body)
            .into_any_element()
    }

    fn render_dock_row(
        &self,
        n: &CarouselNode,
        next_addr: Option<&str>,
        cx: &mut Context<Self>,
    ) -> gpui::AnyElement {
        let addr = n.address.clone();
        let hover_addr = n.address.clone();
        let pin_addr = n.address.clone();
        let is_active = self.focused_addr.as_deref() == Some(addr.as_str());
        let is_pinned = self.is_pinned(&addr);
        let is_hovered_dock = self.dock_hover_addr.as_deref() == Some(addr.as_str());
        let is_next = next_addr == Some(addr.as_str()) && !is_active;
        let st = n.effective_status();
        let (kind_tag, kind_col) = n.kind_badge();
        let sub_tag = if n.is_chrome() {
            format!("chrome · {}", n.workspace)
        } else {
            format!("{} · {}", addr, n.workspace)
        };
        let badge: Option<(&'static str, Hsla)> = if is_active {
            Some(("ACTIVE", rgb(0x61afef).into()))
        } else if is_hovered_dock {
            Some(("PEEK", rgb(0x61afef).into()))
        } else if is_next {
            Some(("NEXT", rgb(0x98c379).into()))
        } else if st == EffectiveStatus::Waiting {
            Some(("WAIT", st.color()))
        } else {
            None
        };
        let border_left_col: Hsla = if is_active {
            rgb(0x61afef).into()
        } else if is_pinned {
            rgb(0xf9e2af).into()
        } else if is_hovered_dock {
            rgb(0x89b4fa).into()
        } else if st == EffectiveStatus::Waiting {
            st.color()
        } else {
            Hsla::from(rgb(0x0d111a)).alpha(0.0)
        };

        div()
            .id(SharedString::from(format!("dock-row-{addr}")))
            .px_2()
            .py_1p5()
            .rounded_md()
            .bg(if is_active {
                rgb(0x1a2538)
            } else if is_hovered_dock {
                rgb(0x172033)
            } else {
                rgb(0x0e131e)
            })
            .border_l_2()
            .border_color(border_left_col)
            .cursor_pointer()
            .hover(|s| s.bg(rgb(0x172030)))
            .on_hover(cx.listener(move |this, hovered: &bool, _, cx| {
                if *hovered {
                    if this.dock_hover_addr.as_deref() != Some(hover_addr.as_str()) {
                        this.dock_hover_addr = Some(hover_addr.clone());
                        this.hovered_addr = Some(hover_addr.clone());
                        this.recompute_carousel_targets();
                        this.sync_live_screen_target();
                        cx.notify();
                    }
                } else if this.dock_hover_addr.as_deref() == Some(hover_addr.as_str()) {
                    this.dock_hover_addr = None;
                    if this.hovered_addr.as_deref() == Some(hover_addr.as_str()) {
                        this.hovered_addr = None;
                    }
                    this.recompute_carousel_targets();
                    this.sync_live_screen_target();
                    cx.notify();
                }
            }))
            .on_click(cx.listener(move |this, _, _, cx| {
                this.focus_session(addr.clone(), cx);
            }))
            .flex()
            .flex_col()
            .gap_0p5()
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_1p5()
                    .overflow_hidden()
                    .child(div().size_1p5().rounded_full().bg(st.color()))
                    .child(
                        div()
                            .px_1()
                            .rounded_sm()
                            .bg(rgb(0x161c29))
                            .text_xs()
                            .font_weight(FontWeight::BOLD)
                            .text_color(kind_col)
                            .child(kind_tag),
                    )
                    .child(
                        div()
                            .flex_1()
                            .text_xs()
                            .font_weight(if is_active {
                                FontWeight::BOLD
                            } else {
                                FontWeight::SEMIBOLD
                            })
                            .text_color(if is_active {
                                rgb(0xffffff)
                            } else {
                                rgb(0xd4dae6)
                            })
                            .overflow_hidden()
                            .child(n.label.clone()),
                    )
                    .child(
                        div()
                            .id(SharedString::from(format!("dock-pin-{pin_addr}")))
                            .px_1()
                            .rounded_sm()
                            .bg(if is_pinned { rgb(0x3a2f16) } else { rgb(0x151b28) })
                            .border_1()
                            .border_color(if is_pinned {
                                rgb(0xf9e2af)
                            } else {
                                rgb(0x232b3d)
                            })
                            .text_xs()
                            .font_weight(FontWeight::BOLD)
                            .text_color(if is_pinned {
                                rgb(0xf9e2af)
                            } else {
                                rgb(0x6c7388)
                            })
                            .cursor_pointer()
                            .hover(|s| s.bg(rgb(0x243044)).text_color(rgb(0xf9e2af)))
                            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                            .on_click(cx.listener(move |this, _, _, cx| {
                                cx.stop_propagation();
                                this.toggle_pin(pin_addr.clone(), cx);
                            }))
                            .child(if is_pinned { "PIN" } else { "pin" }),
                    ),
            )
            .child(
                div()
                    .flex()
                    .justify_between()
                    .items_center()
                    .gap_1()
                    .child(
                        div()
                            .flex_1()
                            .font_family(self.mono_font_family.clone())
                            .text_xs()
                            .text_color(rgb(0x6c7388))
                            .overflow_hidden()
                            .child(sub_tag),
                    )
                    .when_some(badge, |el, (txt, col)| {
                        el.child(
                            div()
                                .text_xs()
                                .font_weight(FontWeight::BOLD)
                                .text_color(col)
                                .child(txt),
                        )
                    }),
            )
            .into_any_element()
    }

    fn render_left_dock(
        &self,
        h: f32,
        next_addr: Option<&str>,
        cx: &mut Context<Self>,
    ) -> gpui::AnyElement {
        let total = self.nodes.len();
        if !self.dock_open {
            return div()
                .id("dock-open-pill")
                .absolute()
                .left(px(12.0))
                .top(px(56.0))
                .px_2p5()
                .py_1p5()
                .rounded_lg()
                .bg(Hsla::from(rgb(0x0d111a)).alpha(0.88))
                .border_1()
                .border_color(rgb(0x283044))
                .text_xs()
                .font_weight(FontWeight::BOLD)
                .text_color(rgb(0xcdd6f4))
                .cursor_pointer()
                .hover(|s| s.bg(rgb(0x172030)).border_color(rgb(0x61afef)))
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .on_click(cx.listener(|this, _, _, cx| {
                    this.dock_open = true;
                    cx.notify();
                }))
                .child(format!("» Cards ({total})"))
                .into_any_element();
        }

        let status_rank = |st: EffectiveStatus| -> u8 {
            match st {
                EffectiveStatus::Waiting => 0,
                EffectiveStatus::Working => 1,
                EffectiveStatus::Done => 2,
            }
        };

        let mut sessions: Vec<&CarouselNode> =
            self.nodes.iter().filter(|n| !n.is_chrome()).collect();
        sessions.sort_by(|a, b| {
            status_rank(a.effective_status())
                .cmp(&status_rank(b.effective_status()))
                .then_with(|| {
                    a.label
                        .to_ascii_lowercase()
                        .cmp(&b.label.to_ascii_lowercase())
                })
        });

        let mut tabs: Vec<&CarouselNode> = if self.show_chrome_tabs {
            self.nodes.iter().filter(|n| n.is_chrome()).collect()
        } else {
            Vec::new()
        };
        tabs.sort_by(|a, b| {
            a.label
                .to_ascii_lowercase()
                .cmp(&b.label.to_ascii_lowercase())
        });

        let dock_h = (h - 104.0).clamp(240.0, 1400.0);
        let mut scroll_col = div()
            .id("horizon-left-dock-scroll")
            .flex_1()
            .overflow_y_scroll()
            .p_1p5()
            .flex()
            .flex_col()
            .gap_1()
            .child(
                div()
                    .px_1()
                    .py_0p5()
                    .text_xs()
                    .font_weight(FontWeight::BOLD)
                    .text_color(rgb(0x7f849c))
                    .child(format!("SESSIONS ({})", sessions.len())),
            );

        for n in sessions {
            scroll_col = scroll_col.child(self.render_dock_row(n, next_addr, cx));
        }

        if !tabs.is_empty() {
            scroll_col = scroll_col.child(
                div()
                    .mt_1p5()
                    .px_1()
                    .py_0p5()
                    .text_xs()
                    .font_weight(FontWeight::BOLD)
                    .text_color(rgb(0x56b6c2))
                    .child(format!("CHROME TABS ({})", tabs.len())),
            );
            for n in tabs {
                scroll_col = scroll_col.child(self.render_dock_row(n, next_addr, cx));
            }
        }

        div()
            .id("horizon-left-dock")
            .absolute()
            .left(px(12.0))
            .top(px(52.0))
            .w(px(244.0))
            .h(px(dock_h))
            .rounded_xl()
            .bg(Hsla::from(rgb(0x0b0f17)).alpha(0.88))
            .border_1()
            .border_color(rgb(0x283044))
            .overflow_hidden()
            .flex()
            .flex_col()
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_mouse_move(|_, _, cx| cx.stop_propagation())
            .on_hover(cx.listener(|this, hovered: &bool, _, cx| {
                if !*hovered && this.dock_hover_addr.is_some() {
                    if let Some(prev) = this.dock_hover_addr.take()
                        && this.hovered_addr.as_deref() == Some(prev.as_str())
                    {
                        this.hovered_addr = None;
                    }
                    this.recompute_carousel_targets();
                    this.sync_live_screen_target();
                    cx.notify();
                }
            }))
            .child(
                div()
                    .px_2p5()
                    .py_2()
                    .bg(rgb(0x111723))
                    .border_b_1()
                    .border_color(rgb(0x232b3b))
                    .flex()
                    .justify_between()
                    .items_center()
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_1p5()
                            .child(
                                div()
                                    .text_xs()
                                    .font_weight(FontWeight::BOLD)
                                    .text_color(rgb(0xcdd6f4))
                                    .child(format!("CARDS ({total})")),
                            )
                            .when(!self.pinned_addrs.is_empty(), |el| {
                                el.child(
                                    div()
                                        .id("dock-unpin-all-btn")
                                        .px_1p5()
                                        .py_0p5()
                                        .rounded_sm()
                                        .bg(rgb(0x3a2f16))
                                        .text_xs()
                                        .font_weight(FontWeight::BOLD)
                                        .text_color(rgb(0xf9e2af))
                                        .cursor_pointer()
                                        .hover(|s| s.bg(rgb(0x4f3f1d)))
                                        .on_click(cx.listener(|this, _, _, cx| {
                                            this.unpin_all(cx);
                                        }))
                                        .child(format!("Unpin ({})", self.pinned_addrs.len())),
                                )
                            }),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_1()
                            .child(
                                div()
                                    .id("dock-quick-find-btn")
                                    .px_1p5()
                                    .py_0p5()
                                    .rounded_sm()
                                    .bg(rgb(0x182236))
                                    .border_1()
                                    .border_color(rgb(0x32415c))
                                    .text_xs()
                                    .font_weight(FontWeight::BOLD)
                                    .text_color(rgb(0x61afef))
                                    .cursor_pointer()
                                    .hover(|s| s.bg(rgb(0x22304d)))
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.quick_find_open = true;
                                        this.quick_find_query.clear();
                                        this.quick_find_selected = 0;
                                        this.trm_open = false;
                                        cx.notify();
                                    }))
                                    .child("Alt+G"),
                            )
                            .child(
                                div()
                                    .id("dock-font-btn")
                                    .px_1p5()
                                    .py_0p5()
                                    .rounded_sm()
                                    .bg(rgb(0x181f2c))
                                    .text_xs()
                                    .font_weight(FontWeight::BOLD)
                                    .text_color(rgb(0xd4dae6))
                                    .cursor_pointer()
                                    .hover(|s| s.bg(rgb(0x243044)))
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.cycle_mono_font(cx);
                                    }))
                                    .child("Aa"),
                            )
                            .child(
                                div()
                                    .id("dock-collapse-btn")
                                    .px_1p5()
                                    .py_0p5()
                                    .rounded_sm()
                                    .bg(rgb(0x181f2c))
                                    .text_xs()
                                    .font_weight(FontWeight::BOLD)
                                    .text_color(rgb(0x7f849c))
                                    .cursor_pointer()
                                    .hover(|s| s.bg(rgb(0x243044)).text_color(rgb(0xffffff)))
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.dock_open = false;
                                        cx.notify();
                                    }))
                                    .child("«"),
                            ),
                    ),
            )
            .child(
                div()
                    .id("dock-font-strip")
                    .px_2p5()
                    .py_1()
                    .bg(rgb(0x0d121c))
                    .border_b_1()
                    .border_color(rgb(0x1c2333))
                    .cursor_pointer()
                    .hover(|s| s.bg(rgb(0x151e2e)))
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.cycle_mono_font(cx);
                    }))
                    .flex()
                    .justify_between()
                    .items_center()
                    .child(
                        div()
                            .font_family(self.mono_font_family.clone())
                            .text_xs()
                            .text_color(rgb(0x89b4fa))
                            .child(format!("Font: {}", self.mono_font_family)),
                    )
                    .child(div().text_xs().text_color(rgb(0x5c6370)).child("↻")),
            )
            .child(scroll_col)
            .into_any_element()
    }

    fn render_quick_find_overlay(&self, w: f32, cx: &mut Context<Self>) -> gpui::AnyElement {
        let matches = self.quick_find_matches();
        let total = self.nodes.len();
        let match_count = matches.len();
        let sel = if matches.is_empty() {
            0
        } else {
            self.quick_find_selected.min(matches.len() - 1)
        };
        let is_empty = self.quick_find_query.is_empty();
        let modal_w = 620.0_f32.min((w - 32.0).max(320.0));
        let modal_left = (w * 0.5 - modal_w * 0.5).max(16.0);

        let mut list_col = div()
            .id("quick-find-results")
            .max_h(px(420.0))
            .overflow_y_scroll()
            .flex()
            .flex_col();

        if matches.is_empty() {
            list_col = list_col.child(
                div()
                    .py_6()
                    .flex()
                    .justify_center()
                    .text_sm()
                    .text_color(rgb(0x7f849c))
                    .child("No matching cards or tabs"),
            );
        } else {
            for (i, n) in matches.into_iter().take(40).enumerate() {
                let is_sel = i == sel;
                let addr = n.address.clone();
                let is_active = self.focused_addr.as_deref() == Some(addr.as_str());
                let st = n.effective_status();
                let (kind_tag, kind_col) = n.kind_badge();
                let right_status = if is_active { "ACTIVE" } else { st.label() };
                let right_col = if is_active {
                    Hsla::from(rgb(0x61afef))
                } else {
                    st.color()
                };

                list_col = list_col.child(
                    div()
                        .id(SharedString::from(format!("qf-row-{i}")))
                        .px_3()
                        .py_2()
                        .bg(if is_sel { rgb(0x1b263b) } else { rgb(0x0f131c) })
                        .border_l_2()
                        .border_color(if is_sel {
                            rgb(0x61afef)
                        } else {
                            rgb(0x0f131c)
                        })
                        .cursor_pointer()
                        .hover(|s| s.bg(rgb(0x172133)))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.quick_find_open = false;
                            this.quick_find_query.clear();
                            this.quick_find_selected = 0;
                            this.focus_session(addr.clone(), cx);
                        }))
                        .flex()
                        .justify_between()
                        .items_center()
                        .gap_3()
                        .child(
                            div()
                                .flex_1()
                                .flex()
                                .items_center()
                                .gap_2()
                                .overflow_hidden()
                                .child(div().size_2().rounded_full().bg(st.color()))
                                .child(
                                    div()
                                        .px_1p5()
                                        .py_0p5()
                                        .rounded_sm()
                                        .bg(rgb(0x171d2b))
                                        .text_xs()
                                        .font_weight(FontWeight::BOLD)
                                        .text_color(kind_col)
                                        .child(kind_tag),
                                )
                                .child(
                                    div()
                                        .text_sm()
                                        .font_weight(if is_sel {
                                            FontWeight::BOLD
                                        } else {
                                            FontWeight::MEDIUM
                                        })
                                        .text_color(if is_sel {
                                            rgb(0xffffff)
                                        } else {
                                            rgb(0xd4dae6)
                                        })
                                        .overflow_hidden()
                                        .child(n.label),
                                )
                                .child(
                                    div()
                                        .font_family(self.mono_font_family.clone())
                                        .text_xs()
                                        .text_color(rgb(0x7f849c))
                                        .overflow_hidden()
                                        .child(format!("{} · {}", n.address, n.workspace)),
                                ),
                        )
                        .child(
                            div()
                                .text_xs()
                                .font_weight(FontWeight::BOLD)
                                .text_color(right_col)
                                .child(right_status),
                        ),
                );
            }
        }

        div()
            .id("quick-find-backdrop")
            .absolute()
            .inset_0()
            .bg(Hsla::from(rgb(0x05070b)).alpha(0.55))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _, _, cx| {
                    this.quick_find_open = false;
                    this.quick_find_query.clear();
                    this.quick_find_selected = 0;
                    cx.stop_propagation();
                    cx.notify();
                }),
            )
            .child(
                div()
                    .id("quick-find-modal")
                    .absolute()
                    .left(px(modal_left))
                    .top(px(88.0))
                    .w(px(modal_w))
                    .rounded_xl()
                    .bg(rgb(0x0f131c))
                    .border_1()
                    .border_color(rgb(0x61afef))
                    .shadow_lg()
                    .overflow_hidden()
                    .flex()
                    .flex_col()
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .on_mouse_move(|_, _, cx| cx.stop_propagation())
                    .child(
                        div()
                            .px_3p5()
                            .py_2p5()
                            .bg(rgb(0x131926))
                            .border_b_1()
                            .border_color(rgb(0x232b3b))
                            .flex()
                            .items_center()
                            .gap_2p5()
                            .child(
                                div()
                                    .px_1p5()
                                    .py_0p5()
                                    .rounded_sm()
                                    .bg(rgb(0x1a263a))
                                    .text_xs()
                                    .font_weight(FontWeight::BOLD)
                                    .text_color(rgb(0x61afef))
                                    .child("Alt+G"),
                            )
                            .child(
                                div()
                                    .flex_1()
                                    .font_family(self.mono_font_family.clone())
                                    .text_base()
                                    .text_color(if is_empty {
                                        rgb(0x6c7388)
                                    } else {
                                        rgb(0xffffff)
                                    })
                                    .child(if is_empty {
                                        "Find card, session, or Chrome tab…▌".to_string()
                                    } else {
                                        format!("{}▌", self.quick_find_query)
                                    }),
                            )
                            .child(
                                div()
                                    .text_xs()
                                    .text_color(rgb(0x7f849c))
                                    .child(format!("{match_count} / {total}")),
                            ),
                    )
                    .child(list_col)
                    .child(
                        div()
                            .px_3p5()
                            .py_1p5()
                            .bg(rgb(0x0b0f17))
                            .border_t_1()
                            .border_color(rgb(0x1c2333))
                            .flex()
                            .justify_between()
                            .text_xs()
                            .text_color(rgb(0x7f849c))
                            .child("↑↓ / Ctrl+N/K navigate  ·  Enter jump  ·  Esc close")
                            .child("Fuzzy match: name, id, workspace, kind"),
                    ),
            )
            .into_any_element()
    }

    fn render_empty_card(&self, cx: &mut Context<Self>) -> gpui::AnyElement {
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
                    .child("Horizon Open"),
            )
            .child(
                div()
                    .text_sm()
                    .text_color(rgb(0xa6adc8))
                    .child("Click any angled plane on the cylindrical wall, or pull #1 from the left."),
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
                    .child(horizon_btn(
                        "empty-pull",
                        "Pull #1 Left (Tab)",
                        true,
                        cx.listener(|this, _, _, cx| this.dismiss_and_pull_next(cx)),
                    ))
                    .child(horizon_btn(
                        "empty-overview",
                        "Overview Grid (O)",
                        false,
                        cx.listener(|this, _, _, cx| {
                            this.overview_mode = true;
                            this.recompute_carousel_targets();
                            cx.notify();
                        }),
                    )),
            )
            .into_any_element()
    }
}

fn compute_equal_plane_rects(
    n: usize,
    stage_x: f32,
    stage_y: f32,
    stage_w: f32,
    stage_h: f32,
) -> Vec<(f32, f32, f32, f32)> {
    let gap = 12.0_f32;
    match n {
        0 => Vec::new(),
        1 => vec![(stage_x, stage_y, stage_w, stage_h)],
        2 => {
            let cw = ((stage_w - gap) * 0.5).max(200.0);
            vec![
                (stage_x, stage_y, cw, stage_h),
                (stage_x + cw + gap, stage_y, cw, stage_h),
            ]
        }
        3 => {
            let cw = ((stage_w - gap * 2.0) / 3.0).max(160.0);
            vec![
                (stage_x, stage_y, cw, stage_h),
                (stage_x + cw + gap, stage_y, cw, stage_h),
                (stage_x + (cw + gap) * 2.0, stage_y, cw, stage_h),
            ]
        }
        _ => {
            let cw = ((stage_w - gap) * 0.5).max(200.0);
            let ch = ((stage_h - gap) * 0.5).max(140.0);
            vec![
                (stage_x, stage_y, cw, ch),
                (stage_x + cw + gap, stage_y, cw, ch),
                (stage_x, stage_y + ch + gap, cw, ch),
                (stage_x + cw + gap, stage_y + ch + gap, cw, ch),
            ]
        }
    }
}

fn lerp_rect(a: (f32, f32, f32, f32), b: (f32, f32, f32, f32), t: f32) -> (f32, f32, f32, f32) {
    (
        lerp_f32(a.0, b.0, t),
        lerp_f32(a.1, b.1, t),
        lerp_f32(a.2, b.2, t),
        lerp_f32(a.3, b.3, t),
    )
}

fn measure_mono_cell(window: &mut Window, base_font: &Font, font_size: f32) -> (f32, f32) {
    let sample_run = TextRun {
        len: 10,
        font: base_font.clone(),
        color: rgb(0xd4dae6).into(),
        background_color: None,
        underline: None,
        strikethrough: None,
    };
    let measured_w = (f32::from(
        window
            .text_system()
            .shape_line("mmmmmmmmmm".into(), px(font_size), &[sample_run], None)
            .width,
    ) / 10.0)
        .max(6.0);
    let font_id = window.text_system().resolve_font(base_font);
    let ascent = f32::from(window.text_system().ascent(font_id, px(font_size)));
    let descent = f32::from(window.text_system().descent(font_id, px(font_size)));
    let cell_h = (ascent + descent.abs()).ceil().max((font_size * 1.25).ceil());
    (measured_w, cell_h)
}

fn paint_vt_frame(
    bounds: Bounds<Pixels>,
    frame_opt: Option<&VtFrame>,
    fallback_msg: &SharedString,
    font_size: f32,
    cell_w: f32,
    cell_h: f32,
    base_font: &Font,
    selection: Option<((usize, usize), (usize, usize))>,
    window: &mut Window,
    cx: &mut App,
) {
    window.paint_quad(fill(bounds, rgb(0x13161b)));
    let origin_x = f32::from(bounds.origin.x) + 10.0;
    let origin_y = f32::from(bounds.origin.y) + 8.0;
    let max_bottom = f32::from(bounds.bottom());

    let Some(frame) = frame_opt else {
        let run = TextRun {
            len: fallback_msg.len(),
            font: base_font.clone(),
            color: rgb(0x7f849c).into(),
            background_color: None,
            underline: None,
            strikethrough: None,
        };
        let shaped = window
            .text_system()
            .shape_line(fallback_msg.clone(), px(font_size), &[run], None);
        let _ = shaped.paint(
            point(px(origin_x), px(origin_y)),
            px(cell_h),
            TextAlign::Left,
            None,
            window,
            cx,
        );
        return;
    };

    let sel_bg = Hsla::from(rgb(0x3e4451)).alpha(0.78);
    for (r_idx, vt_row) in frame.lines.iter().enumerate() {
        let row_y = origin_y + r_idx as f32 * cell_h;
        if row_y > max_bottom - 2.0 {
            break;
        }
        let row_origin = point(px(origin_x), px(row_y));

        if !vt_row.text.is_empty() && !vt_row.spans.is_empty() {
            let runs: Vec<TextRun> = vt_row
                .spans
                .iter()
                .map(|sp| {
                    let mut f = base_font.clone();
                    if sp.bold {
                        f.weight = FontWeight::BOLD;
                    }
                    if sp.italic {
                        f.style = FontStyle::Italic;
                    }
                    TextRun {
                        len: sp.byte_len,
                        font: f,
                        color: sp.fg,
                        background_color: sp.bg,
                        underline: sp.underline.then_some(UnderlineStyle {
                            thickness: px(1.0),
                            color: Some(sp.fg),
                            wavy: false,
                        }),
                        strikethrough: None,
                    }
                })
                .collect();
            let shaped = window.text_system().shape_line(
                vt_row.text.clone(),
                px(font_size),
                &runs,
                Some(px(cell_w)),
            );
            let _ = shaped.paint_background(
                row_origin,
                px(cell_h),
                TextAlign::Left,
                None,
                window,
                cx,
            );

            if let Some((s_start, s_end)) = selection
                && r_idx >= s_start.0
                && r_idx <= s_end.0
            {
                let c0 = if r_idx == s_start.0 { s_start.1 } else { 0 };
                let c1 = if r_idx == s_end.0 {
                    s_end.1 + 1
                } else {
                    vt_row.plain_cells.len().max(1)
                };
                if c1 > c0 {
                    window.paint_quad(fill(
                        Bounds::new(
                            point(px(origin_x + c0 as f32 * cell_w), px(row_y)),
                            size(px((c1 - c0) as f32 * cell_w), px(cell_h)),
                        ),
                        sel_bg,
                    ));
                }
            }

            let _ = shaped.paint(
                row_origin,
                px(cell_h),
                TextAlign::Left,
                None,
                window,
                cx,
            );
        }
    }

    if frame.cursor_visible && frame.scrollback_offset == 0 {
        let (cr, cc) = frame.cursor;
        let cx_px = origin_x + cc as f32 * cell_w;
        let cy_px = origin_y + cr as f32 * cell_h;
        if cy_px + cell_h <= max_bottom + 2.0 {
            window.paint_quad(fill(
                Bounds::new(
                    point(px(cx_px), px(cy_px + 2.0)),
                    size(px(2.5), px(cell_h - 4.0)),
                ),
                Hsla::from(rgb(0x61afef)).alpha(0.95),
            ));
        }
    }
}

fn resize_strip(
    id: &'static str,
    cursor_style: CursorStyle,
    edge: ResizeEdge,
    cx: &mut Context<HorizonApp>,
) -> impl IntoElement {
    let base = div().id(id).absolute().cursor(cursor_style).on_mouse_down(
        MouseButton::Left,
        cx.listener(move |this, ev: &MouseDownEvent, _, cx| {
            this.resize_drag = Some((edge, ev.position, this.panel_w, this.panel_h));
            cx.stop_propagation();
        }),
    );

    match edge {
        ResizeEdge::Left => base.left_0().top_3().bottom_3().w(px(7.0)),
        ResizeEdge::Right => base.right_0().top_3().bottom_3().w(px(7.0)),
        ResizeEdge::Top => base.top_0().left_3().right_3().h(px(7.0)),
        ResizeEdge::Bottom => base.bottom_0().left_3().right_3().h(px(7.0)),
        ResizeEdge::BottomRight | ResizeEdge::BottomLeft => base,
    }
}

fn corner_grip(
    id: &'static str,
    cursor_style: CursorStyle,
    edge: ResizeEdge,
    cx: &mut Context<HorizonApp>,
) -> impl IntoElement {
    let base = div()
        .id(id)
        .absolute()
        .bottom_0()
        .size(px(14.0))
        .cursor(cursor_style)
        .flex()
        .items_end()
        .justify_end()
        .p_1()
        .on_mouse_down(
            MouseButton::Left,
            cx.listener(move |this, ev: &MouseDownEvent, _, cx| {
                this.resize_drag = Some((edge, ev.position, this.panel_w, this.panel_h));
                cx.stop_propagation();
            }),
        )
        .child(div().size_1p5().rounded_xs().bg(rgb(0x45475a)));

    match edge {
        ResizeEdge::BottomRight => base.right_0(),
        ResizeEdge::BottomLeft => base.left_0(),
        _ => base,
    }
}

fn lineage_btn(
    label: String,
    target_addr: String,
    accent: Hsla,
    cx: &mut Context<HorizonApp>,
) -> impl IntoElement {
    div()
        .id(SharedString::from(format!("hlineage-{target_addr}")))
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

fn horizon_btn(
    id: &'static str,
    label: impl Into<SharedString>,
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
        .child(label.into())
}

// ---------------------------------------------------------------------------
// Slash Command Discovery & Prompt Query Matcher
// ---------------------------------------------------------------------------

#[derive(Clone, Debug)]
struct SlashCmd {
    name: SharedString,
    description: SharedString,
    source: &'static str,
}

fn extract_md_description(content: &str) -> String {
    let mut lines = content.lines();
    if lines.next().is_some_and(|l| l.trim() == "---") {
        for l in lines.by_ref() {
            let trimmed = l.trim();
            if trimmed == "---" {
                break;
            }
            if let Some(rest) = trimmed.strip_prefix("description:") {
                let cleaned = rest
                    .trim()
                    .trim_matches(|c| c == '"' || c == '\'')
                    .trim();
                if !cleaned.is_empty() {
                    return truncate_chars(cleaned, 96);
                }
            }
        }
    }
    for l in content.lines() {
        let t = l.trim();
        if t.is_empty() || t == "---" || t.starts_with('#') {
            continue;
        }
        return truncate_chars(t, 96);
    }
    String::new()
}

fn scan_claude_dir(
    base: &std::path::Path,
    cmd_source: &'static str,
    skill_source: &'static str,
    out: &mut Vec<SlashCmd>,
) {
    let commands_dir = base.join("commands");
    if let Ok(entries) = std::fs::read_dir(&commands_dir) {
        for entry in entries.flatten() {
            let path = entry.path();
            if path.extension().and_then(|s| s.to_str()) != Some("md") {
                continue;
            }
            let Some(stem) = path.file_stem().and_then(|s| s.to_str()) else {
                continue;
            };
            if stem.starts_with('.') {
                continue;
            }
            let desc = std::fs::read_to_string(&path)
                .map(|c| extract_md_description(&c))
                .unwrap_or_default();
            out.push(SlashCmd {
                name: format!("/{stem}").into(),
                description: desc.into(),
                source: cmd_source,
            });
        }
    }

    let skills_dir = base.join("skills");
    if let Ok(entries) = std::fs::read_dir(&skills_dir) {
        for entry in entries.flatten() {
            let path = entry.path();
            if !path.is_dir() {
                continue;
            }
            let Some(dir_name) = path.file_name().and_then(|s| s.to_str()) else {
                continue;
            };
            if dir_name.starts_with('.') {
                continue;
            }
            let skill_md = path.join("SKILL.md");
            if !skill_md.is_file() {
                continue;
            }
            let desc = std::fs::read_to_string(&skill_md)
                .map(|c| extract_md_description(&c))
                .unwrap_or_default();
            out.push(SlashCmd {
                name: format!("/{dir_name}").into(),
                description: desc.into(),
                source: skill_source,
            });
        }
    }
}

fn load_global_slash_commands() -> Vec<SlashCmd> {
    let builtins: &[(&str, &str)] = &[
        ("/clear", "Clear conversation history and free up context"),
        ("/compact", "Compact conversation context with optional instructions"),
        ("/config", "Open settings / configuration view"),
        ("/context", "Inspect current token & context window usage"),
        ("/cost", "Show session token usage and cost summary"),
        ("/doctor", "Run diagnostics on Claude Code installation"),
        ("/effort", "Set model reasoning effort level"),
        ("/export", "Export conversation transcript to file or clipboard"),
        ("/help", "Show available commands and keybindings"),
        ("/init", "Initialize CLAUDE.md project memory in this repo"),
        ("/login", "Switch or re-authenticate Claude account"),
        ("/logout", "Sign out of current Claude account"),
        ("/mcp", "Inspect and manage connected MCP servers"),
        ("/memory", "Edit project or user CLAUDE.md memory files"),
        ("/model", "Switch active Claude model"),
        ("/permissions", "View or edit tool allow/deny rules"),
        ("/plan", "Enter plan mode to design before editing"),
        ("/rename", "Rename this Claude Code session"),
        ("/resume", "Resume a previous conversation"),
        ("/review", "Review pending git changes or pull request"),
        ("/status", "Show session status, version, account, and MCP state"),
        ("/tasks", "List and manage background tasks"),
        ("/theme", "Change terminal color theme"),
        ("/usage", "Show plan rate limits and usage quotas"),
        ("/vim", "Toggle Vim keybindings in prompt editor"),
        ("/voice", "Toggle push-to-talk Hold-Space voice dictation"),
    ];

    let mut by_name: HashMap<String, SlashCmd> = HashMap::new();
    for (name, desc) in builtins {
        by_name.insert(
            (*name).to_string(),
            SlashCmd {
                name: (*name).into(),
                description: (*desc).into(),
                source: "builtin",
            },
        );
    }

    if let Some(home) = std::env::var_os("HOME") {
        let mut custom = Vec::new();
        scan_claude_dir(&std::path::PathBuf::from(home).join(".claude"), "cmd", "skill", &mut custom);
        for cmd in custom {
            by_name.insert(cmd.name.to_string(), cmd);
        }
    }

    let mut out: Vec<SlashCmd> = by_name.into_values().collect();
    out.sort_by(|a, b| a.name.cmp(&b.name));
    out
}

fn load_project_slash_commands(cwd: &str) -> Vec<SlashCmd> {
    if cwd.is_empty() {
        return Vec::new();
    }
    let claude_dir = std::path::Path::new(cwd).join(".claude");
    if !claude_dir.is_dir() {
        return Vec::new();
    }
    let mut out = Vec::new();
    scan_claude_dir(&claude_dir, "project", "project", &mut out);
    out.sort_by(|a, b| a.name.cmp(&b.name));
    out
}

fn extract_live_slash_query(screen: &str) -> Option<String> {
    for line in screen
        .lines()
        .rev()
        .filter(|l| !l.trim().is_empty())
        .take(18)
    {
        let trimmed = line.trim_start();
        if trimmed.starts_with("─") || trimmed.starts_with("› Message from") {
            continue;
        }
        let rest_opt = trimmed
            .strip_prefix('❯')
            .or_else(|| trimmed.strip_prefix('›'))
            .or_else(|| trimmed.strip_prefix('>'));
        let Some(rest_raw) = rest_opt else {
            continue;
        };
        let rest = rest_raw.trim_start_matches(|c: char| c.is_whitespace() || c == '\u{00a0}');
        let rest = rest.trim_end();
        if !rest.starts_with('/') || rest.chars().any(char::is_whitespace) {
            return None;
        }
        let after = &rest[1..];
        if after
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | ':' | '.'))
        {
            return Some(rest.to_string());
        }
        return None;
    }
    None
}

fn filter_slash_commands(all: &[SlashCmd], query: &str, limit: usize) -> Vec<SlashCmd> {
    let q = query.trim_start_matches('/').to_lowercase();
    let mut scored: Vec<(u8, &SlashCmd)> = Vec::new();
    for cmd in all {
        let stem = cmd.name.trim_start_matches('/').to_lowercase();
        if q.is_empty() {
            scored.push((0, cmd));
        } else if stem == q {
            scored.push((0, cmd));
        } else if stem.starts_with(&q) {
            scored.push((1, cmd));
        } else if stem.contains(&q) {
            scored.push((2, cmd));
        } else if cmd.description.to_lowercase().contains(&q) {
            scored.push((3, cmd));
        }
    }
    scored.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.name.cmp(&b.1.name)));
    scored
        .into_iter()
        .take(limit)
        .map(|(_, c)| c.clone())
        .collect()
}

const TERM_FONT_SIZE: f32 = 19.0;
static INSTALLED_MONO_FONTS: OnceLock<Vec<String>> = OnceLock::new();

fn installed_mono_fonts(window: &Window) -> &'static [String] {
    INSTALLED_MONO_FONTS
        .get_or_init(|| {
            const PREFERRED: [&str; 9] = [
                "JetBrains Mono",
                "Ubuntu Sans Mono",
                "Aptos Mono",
                "Noto Sans Mono",
                "Ubuntu Mono",
                "Liberation Mono",
                "DejaVu Sans Mono",
                "Courier New",
                "FreeMono",
            ];
            let available = window.text_system().all_font_names();
            let found: Vec<String> = PREFERRED
                .iter()
                .filter(|cand| available.iter().any(|name| name == *cand))
                .map(|cand| (*cand).to_string())
                .collect();
            if found.is_empty() {
                vec!["DejaVu Sans Mono".to_string()]
            } else {
                found
            }
        })
        .as_slice()
}

fn default_mono_font_family(window: &Window) -> SharedString {
    installed_mono_fonts(window)
        .first()
        .cloned()
        .unwrap_or_else(|| "DejaVu Sans Mono".to_string())
        .into()
}

fn terminal_mono_font(family: SharedString) -> Font {
    let mut f = font(family.clone());
    let fallbacks: Vec<String> = ["DejaVu Sans Mono", "FreeMono", "DejaVu Sans", "Noto Color Emoji"]
        .into_iter()
        .filter(|fb| *fb != family.as_ref())
        .map(str::to_string)
        .collect();
    if !fallbacks.is_empty() {
        f.fallbacks = Some(FontFallbacks::from_fonts(fallbacks));
    }
    f
}

// ---------------------------------------------------------------------------
// Unified Framed `hc connect` VT100 Terminal Engine + Kitty Input Modes
// ---------------------------------------------------------------------------

const FRAME_DATA: u8 = 0;
const FRAME_CREDIT: u8 = 1;
const FRAME_CLOSE: u8 = 2;
const FRAME_RESIZE: u8 = 3;
const FRAME_FOCUS: u8 = 4;

#[derive(Clone)]
struct VtSpan {
    byte_len: usize,
    fg: Hsla,
    bg: Option<Hsla>,
    bold: bool,
    italic: bool,
    underline: bool,
}

#[derive(Clone)]
struct VtRow {
    text: SharedString,
    spans: Vec<VtSpan>,
    plain_cells: Vec<String>,
}

#[derive(Clone)]
struct VtFrame {
    addr: String,
    lines: Vec<VtRow>,
    cursor: (u16, u16),
    cursor_visible: bool,
    scrollback_offset: usize,
    prompt_tail_text: SharedString,
    rev: u64,
}

fn ansi_idx_to_rgb(idx: u8) -> u32 {
    const PALETTE_16: [u32; 16] = [
        0x21252b, // 0 black
        0xe06c75, // 1 red
        0x98c379, // 2 green
        0xe5c07b, // 3 yellow
        0x61afef, // 4 blue
        0xc678dd, // 5 magenta
        0x56b6c2, // 6 cyan
        0xabb2bf, // 7 white
        0x5c6370, // 8 bright black
        0xe06c75, // 9 bright red
        0x98c379, // 10 bright green
        0xe5c07b, // 11 bright yellow
        0x61afef, // 12 bright blue
        0xc678dd, // 13 bright magenta
        0x56b6c2, // 14 bright cyan
        0xffffff, // 15 bright white
    ];
    if idx < 16 {
        return PALETTE_16[idx as usize];
    }
    if idx < 232 {
        let c = idx - 16;
        let r_i = c / 36;
        let g_i = (c % 36) / 6;
        let b_i = c % 6;
        let map = |v: u8| if v == 0 { 0u32 } else { (55 + v as u32 * 40).min(255) };
        return (map(r_i) << 16) | (map(g_i) << 8) | map(b_i);
    }
    let v = (8 + (idx - 232) as u32 * 10).min(255);
    (v << 16) | (v << 8) | v
}

fn vt_color_to_hsla(c: vt100::Color, is_fg: bool) -> Hsla {
    match c {
        vt100::Color::Default => {
            if is_fg {
                rgb(0xd4dae6).into()
            } else {
                rgb(0x13161b).into()
            }
        }
        vt100::Color::Idx(i) => rgb(ansi_idx_to_rgb(i)).into(),
        vt100::Color::Rgb(r, g, b) => {
            rgb(((r as u32) << 16) | ((g as u32) << 8) | (b as u32)).into()
        }
    }
}

fn push_vt_span(
    spans: &mut Vec<VtSpan>,
    byte_len: usize,
    fg: Hsla,
    bg: Option<Hsla>,
    bold: bool,
    italic: bool,
    underline: bool,
) {
    if byte_len == 0 {
        return;
    }
    if let Some(last) = spans.last_mut()
        && last.fg == fg
        && last.bg == bg
        && last.bold == bold
        && last.italic == italic
        && last.underline == underline
    {
        last.byte_len += byte_len;
    } else {
        spans.push(VtSpan {
            byte_len,
            fg,
            bg,
            bold,
            italic,
            underline,
        });
    }
}

fn snapshot_vt_screen(addr: &str, parser: &vt100::Parser, rev: u64) -> VtFrame {
    let screen = parser.screen();
    let (rows_nz, cols_nz) = screen.size();
    let rows = rows_nz.get();
    let cols = cols_nz.get();
    let mut lines = Vec::with_capacity(rows as usize);
    let mut tail_rows: Vec<String> = Vec::with_capacity(rows as usize);
    let default_fg: Hsla = rgb(0xd4dae6).into();

    for r in 0..rows {
        let mut row_text = String::with_capacity(cols as usize);
        let mut spans: Vec<VtSpan> = Vec::new();
        let mut plain_cells: Vec<String> = Vec::with_capacity(cols as usize);
        let mut row_plain = String::with_capacity(cols as usize);

        for c in 0..cols {
            let Some(cell) = screen.cell(r, c) else {
                plain_cells.push(" ".to_string());
                row_text.push(' ');
                row_plain.push(' ');
                push_vt_span(&mut spans, 1, default_fg, None, false, false, false);
                continue;
            };
            if cell.is_wide_continuation() {
                plain_cells.push(String::new());
                // Keep column advance aligned with the 2-column glyph in `row_text`.
                row_text.push(' ');
                let prev_bg = spans.last().and_then(|sp| sp.bg);
                push_vt_span(&mut spans, 1, default_fg, prev_bg, false, false, false);
                continue;
            }
            let raw_contents = cell.contents();
            let piece: &str = if raw_contents.is_empty() {
                " "
            } else {
                &raw_contents
            };
            let clean_piece: String = piece
                .chars()
                .map(|ch| if ch == '\n' || ch == '\r' || ch == '\0' { ' ' } else { ch })
                .collect();
            let piece_str = if clean_piece.is_empty() { " " } else { clean_piece.as_str() };
            plain_cells.push(piece_str.to_string());
            row_plain.push_str(piece_str);

            let inv = cell.inverse();
            let mut fg = if inv {
                vt_color_to_hsla(cell.bgcolor(), false)
            } else {
                vt_color_to_hsla(cell.fgcolor(), true)
            };
            let bg = if inv {
                Some(vt_color_to_hsla(cell.fgcolor(), true))
            } else if !matches!(cell.bgcolor(), vt100::Color::Default) {
                Some(vt_color_to_hsla(cell.bgcolor(), false))
            } else {
                None
            };
            if cell.dim() {
                fg = fg.alpha(0.62);
            }
            let bold = cell.bold();
            let italic = cell.italic();
            let underline = cell.underline();
            let byte_len = piece_str.len();
            row_text.push_str(piece_str);

            push_vt_span(&mut spans, byte_len, fg, bg, bold, italic, underline);
        }
        tail_rows.push(row_plain.trim_end().to_string());
        lines.push(VtRow {
            text: row_text.into(),
            spans,
            plain_cells,
        });
    }

    let tail_start = tail_rows.len().saturating_sub(24);
    let prompt_tail_text: SharedString = tail_rows[tail_start..].join("\n").into();

    VtFrame {
        addr: addr.to_string(),
        lines,
        cursor: screen.cursor_position(),
        cursor_visible: !screen.hide_cursor(),
        scrollback_offset: screen.scrollback(),
        prompt_tail_text,
        rev,
    }
}

#[derive(Clone, Default)]
struct TermInputModes {
    kitty_stack: Vec<u32>,
    bracketed_paste: bool,
    app_cursor: bool,
    mouse_sgr: bool,
    modify_other_keys: u8,
    sync_output: bool,
    sync_started: Option<Instant>,
    esc_buf: Vec<u8>,
}

impl TermInputModes {
    fn kitty_flags(&self) -> u32 {
        self.kitty_stack.last().copied().unwrap_or(0)
    }

    fn reset(&mut self) {
        self.kitty_stack.clear();
        self.bracketed_paste = false;
        self.app_cursor = false;
        self.mouse_sgr = false;
        self.modify_other_keys = 0;
        self.sync_output = false;
        self.sync_started = None;
        self.esc_buf.clear();
    }

    fn feed(&mut self, bytes: &[u8]) {
        for &b in bytes {
            if self.esc_buf.is_empty() {
                if b == 0x1b {
                    self.esc_buf.push(0x1b);
                }
                continue;
            }
            if self.esc_buf.len() == 1 {
                if b == b'[' {
                    self.esc_buf.push(b'[');
                } else {
                    self.esc_buf.clear();
                    if b == 0x1b {
                        self.esc_buf.push(0x1b);
                    }
                }
                continue;
            }
            if b == 0x1b {
                self.esc_buf.clear();
                self.esc_buf.push(0x1b);
            } else if (0x40..=0x7e).contains(&b) {
                self.esc_buf.push(b);
                let seq = self.esc_buf[2..].to_vec();
                self.esc_buf.clear();
                self.apply_csi(&seq);
            } else if self.esc_buf.len() < 48 && (0x20..=0x3f).contains(&b) {
                self.esc_buf.push(b);
            } else {
                self.esc_buf.clear();
            }
        }
    }

    fn apply_csi(&mut self, seq: &[u8]) {
        if seq == b"!p" {
            self.reset();
            return;
        }

        let Some(&last) = seq.last() else {
            return;
        };
        let body = &seq[..seq.len() - 1];
        if (last == b'h' || last == b'l') && let Some(dec_params) = body.strip_prefix(b"?") {
            let enable = last == b'h';
            if let Ok(params_str) = std::str::from_utf8(dec_params) {
                for p in params_str.split(';') {
                    match p {
                        "2026" => {
                            self.sync_output = enable;
                            self.sync_started = enable.then(Instant::now);
                        }
                        "2004" => self.bracketed_paste = enable,
                        "1" => self.app_cursor = enable,
                        "1000" | "1002" | "1003" | "1006" => {
                            if enable {
                                self.mouse_sgr = true;
                            } else if p == "1000" || p == "1006" {
                                self.mouse_sgr = false;
                            }
                        }
                        _ => {}
                    }
                }
            }
            return;
        }

        if last == b'm' && let Some(rest) = body.strip_prefix(b">4;") {
            if let Ok(s) = std::str::from_utf8(rest)
                && let Ok(val) = s.parse::<u8>()
            {
                self.modify_other_keys = val;
            }
            return;
        }
        if last == b'u' {
            if let Some(rest) = body.strip_prefix(b">") {
                let flags = std::str::from_utf8(rest)
                    .ok()
                    .and_then(|s| s.split(';').next())
                    .and_then(|s| if s.is_empty() { Some(0) } else { s.parse::<u32>().ok() })
                    .unwrap_or(0);
                if self.kitty_stack.len() >= 32 {
                    self.kitty_stack.remove(0);
                }
                self.kitty_stack.push(flags);
            } else if let Some(rest) = body.strip_prefix(b"<") {
                let n = std::str::from_utf8(rest)
                    .ok()
                    .and_then(|s| if s.is_empty() { Some(1) } else { s.parse::<usize>().ok() })
                    .unwrap_or(1);
                let keep = self.kitty_stack.len().saturating_sub(n);
                self.kitty_stack.truncate(keep);
            } else if let Some(rest) = body.strip_prefix(b"=")
                && let Ok(s) = std::str::from_utf8(rest)
            {
                let mut parts = s.split(';');
                let flags = parts
                    .next()
                    .and_then(|p| if p.is_empty() { Some(0) } else { p.parse::<u32>().ok() })
                    .unwrap_or(0);
                let mode = parts
                    .next()
                    .and_then(|p| p.parse::<u8>().ok())
                    .unwrap_or(1);
                match mode {
                    1 => {
                        if let Some(top) = self.kitty_stack.last_mut() {
                            *top = flags;
                        } else {
                            self.kitty_stack.push(flags);
                        }
                    }
                    2 => {
                        if let Some(top) = self.kitty_stack.last_mut() {
                            *top |= flags;
                        } else {
                            self.kitty_stack.push(flags);
                        }
                    }
                    3 => {
                        if let Some(top) = self.kitty_stack.last_mut() {
                            *top &= !flags;
                        }
                    }
                    _ => {}
                }
            }
        }
    }
}

fn write_frame(
    w: &mut BufWriter<ChildStdin>,
    channel: u32,
    kind: u8,
    payload: &[u8],
) -> std::io::Result<()> {
    w.write_all(&channel.to_le_bytes())?;
    w.write_all(&[kind])?;
    w.write_all(&(payload.len() as u32).to_le_bytes())?;
    w.write_all(payload)?;
    w.flush()
}

fn read_frame(r: &mut BufReader<ChildStdout>) -> std::io::Result<(u32, u8, Vec<u8>)> {
    let mut hdr = [0u8; 9];
    r.read_exact(&mut hdr)?;
    let channel = u32::from_le_bytes([hdr[0], hdr[1], hdr[2], hdr[3]]);
    let kind = hdr[4];
    let len = u32::from_le_bytes([hdr[5], hdr[6], hdr[7], hdr[8]]) as usize;
    if len > 16 * 1024 * 1024 {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            "frame payload too large",
        ));
    }
    let mut payload = vec![0u8; len];
    r.read_exact(&mut payload)?;
    Ok((channel, kind, payload))
}

struct ObserverSlot {
    addr: String,
    parser: vt100::Parser,
}

struct PtyState {
    desired_addr: Option<String>,
    desired_cols: u16,
    desired_rows: u16,
    active_channel: Option<u32>,
    active_addr: Option<String>,
    active_cols: u16,
    active_rows: u16,
    pending_attach_id: Option<(u64, String, u16, u16)>,
    desired_observers: Vec<String>,
    observers: HashMap<u32, ObserverSlot>,
    pending_observer_reqs: HashMap<u64, String>,
    next_rpc_id: u64,
    modes: TermInputModes,
    parser: vt100::Parser,
    rev: u64,
}

struct LiveTerminalShared {
    writer: Mutex<Option<BufWriter<ChildStdin>>>,
    state: Mutex<PtyState>,
    latest_frames: Mutex<(u64, HashMap<String, VtFrame>)>,
    latest_cv: Condvar,
    wake_cv: Condvar,
    stop: AtomicBool,
}

#[derive(Clone)]
struct LiveTerminalHandle(Arc<LiveTerminalShared>);

impl LiveTerminalHandle {
    fn publish_frame_locked(&self, rev_counter: &mut u64, addr: &str, parser: &vt100::Parser) {
        *rev_counter = rev_counter.wrapping_add(1);
        let rev = *rev_counter;
        let frame = snapshot_vt_screen(addr, parser, rev);
        if let Ok(mut latest) = self.0.latest_frames.lock() {
            latest.0 = rev;
            latest.1.insert(addr.to_string(), frame);
            self.0.latest_cv.notify_one();
        }
    }

    fn publish_locked(&self, s: &mut PtyState, addr: &str) {
        self.publish_frame_locked(&mut s.rev, addr, &s.parser);
    }

    fn send_attach_req(
        w: &mut BufWriter<ChildStdin>,
        s: &mut PtyState,
        addr: String,
        cols: u16,
        rows: u16,
    ) {
        let id = s.next_rpc_id;
        s.next_rpc_id += 1;
        s.pending_attach_id = Some((id, addr.clone(), cols, rows));
        if let Ok(req) = serde_json::to_vec(&serde_json::json!({
            "jsonrpc": "2.0",
            "id": id,
            "method": "terminal.attach",
            "params": {
                "terminal": addr,
                "cols": cols,
                "rows": rows,
                "history": 400,
                "observe": false,
                "resize_notifications": true,
                "resumed": true
            }
        })) {
            let _ = write_frame(w, 0, FRAME_DATA, &req);
        }
    }

    fn send_observer_attach_req(
        w: &mut BufWriter<ChildStdin>,
        s: &mut PtyState,
        addr: String,
    ) {
        let id = s.next_rpc_id;
        s.next_rpc_id += 1;
        s.pending_observer_reqs.insert(id, addr.clone());
        if let Ok(req) = serde_json::to_vec(&serde_json::json!({
            "jsonrpc": "2.0",
            "id": id,
            "method": "terminal.attach",
            "params": {
                "terminal": addr,
                "cols": 120,
                "rows": 36,
                "history": 200,
                "observe": true,
                "resize_notifications": true
            }
        })) {
            let _ = write_frame(w, 0, FRAME_DATA, &req);
        }
    }

    fn set_target(&self, addr: Option<String>, cols: u16, rows: u16) {
        let filtered = addr.filter(|a| !a.starts_with("tab:"));
        let cols = cols.clamp(30, 260);
        let rows = rows.clamp(10, 100);
        let Ok(mut w_guard) = self.0.writer.lock() else {
            return;
        };
        let Ok(mut s_guard) = self.0.state.lock() else {
            return;
        };
        s_guard.desired_cols = cols;
        s_guard.desired_rows = rows;
        if s_guard.desired_addr == filtered {
            return;
        }
        s_guard.desired_addr = filtered.clone();
        let old_ch = s_guard.active_channel.take();
        s_guard.active_addr = None;
        s_guard.pending_attach_id = None;
        s_guard.modes.reset();

        // If the newly focused terminal was open as an observer, close that observer channel first.
        let dup_obs: Vec<u32> = s_guard
            .observers
            .iter()
            .filter(|(_, slot)| filtered.as_deref() == Some(slot.addr.as_str()))
            .map(|(&ch, _)| ch)
            .collect();
        for ch in &dup_obs {
            s_guard.observers.remove(ch);
        }
        if let Some(target) = filtered.as_deref() {
            s_guard.pending_observer_reqs.retain(|_, a| a != target);
        }

        if let Some(w) = w_guard.as_mut() {
            for ch in dup_obs {
                let _ = write_frame(w, ch, FRAME_CLOSE, &[]);
            }
            if let Some(ch) = old_ch {
                let _ = write_frame(w, ch, FRAME_CLOSE, &[]);
            }
            if let Some(new_addr) = filtered {
                Self::send_attach_req(w, &mut s_guard, new_addr, cols, rows);
            }
        }
        self.0.wake_cv.notify_one();
    }

    fn set_observers(&self, addrs: Vec<String>) {
        let Ok(mut w_guard) = self.0.writer.lock() else {
            return;
        };
        let Ok(mut s_guard) = self.0.state.lock() else {
            return;
        };
        let mut clean: Vec<String> = Vec::new();
        for a in addrs {
            if a.starts_with("tab:") || s_guard.desired_addr.as_deref() == Some(a.as_str()) {
                continue;
            }
            if !clean.contains(&a) {
                clean.push(a);
                if clean.len() >= 4 {
                    break;
                }
            }
        }
        if s_guard.desired_observers == clean {
            return;
        }
        s_guard.desired_observers = clean;

        let to_close: Vec<u32> = s_guard
            .observers
            .iter()
            .filter(|(_, slot)| !s_guard.desired_observers.contains(&slot.addr))
            .map(|(&ch, _)| ch)
            .collect();
        for ch in &to_close {
            s_guard.observers.remove(ch);
        }
        let desired_snapshot = s_guard.desired_observers.clone();
        let primary_snapshot = s_guard.desired_addr.clone();
        s_guard
            .pending_observer_reqs
            .retain(|_, a| desired_snapshot.contains(a));

        if let Ok(mut latest) = self.0.latest_frames.lock() {
            latest
                .1
                .retain(|k, _| primary_snapshot.as_deref() == Some(k.as_str()) || desired_snapshot.contains(k));
        }

        if let Some(w) = w_guard.as_mut() {
            for ch in to_close {
                let _ = write_frame(w, ch, FRAME_CLOSE, &[]);
            }
            let needed: Vec<String> = desired_snapshot
                .into_iter()
                .filter(|a| {
                    !s_guard.observers.values().any(|slot| slot.addr == *a)
                        && !s_guard.pending_observer_reqs.values().any(|p| p == a)
                })
                .collect();
            for addr in needed {
                Self::send_observer_attach_req(w, &mut s_guard, addr);
            }
        }
    }

    fn resize(&self, cols: u16, rows: u16) {
        let cols = cols.clamp(30, 260);
        let rows = rows.clamp(10, 100);
        let Ok(mut w_guard) = self.0.writer.lock() else {
            return;
        };
        let Ok(mut s_guard) = self.0.state.lock() else {
            return;
        };
        s_guard.desired_cols = cols;
        s_guard.desired_rows = rows;
        let Some(ch) = s_guard.active_channel else {
            return;
        };
        if s_guard.active_cols == cols && s_guard.active_rows == rows {
            return;
        }
        s_guard.active_cols = cols;
        s_guard.active_rows = rows;
        if let (Some(rows_nz), Some(cols_nz)) = (NonZeroU16::new(rows), NonZeroU16::new(cols)) {
            s_guard.parser.set_size(rows_nz, cols_nz);
        }
        if let Some(w) = w_guard.as_mut() {
            let mut payload = [0u8; 4];
            payload[0..2].copy_from_slice(&cols.to_le_bytes());
            payload[2..4].copy_from_slice(&rows.to_le_bytes());
            let _ = write_frame(w, ch, FRAME_RESIZE, &payload);
        }
        if let Some(addr) = s_guard.active_addr.clone() {
            self.publish_locked(&mut s_guard, &addr);
        }
    }

    fn scroll_delta(&self, delta_lines: i32) {
        let Ok(mut w_guard) = self.0.writer.lock() else {
            return;
        };
        let Ok(mut s_guard) = self.0.state.lock() else {
            return;
        };
        let Some(ch) = s_guard.active_channel else {
            return;
        };
        if s_guard.parser.screen().alternate_screen() {
            let bytes: &[u8] = if s_guard.modes.mouse_sgr {
                if delta_lines > 0 { b"\x1b[<64;1;1M" } else { b"\x1b[<65;1;1M" }
            } else if delta_lines > 0 {
                b"\x1b[A\x1b[A"
            } else {
                b"\x1b[B\x1b[B"
            };
            if let Some(w) = w_guard.as_mut() {
                let _ = write_frame(w, ch, FRAME_DATA, bytes);
            }
            return;
        }
        let cur = s_guard.parser.screen().scrollback() as i32;
        let next = (cur + delta_lines).max(0) as usize;
        if next != cur as usize {
            s_guard.parser.screen_mut().set_scrollback(next);
            if let Some(addr) = s_guard.active_addr.clone() {
                self.publish_locked(&mut s_guard, &addr);
            }
        }
    }

    fn reset_scrollback(&self) {
        let Ok(mut s_guard) = self.0.state.lock() else {
            return;
        };
        if s_guard.parser.screen().scrollback() > 0 {
            s_guard.parser.screen_mut().set_scrollback(0);
            if let Some(addr) = s_guard.active_addr.clone() {
                self.publish_locked(&mut s_guard, &addr);
            }
        }
    }

    fn send_bytes(&self, bytes: &[u8]) -> bool {
        if bytes.is_empty() {
            return true;
        }
        let ch = match self.0.state.lock() {
            Ok(s) => s.active_channel,
            Err(_) => return false,
        };
        let Some(channel) = ch else {
            return false;
        };
        let Ok(mut w_guard) = self.0.writer.lock() else {
            return false;
        };
        if let Some(w) = w_guard.as_mut() {
            write_frame(w, channel, FRAME_DATA, bytes).is_ok()
        } else {
            false
        }
    }

    fn modes(&self) -> (u32, bool, bool, u8) {
        if let Ok(s) = self.0.state.lock() {
            (
                s.modes.kitty_flags(),
                s.modes.bracketed_paste,
                s.modes.app_cursor,
                s.modes.modify_other_keys,
            )
        } else {
            (0, false, false, 0)
        }
    }

    fn is_attached(&self, addr: &str) -> bool {
        self.0
            .state
            .lock()
            .is_ok_and(|s| s.active_channel.is_some() && s.active_addr.as_deref() == Some(addr))
    }

    fn stop(&self) {
        self.0.stop.store(true, Ordering::Relaxed);
        if let Ok(mut w) = self.0.writer.lock() {
            *w = None;
        }
        self.0.wake_cv.notify_all();
        self.0.latest_cv.notify_all();
    }
}

fn start_live_terminal() -> LiveTerminalHandle {
    let shared = Arc::new(LiveTerminalShared {
        writer: Mutex::new(None),
        state: Mutex::new(PtyState {
            desired_addr: None,
            desired_cols: 120,
            desired_rows: 36,
            active_channel: None,
            active_addr: None,
            active_cols: 120,
            active_rows: 36,
            pending_attach_id: None,
            desired_observers: Vec::new(),
            observers: HashMap::new(),
            pending_observer_reqs: HashMap::new(),
            next_rpc_id: 2,
            modes: TermInputModes::default(),
            parser: vt100::Parser::new(
                NonZeroU16::new(36).unwrap(),
                NonZeroU16::new(120).unwrap(),
                2000,
            ),
            rev: 0,
        }),
        latest_frames: Mutex::new((0, HashMap::new())),
        latest_cv: Condvar::new(),
        wake_cv: Condvar::new(),
        stop: AtomicBool::new(false),
    });

    let handle = LiveTerminalHandle(Arc::clone(&shared));
    let thread_handle = handle.clone();
    let _ = std::thread::Builder::new()
        .name("horizon-hc-vt".to_string())
        .spawn(move || {
            while !thread_handle.0.stop.load(Ordering::Relaxed) {
                let mut child = match Command::new("hc")
                    .arg("connect")
                    .stdin(Stdio::piped())
                    .stdout(Stdio::piped())
                    .stderr(Stdio::null())
                    .spawn()
                {
                    Ok(c) => c,
                    Err(_) => {
                        if let Ok(s) = thread_handle.0.state.lock() {
                            let _ = thread_handle
                                .0
                                .wake_cv
                                .wait_timeout(s, Duration::from_millis(300));
                        }
                        continue;
                    }
                };

                let Some(stdin) = child.stdin.take() else {
                    let _ = child.kill();
                    let _ = child.wait();
                    continue;
                };
                let Some(stdout) = child.stdout.take() else {
                    let _ = child.kill();
                    let _ = child.wait();
                    continue;
                };

                let mut writer = BufWriter::new(stdin);
                let mut reader = BufReader::new(stdout);

                if writer
                    .write_all(
                        b"{\"jsonrpc\":\"2.0\",\"id\":1,\"method\":\"hello\",\"params\":{\"framed\":true}}\n",
                    )
                    .is_err()
                    || writer.flush().is_err()
                {
                    let _ = child.kill();
                    let _ = child.wait();
                    continue;
                }

                let mut hello_reply = String::new();
                if reader.read_line(&mut hello_reply).ok().unwrap_or(0) == 0 {
                    let _ = child.kill();
                    let _ = child.wait();
                    continue;
                }

                {
                    if let Ok(mut w_guard) = thread_handle.0.writer.lock()
                        && let Ok(mut s_guard) = thread_handle.0.state.lock()
                    {
                        s_guard.active_channel = None;
                        s_guard.active_addr = None;
                        s_guard.pending_attach_id = None;
                        s_guard.observers.clear();
                        s_guard.pending_observer_reqs.clear();
                        s_guard.next_rpc_id = 2;
                        s_guard.modes.reset();
                        if let Some(addr) = s_guard.desired_addr.clone() {
                            let cols = s_guard.desired_cols;
                            let rows = s_guard.desired_rows;
                            LiveTerminalHandle::send_attach_req(
                                &mut writer,
                                &mut s_guard,
                                addr,
                                cols,
                                rows,
                            );
                        }
                        let obs_list = s_guard.desired_observers.clone();
                        for obs_addr in obs_list {
                            if s_guard.desired_addr.as_deref() != Some(obs_addr.as_str()) {
                                LiveTerminalHandle::send_observer_attach_req(
                                    &mut writer,
                                    &mut s_guard,
                                    obs_addr,
                                );
                            }
                        }
                        *w_guard = Some(writer);
                    }
                }

                let mut primary_dirty = false;
                let mut dirty_observers: HashSet<u32> = HashSet::new();

                while !thread_handle.0.stop.load(Ordering::Relaxed) {
                    let Ok((ch, kind, payload)) = read_frame(&mut reader) else {
                        break;
                    };

                    if ch == 0 && kind == FRAME_DATA {
                        let Ok(val) = serde_json::from_slice::<serde_json::Value>(&payload) else {
                            continue;
                        };
                        let Some(id) = val.get("id").and_then(|v| v.as_u64()) else {
                            continue;
                        };
                        let Ok(mut w_guard) = thread_handle.0.writer.lock() else {
                            break;
                        };
                        let Ok(mut s_guard) = thread_handle.0.state.lock() else {
                            break;
                        };

                        if let Some((pid, addr, cols, rows)) = s_guard.pending_attach_id.clone()
                            && pid == id
                        {
                            s_guard.pending_attach_id = None;
                            if let Some(chan) = val.pointer("/result/channel").and_then(|v| v.as_u64())
                            {
                                let chan_u32 = chan as u32;
                                if s_guard.desired_addr.as_deref() == Some(addr.as_str()) {
                                    let actual_cols = val
                                        .pointer("/result/terminal/cols")
                                        .and_then(|v| v.as_u64())
                                        .map(|v| (v as u16).clamp(20, 300))
                                        .unwrap_or(cols);
                                    let actual_rows = val
                                        .pointer("/result/terminal/rows")
                                        .and_then(|v| v.as_u64())
                                        .map(|v| (v as u16).clamp(10, 120))
                                        .unwrap_or(rows);
                                    s_guard.active_channel = Some(chan_u32);
                                    s_guard.active_addr = Some(addr.clone());
                                    s_guard.active_cols = actual_cols;
                                    s_guard.active_rows = actual_rows;
                                    s_guard.modes.reset();
                                    s_guard.parser = vt100::Parser::new(
                                        NonZeroU16::new(actual_rows).unwrap(),
                                        NonZeroU16::new(actual_cols).unwrap(),
                                        2000,
                                    );
                                    if let Some(w) = w_guard.as_mut() {
                                        let _ = write_frame(w, chan_u32, FRAME_FOCUS, &[1u8]);
                                    }
                                    thread_handle.publish_locked(&mut s_guard, &addr);
                                    primary_dirty = false;
                                } else if let Some(w) = w_guard.as_mut() {
                                    let _ = write_frame(w, chan_u32, FRAME_CLOSE, &[]);
                                }
                            }
                        } else if let Some(obs_addr) = s_guard.pending_observer_reqs.remove(&id)
                            && let Some(chan) = val.pointer("/result/channel").and_then(|v| v.as_u64())
                        {
                            let chan_u32 = chan as u32;
                            if s_guard.desired_observers.contains(&obs_addr)
                                && s_guard.desired_addr.as_deref() != Some(obs_addr.as_str())
                            {
                                let actual_cols = val
                                    .pointer("/result/terminal/cols")
                                    .and_then(|v| v.as_u64())
                                    .map(|v| (v as u16).clamp(20, 300))
                                    .unwrap_or(120);
                                let actual_rows = val
                                    .pointer("/result/terminal/rows")
                                    .and_then(|v| v.as_u64())
                                    .map(|v| (v as u16).clamp(10, 120))
                                    .unwrap_or(36);
                                let parser = vt100::Parser::new(
                                    NonZeroU16::new(actual_rows).unwrap(),
                                    NonZeroU16::new(actual_cols).unwrap(),
                                    2000,
                                );
                                thread_handle.publish_frame_locked(&mut s_guard.rev, &obs_addr, &parser);
                                s_guard.observers.insert(
                                    chan_u32,
                                    ObserverSlot {
                                        addr: obs_addr,
                                        parser,
                                    },
                                );
                            } else if let Some(w) = w_guard.as_mut() {
                                let _ = write_frame(w, chan_u32, FRAME_CLOSE, &[]);
                            }
                        }
                    } else if ch != 0 {
                        let Ok(mut w_guard) = thread_handle.0.writer.lock() else {
                            break;
                        };
                        let Ok(mut s_guard) = thread_handle.0.state.lock() else {
                            break;
                        };
                        if s_guard.active_channel == Some(ch) {
                            match kind {
                                FRAME_DATA => {
                                    if !payload.is_empty() {
                                        if let Some(w) = w_guard.as_mut() {
                                            let credit = (payload.len() as u32).to_le_bytes();
                                            let _ = write_frame(w, ch, FRAME_CREDIT, &credit);
                                        }
                                        s_guard.modes.feed(&payload);
                                        s_guard.parser.process(&payload);
                                        primary_dirty = true;
                                    }
                                }
                                FRAME_RESIZE => {
                                    if payload.len() >= 4 {
                                        let new_cols =
                                            u16::from_le_bytes([payload[0], payload[1]]).clamp(20, 300);
                                        let new_rows =
                                            u16::from_le_bytes([payload[2], payload[3]]).clamp(10, 120);
                                        s_guard.active_cols = new_cols;
                                        s_guard.active_rows = new_rows;
                                        if let (Some(rows_nz), Some(cols_nz)) =
                                            (NonZeroU16::new(new_rows), NonZeroU16::new(new_cols))
                                        {
                                            s_guard.parser.set_size(rows_nz, cols_nz);
                                        }
                                        primary_dirty = true;
                                    }
                                }
                                FRAME_CLOSE => {
                                    s_guard.active_channel = None;
                                    s_guard.active_addr = None;
                                    primary_dirty = false;
                                }
                                _ => {}
                            }
                        } else if s_guard.observers.contains_key(&ch) {
                            match kind {
                                FRAME_DATA => {
                                    if !payload.is_empty() {
                                        if let Some(w) = w_guard.as_mut() {
                                            let credit = (payload.len() as u32).to_le_bytes();
                                            let _ = write_frame(w, ch, FRAME_CREDIT, &credit);
                                        }
                                        if let Some(slot) = s_guard.observers.get_mut(&ch) {
                                            slot.parser.process(&payload);
                                            dirty_observers.insert(ch);
                                        }
                                    }
                                }
                                FRAME_RESIZE => {
                                    if payload.len() >= 4 {
                                        let new_cols =
                                            u16::from_le_bytes([payload[0], payload[1]]).clamp(20, 300);
                                        let new_rows =
                                            u16::from_le_bytes([payload[2], payload[3]]).clamp(10, 120);
                                        if let Some(slot) = s_guard.observers.get_mut(&ch) {
                                            if let (Some(rows_nz), Some(cols_nz)) =
                                                (NonZeroU16::new(new_rows), NonZeroU16::new(new_cols))
                                            {
                                                slot.parser.set_size(rows_nz, cols_nz);
                                            }
                                            dirty_observers.insert(ch);
                                        }
                                    }
                                }
                                FRAME_CLOSE => {
                                    s_guard.observers.remove(&ch);
                                    dirty_observers.remove(&ch);
                                }
                                _ => {}
                            }
                        }
                    }

                    // Coalesce burst frames and wait for DEC Synchronized Output (`?2026l`) before publishing
                    if reader.buffer().len() < 9 && (primary_dirty || !dirty_observers.is_empty()) {
                        let Ok(mut s_guard) = thread_handle.0.state.lock() else {
                            break;
                        };
                        if primary_dirty {
                            let sync_timed_out = s_guard
                                .modes
                                .sync_started
                                .is_some_and(|t| t.elapsed() >= Duration::from_millis(60));
                            if !s_guard.modes.sync_output || sync_timed_out {
                                if sync_timed_out {
                                    s_guard.modes.sync_output = false;
                                    s_guard.modes.sync_started = None;
                                }
                                if let Some(addr) = s_guard.active_addr.clone() {
                                    thread_handle.publish_locked(&mut s_guard, &addr);
                                }
                                primary_dirty = false;
                            }
                        }
                        if !dirty_observers.is_empty() {
                            let mut rev = s_guard.rev;
                            for obs_ch in dirty_observers.drain() {
                                if let Some(slot) = s_guard.observers.get(&obs_ch) {
                                    thread_handle.publish_frame_locked(
                                        &mut rev,
                                        &slot.addr,
                                        &slot.parser,
                                    );
                                }
                            }
                            s_guard.rev = rev;
                        }
                    }
                }

                if let Ok(mut w_guard) = thread_handle.0.writer.lock() {
                    *w_guard = None;
                }
                if let Ok(mut s_guard) = thread_handle.0.state.lock() {
                    s_guard.active_channel = None;
                    s_guard.active_addr = None;
                    s_guard.pending_attach_id = None;
                    s_guard.observers.clear();
                    s_guard.pending_observer_reqs.clear();
                }
                let _ = child.kill();
                let _ = child.wait();

                if !thread_handle.0.stop.load(Ordering::Relaxed)
                    && let Ok(s) = thread_handle.0.state.lock()
                {
                    let _ = thread_handle
                        .0
                        .wake_cv
                        .wait_timeout(s, Duration::from_millis(250));
                }
            }
        });

    handle
}

fn encode_pty_key_down(
    ev: &KeyDownEvent,
    kitty_flags: u32,
    app_cursor: bool,
    modify_other_keys: u8,
) -> Option<Vec<u8>> {
    let mods = &ev.keystroke.modifiers;
    let key = ev.keystroke.key.as_str();
    let report_events = (kitty_flags & 0x02) != 0;
    let report_all = (kitty_flags & 0x08) != 0;
    let xterm_mod: u8 = 1
        + if mods.shift { 1 } else { 0 }
        + if mods.alt { 2 } else { 0 }
        + if mods.control { 4 } else { 0 };

    if mods.control {
        if key.len() == 1 {
            let b = key.as_bytes()[0];
            if b.is_ascii_lowercase() {
                return Some(vec![b - b'a' + 1]);
            }
        }
        return match key {
            "backspace" => Some(vec![0x17]),
            "[" => Some(vec![0x1b]),
            "\\" => Some(vec![0x1c]),
            "]" => Some(vec![0x1d]),
            "6" | "^" => Some(vec![0x1e]),
            "-" | "_" => Some(vec![0x1f]),
            "space" => Some(vec![0x00]),
            _ => None,
        };
    }

    match key {
        "space" => {
            if report_events {
                let et = if ev.is_held { 2 } else { 1 };
                Some(format!("\x1b[32;{xterm_mod}:{et}u").into_bytes())
            } else if report_all {
                Some(b"\x1b[32u".to_vec())
            } else {
                Some(b" ".to_vec())
            }
        }
        "enter" => {
            if mods.shift {
                if (kitty_flags & 0x01) != 0 || modify_other_keys >= 2 {
                    Some(b"\x1b[13;2u".to_vec())
                } else {
                    Some(b"\n".to_vec())
                }
            } else {
                Some(b"\r".to_vec())
            }
        }
        "tab" => {
            if mods.shift {
                Some(b"\x1b[Z".to_vec())
            } else {
                Some(b"\t".to_vec())
            }
        }
        "backspace" => Some(b"\x7f".to_vec()),
        "escape" => Some(b"\x1b".to_vec()),
        "up" | "down" | "right" | "left" => {
            let code = match key {
                "up" => 'A',
                "down" => 'B',
                "right" => 'C',
                _ => 'D',
            };
            if xterm_mod > 1 {
                Some(format!("\x1b[1;{xterm_mod}{code}").into_bytes())
            } else if app_cursor {
                Some(format!("\x1bO{code}").into_bytes())
            } else {
                Some(format!("\x1b[{code}").into_bytes())
            }
        }
        "home" | "end" => {
            let code = if key == "home" { 'H' } else { 'F' };
            if xterm_mod > 1 {
                Some(format!("\x1b[1;{xterm_mod}{code}").into_bytes())
            } else {
                Some(format!("\x1b[{code}").into_bytes())
            }
        }
        "delete" | "pageup" | "pagedown" => {
            let num = match key {
                "delete" => 3,
                "pageup" => 5,
                _ => 6,
            };
            if xterm_mod > 1 {
                Some(format!("\x1b[{num};{xterm_mod}~").into_bytes())
            } else {
                Some(format!("\x1b[{num}~").into_bytes())
            }
        }
        _ => {
            if let Some(ch) = ev
                .keystroke
                .key_char
                .as_deref()
                .filter(|ch| !ch.is_empty() && ch.chars().all(|c| !c.is_control()))
            {
                Some(ch.as_bytes().to_vec())
            } else {
                let mut chars = key.chars();
                if let (Some(c), None) = (chars.next(), chars.next())
                    && !c.is_control()
                {
                    Some(key.as_bytes().to_vec())
                } else {
                    None
                }
            }
        }
    }
}

fn encode_pty_key_up(ev: &KeyUpEvent, kitty_flags: u32) -> Option<Vec<u8>> {
    if (kitty_flags & 0x02) == 0 {
        return None;
    }
    let mods = &ev.keystroke.modifiers;
    let xterm_mod: u8 = 1
        + if mods.shift { 1 } else { 0 }
        + if mods.alt { 2 } else { 0 }
        + if mods.control { 4 } else { 0 };

    match ev.keystroke.key.as_str() {
        "space" => Some(format!("\x1b[32;{xterm_mod}:3u").into_bytes()),
        "enter" => Some(format!("\x1b[13;{xterm_mod}:3u").into_bytes()),
        "escape" => Some(format!("\x1b[27;{xterm_mod}:3u").into_bytes()),
        "tab" => Some(format!("\x1b[9;{xterm_mod}:3u").into_bytes()),
        "backspace" => Some(format!("\x1b[127;{xterm_mod}:3u").into_bytes()),
        _ => {
            if (kitty_flags & 0x08) != 0
                && let Some(ch) = ev.keystroke.key_char.as_deref()
            {
                let mut chars = ch.chars();
                if let (Some(c), None) = (chars.next(), chars.next())
                    && !c.is_control()
                {
                    return Some(format!("\x1b[{};{xterm_mod}:3u", c as u32).into_bytes());
                }
            }
            None
        }
    }
}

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

fn url_host(url: &str) -> String {
    let without_scheme = url
        .split_once("://")
        .map(|(_, rest)| rest)
        .unwrap_or(url);
    without_scheme
        .split('/')
        .next()
        .filter(|s| !s.is_empty())
        .unwrap_or("web")
        .to_string()
}

fn truncate_chars(s: &str, max_chars: usize) -> String {
    let mut chars = s.chars();
    let head: String = chars.by_ref().take(max_chars).collect();
    if chars.next().is_some() {
        format!("{head}…")
    } else {
        head
    }
}

fn match_related_tabs(
    node: &CarouselNode,
    screen: &str,
    tabs: &[ChromeTab],
) -> Vec<(ChromeTab, SharedString)> {
    if tabs.is_empty() {
        return Vec::new();
    }

    let ref_url = node
        .labels
        .get("ref_url")
        .map(|s| s.trim().to_lowercase())
        .filter(|s| !s.is_empty());
    let ref_title = node
        .labels
        .get("ref_title")
        .map(|s| s.trim().to_lowercase())
        .filter(|s| !s.is_empty());

    // Extract URLs visible in the terminal buffer
    let screen_urls: Vec<String> = screen
        .split_whitespace()
        .filter_map(|tok| {
            let trimmed = tok.trim_matches(|c: char| {
                matches!(c, '"' | '\'' | '(' | ')' | '[' | ']' | '<' | '>' | ',' | ';' | '.')
            });
            (trimmed.starts_with("http://") || trimmed.starts_with("https://"))
                .then(|| trimmed.to_lowercase())
        })
        .collect();

    // Extract meaningful project/workspace/cwd tokens
    let stop: HashSet<&str> = HashSet::from([
        "home", "kaustubh", "documents", "users", "code", "docs", "src", "main", "bash", "zsh",
        "shell", "local", "default", "claude", "pilot",
    ]);
    let mut tokens: Vec<String> = Vec::new();
    let mut push_tokens = |text: &str| {
        for raw in text.split(|c: char| !c.is_alphanumeric() && c != '-' && c != '_') {
            let low = raw.to_lowercase();
            if low.len() >= 3 && !stop.contains(low.as_str()) && !tokens.contains(&low) {
                tokens.push(low);
            }
        }
    };
    push_tokens(node.label.as_ref());
    push_tokens(node.workspace.as_ref());
    for seg in node.cwd.as_ref().rsplit('/').take(2) {
        push_tokens(seg);
    }

    let mut scored: Vec<(i32, ChromeTab, SharedString)> = tabs
        .iter()
        .filter_map(|tab| {
            let url_low = tab.url.to_lowercase();
            let title_low = tab.title.to_lowercase();
            if url_low.starts_with("chrome://") || url_low.starts_with("chrome-extension://") {
                return None;
            }

            let mut score = 0;
            let mut reason: Option<String> = None;

            if let Some(ref ru) = ref_url
                && url_low.contains(ru.as_str())
            {
                score += 100;
                reason = Some("ref_url".to_string());
            }
            if let Some(ref rt) = ref_title
                && title_low.contains(rt.as_str())
            {
                score += 85;
                reason.get_or_insert_with(|| "ref_title".to_string());
            }
            if screen_urls.iter().any(|su| {
                let su_base = su.trim_end_matches('/');
                url_low.starts_with(su_base) || su_base.starts_with(url_low.trim_end_matches('/'))
            }) {
                score += 75;
                reason.get_or_insert_with(|| "terminal URL".to_string());
            }

            for tok in &tokens {
                if url_low.contains(tok.as_str()) || title_low.contains(tok.as_str()) {
                    score += 25;
                    reason.get_or_insert_with(|| format!("matches {tok}"));
                }
            }

            if score >= 25 {
                if url_low.starts_with("http://localhost") || url_low.starts_with("http://127.0.0.1")
                {
                    score += 10;
                }
                if tab.active {
                    score += 5;
                }
                Some((
                    score,
                    tab.clone(),
                    SharedString::from(reason.unwrap_or_else(|| "related".to_string())),
                ))
            } else {
                None
            }
        })
        .collect();

    scored.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.id.cmp(&b.1.id)));
    scored
        .into_iter()
        .take(4)
        .map(|(_, tab, reason)| (tab, reason))
        .collect()
}

fn main() {
    application()
        .with_quit_mode(QuitMode::LastWindowClosed)
        .run(|cx: &mut App| {
            cx.bind_keys([
                KeyBinding::new("alt-n", DismissAndNext, Some("Horizon")),
                KeyBinding::new("alt-right", DismissAndNext, Some("Horizon")),
                KeyBinding::new("alt-p", RecallDismissed, Some("Horizon")),
                KeyBinding::new("alt-left", RecallDismissed, Some("Horizon")),
                KeyBinding::new("alt-o", ToggleOverview, Some("Horizon")),
                KeyBinding::new("alt-f", ToggleCurtain, Some("Horizon")),
                KeyBinding::new("alt-enter", ToggleCurtain, Some("Horizon")),
                KeyBinding::new("alt-c", ToggleShowTabs, Some("Horizon")),
                KeyBinding::new("alt-x", CloseFocusedTab, Some("Horizon")),
                KeyBinding::new("alt-w", SimulateWaiting, Some("Horizon")),
                KeyBinding::new("alt-r", RefreshFleet, Some("Horizon")),
                KeyBinding::new("alt-escape", EscapeAction, Some("Horizon")),
                KeyBinding::new("alt-1", SelectRelated1, Some("Horizon")),
                KeyBinding::new("alt-2", SelectRelated2, Some("Horizon")),
                KeyBinding::new("alt-3", SelectRelated3, Some("Horizon")),
                KeyBinding::new("alt-4", SelectRelated4, Some("Horizon")),
                KeyBinding::new("alt-5", SelectRelated5, Some("Horizon")),
                KeyBinding::new("alt-6", SelectRelated6, Some("Horizon")),
                KeyBinding::new("alt-shift-1", SetDeepFocus, Some("Horizon")),
                KeyBinding::new("alt-shift-2", SetFlow, Some("Horizon")),
                KeyBinding::new("alt-shift-3", SetPollStack, Some("Horizon")),
                KeyBinding::new("alt--", ShrinkFovea, Some("Horizon")),
                KeyBinding::new("alt-=", ExpandFovea, Some("Horizon")),
                KeyBinding::new("alt-b", BringRelatedTab, Some("Horizon")),
                KeyBinding::new("alt-a", ToggleAutoBring, Some("Horizon")),
                KeyBinding::new("alt-t", ToggleTrm, Some("Horizon")),
                KeyBinding::new("alt-g", ToggleQuickFind, Some("Horizon")),
                KeyBinding::new("ctrl-p", ToggleQuickFind, Some("Horizon")),
                KeyBinding::new("alt-i", TogglePinFocused, Some("Horizon")),
            ]);

            let target_display = cx.primary_display().or_else(|| {
                let mut displays = cx.displays();
                displays.sort_by(|a, b| {
                    a.bounds()
                        .origin
                        .x
                        .partial_cmp(&b.bounds().origin.x)
                        .unwrap_or(std::cmp::Ordering::Equal)
                });
                displays.get(displays.len() / 2).cloned()
            });

            let (display_id, win_size) = if let Some(display) = target_display {
                let d_size = display.bounds().size;
                (
                    Some(display.id()),
                    size(d_size.width * 0.94, d_size.height * 0.92),
                )
            } else {
                (None, size(px(3456.0), px(1944.0)))
            };

            let bounds = Bounds::centered(display_id, win_size, cx);
            cx.open_window(
                WindowOptions {
                    window_bounds: Some(WindowBounds::Windowed(bounds)),
                    display_id,
                    ..Default::default()
                },
                move |window, cx| {
                    let view = cx.new(|cx| HorizonApp::new(win_size, cx));
                    view.focus_handle(cx).focus(window, cx);
                    view
                },
            )
            .detach_and_log_err(cx);
            cx.activate(true);
        });
}

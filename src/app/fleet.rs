use std::{
    collections::{HashMap, HashSet},
    time::{Duration, Instant},
};

use gpui::{Context, Point, Pixels, SharedString, Window, point};

use crate::{
    actions::*,
    attention::{build_arcs, judge_session},
    carousel::{terminal_label, 
        Camera, CarouselNode, EffectiveStatus, FocusMode, NodeOrigin, PHI, PriorityRank,
        RING_CENTER_Z, cylinder_plane_corners, golden_fovea_size, golden_rect_fit, hover_card_rect,
        lerp_f32, lerp_pt, point_in_quad, wrap_angle, wrap_angle_diff,
    },
    chrome_bridge::{ChromeCommand, ChromeTab, match_related_tabs, truncate_chars, url_host},
    herdr::{HcLsOutput, fetch_hc_ls, run_hc, terminal_detail},
};

use super::FoveaApp;

impl FoveaApp {
    pub(crate) fn is_pinned(&self, addr: &str) -> bool {
        self.pinned_addrs.iter().any(|a| a == addr)
    }

    pub(crate) fn prune_missing_pins(&mut self) {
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

    pub(crate) fn base_plane_addrs(&self) -> Vec<String> {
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

    pub(crate) fn active_peek_addr(&self) -> Option<String> {
        if self.overview_mode || self.curtain_down || !self.dock_pointer_inside {
            return None;
        }
        let base = self.base_plane_addrs();
        if base.len() >= 4 {
            return None;
        }
        let candidate = self
            .dock_hover_addr
            .as_deref()
            .filter(|a| self.nodes.iter().any(|n| n.address == *a) && !base.iter().any(|b| b == *a))
            .map(str::to_string)
            .or_else(|| {
                self.last_peek_addr
                    .as_deref()
                    .filter(|a| {
                        self.nodes.iter().any(|n| n.address == *a)
                            && !base.iter().any(|b| b == *a)
                    })
                    .map(str::to_string)
            })
            .or_else(|| {
                self.arcs
                    .ring
                    .iter()
                    .find(|a| !base.contains(a))
                    .cloned()
            })?;
        Some(candidate)
    }

    pub(crate) fn toggle_pin(&mut self, addr: String, cx: &mut Context<Self>) {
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

    pub(crate) fn unpin_all(&mut self, cx: &mut Context<Self>) {
        if !self.pinned_addrs.is_empty() {
            self.pinned_addrs.clear();
            self.sync_live_screen_target();
            self.recompute_carousel_targets();
            cx.notify();
        }
    }

    pub(crate) fn on_toggle_pin_focused(
        &mut self,
        _: &TogglePinFocused,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(addr) = self.focused_addr.clone() {
            self.toggle_pin(addr, cx);
        }
    }

    pub(crate) fn select_related_satellite(&mut self, index: usize, cx: &mut Context<Self>) {
        let base = self.base_plane_addrs();
        if base.len() > 1 {
            if let Some(addr) = base.get(index).cloned() {
                self.focus_session(addr, cx);
            }
            return;
        }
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

    pub(crate) fn cycle_pinned(&mut self, delta: isize, cx: &mut Context<Self>) {
        let base = self.base_plane_addrs();
        if base.len() < 2 {
            return;
        }
        let cur_idx = self
            .focused_addr
            .as_deref()
            .and_then(|f| base.iter().position(|a| a == f))
            .unwrap_or(0);
        let next_idx = (cur_idx as isize + delta).rem_euclid(base.len() as isize) as usize;
        self.focus_session(base[next_idx].clone(), cx);
    }

    pub(crate) fn on_next_pinned(&mut self, _: &NextPinned, _w: &mut Window, cx: &mut Context<Self>) {
        self.cycle_pinned(1, cx);
    }

    pub(crate) fn on_prev_pinned(&mut self, _: &PrevPinned, _w: &mut Window, cx: &mut Context<Self>) {
        self.cycle_pinned(-1, cx);
    }

    pub(crate) fn on_select_related_1(&mut self, _: &SelectRelated1, _w: &mut Window, cx: &mut Context<Self>) {
        self.select_related_satellite(0, cx);
    }
    pub(crate) fn on_select_related_2(&mut self, _: &SelectRelated2, _w: &mut Window, cx: &mut Context<Self>) {
        self.select_related_satellite(1, cx);
    }
    pub(crate) fn on_select_related_3(&mut self, _: &SelectRelated3, _w: &mut Window, cx: &mut Context<Self>) {
        self.select_related_satellite(2, cx);
    }
    pub(crate) fn on_select_related_4(&mut self, _: &SelectRelated4, _w: &mut Window, cx: &mut Context<Self>) {
        self.select_related_satellite(3, cx);
    }
    pub(crate) fn on_select_related_5(&mut self, _: &SelectRelated5, _w: &mut Window, cx: &mut Context<Self>) {
        self.select_related_satellite(4, cx);
    }
    pub(crate) fn on_select_related_6(&mut self, _: &SelectRelated6, _w: &mut Window, cx: &mut Context<Self>) {
        self.select_related_satellite(5, cx);
    }

    pub(crate) fn refresh_now(&mut self, cx: &mut Context<Self>) {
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

    pub(crate) fn merge_fleet(&mut self, output: HcLsOutput, cx: &mut Context<Self>) -> bool {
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
        let mut layout_changed = self.machines_summary != new_machines_summary || self.nodes.is_empty();
        let mut changed = layout_changed;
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
                let stopped = node.raw_status != term.status || node.turn != term.turn;
                let is_focused = self.focused_addr.as_deref() == Some(term.address.as_str());
                let new_label = terminal_label(&term, node.title.as_deref(), node.live_cwd.as_deref());
                let new_ws: SharedString = term
                    .where_field
                    .clone()
                    .map(SharedString::from)
                    .unwrap_or_else(|| node.workspace.clone());
                let new_cwd: SharedString = node
                    .live_cwd
                    .clone()
                    .or_else(|| term.cwd.clone())
                    .map(SharedString::from)
                    .unwrap_or_else(|| node.cwd.clone());
                let meta_changed = node.raw_status != term.status
                    || node.parent != term.parent
                    || node.label != new_label
                    || node.workspace != new_ws
                    || node.cwd != new_cwd;
                if meta_changed {
                    layout_changed = true;
                    changed = true;
                } else if node.turn != term.turn && is_focused {
                    changed = true;
                }
                node.raw_status = term.status;
                node.turn = term.turn;
                node.parent = term.parent;
                // `hc ls` lists no labels; `load_terminal_labels` reads them once with `hc get`.
                node.label = new_label;
                node.workspace = new_ws;
                node.cwd = new_cwd;
                if stopped {
                    // A new turn can bring a new title or folder: read them again.
                    self.labels_loaded.remove(&node.address);
                    node.stopped_at = Some(now);
                    node.asks = false;
                    node.msg = "".into();
                    node.judged = None;
                }
                self.nodes.push(node);
            } else {
                layout_changed = true;
                changed = true;
                let spawn_theta = -0.35 - (i as f32 / total as f32) * 0.7;
                self.nodes
                    .push(CarouselNode::from_terminal(term, spawn_theta, 1180.0));
            }
        }
        // Any remaining non-chrome entries in `existing` were removed terminals
        if !existing.is_empty() {
            layout_changed = true;
            changed = true;
        }
        self.nodes.extend(chrome_kept);

        let live_addrs: HashSet<String> = self.nodes.iter().map(|n| n.address.clone()).collect();
        self.prune_missing_pins();
        self.judge_stopped_sessions(cx);
        self.load_terminal_labels(cx);

        // Time alone moves cards between the arcs, so check them on every poll.
        let prev_arcs = self.arcs.clone();
        self.sync_arcs();
        if layout_changed || self.arcs != prev_arcs {
            changed = true;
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

    pub(crate) fn sync_chrome_nodes(&mut self) {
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
        self.prune_missing_pins();
        self.sync_arcs();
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

    pub(crate) fn sync_arcs(&mut self) {
        let live: HashSet<&str> = self.nodes.iter().map(|n| n.address.as_str()).collect();
        self.forward.retain(|a| live.contains(a.as_str()));
        if self.forward.is_empty() {
            self.back_at = None;
        }
        self.arcs = build_arcs(
            &self.nodes,
            &self.base_plane_addrs(),
            self.focused_addr.as_deref(),
            &self.forward,
            self.back_at,
            Instant::now(),
        );
    }

    /// Reads, in the background, what each newly stopped session asks for.
    /// Reads the labels of terminals seen for the first time, one `hc get` each, in sequence.
    fn load_terminal_labels(&mut self, cx: &mut Context<Self>) {
        let fresh: Vec<String> = self
            .nodes
            .iter()
            .filter(|n| !n.is_chrome() && !self.labels_loaded.contains(&n.address))
            .map(|n| n.address.clone())
            .collect();
        if fresh.is_empty() {
            return;
        }
        self.labels_loaded.extend(fresh.iter().cloned());
        cx.spawn(async move |this, cx| {
            for addr in fresh {
                let labels = cx
                    .background_executor()
                    .spawn({
                        let addr = addr.clone();
                        async move { terminal_detail(&addr) }
                    })
                    .await;
                let Some(detail) = labels else { continue };
                let _ = this.update(cx, |app, cx| {
                    if let Some(node) = app.nodes.iter_mut().find(|n| n.address == addr) {
                        node.labels = detail.labels;
                        node.title = detail.title;
                        node.live_cwd = detail.foreground.and_then(|f| f.cwd);
                        if let Some(cwd) = &node.live_cwd {
                            node.cwd = cwd.clone().into();
                        }
                        // The next poll renames the card from these details.
                        cx.notify();
                    }
                });
            }
        })
        .detach();
    }

    fn judge_stopped_sessions(&mut self, cx: &mut Context<Self>) {
        for node in &mut self.nodes {
            let key = (node.turn, node.raw_status.clone());
            let stopped = node.effective_status() == EffectiveStatus::Waiting
                || node.raw_status.as_deref() == Some("done");
            if node.is_chrome() || !stopped || node.judged.as_ref() == Some(&key) {
                continue;
            }
            let first_sight = node.judged.is_none() && node.stopped_at.is_none();
            node.judged = Some(key.clone());
            let addr = node.address.clone();
            cx.spawn(async move |this, cx| {
                if !first_sight {
                    // Claude Code reports `done` twice; the second report carries the message.
                    cx.background_executor().timer(Duration::from_secs(4)).await;
                }
                let result = cx
                    .background_executor()
                    .spawn({
                        let addr = addr.clone();
                        async move { judge_session(&addr) }
                    })
                    .await;
                let _ = this.update(cx, |app, cx| {
                    let Some(node) = app.nodes.iter_mut().find(|n| n.address == addr) else {
                        return;
                    };
                    if node.judged.as_ref() != Some(&key)
                        || (node.turn, node.raw_status.clone()) != key
                    {
                        return;
                    }
                    let Ok(judgement) = result else {
                        node.judged = None; // The next poll tries again.
                        return;
                    };
                    node.msg = if crate::demo::redacting() {
                        crate::demo::redact_text(&judgement.msg).into()
                    } else {
                        judgement.msg.into()
                    };
                    node.asks = judgement.asks;
                    if first_sight {
                        node.stopped_at = Instant::now().checked_sub(judgement.age);
                    }
                    app.recompute_carousel_targets();
                    cx.notify();
                });
            })
            .detach();
        }
    }

    /// Assigns cylindrical `(theta, radius, elev_y, opacity)` and flat Overview tile
    /// coordinates to every node.
    pub(crate) fn recompute_carousel_targets(&mut self) {
        if crate::demo::redacting() {
            self.scrub_names();
        }
        self.sync_arcs();

        let addr_to_idx: HashMap<String, usize> = self
            .nodes
            .iter()
            .enumerate()
            .map(|(i, n)| (n.address.clone(), i))
            .collect();
        for node in &mut self.nodes {
            let (urgency, label) = match node.effective_status() {
                _ if node.is_chrome() => (0.10, "open Chrome tab"),
                EffectiveStatus::Working => (0.20, "working"),
                EffectiveStatus::Waiting => (0.20, "blocked"),
                EffectiveStatus::Done => (0.10, "idle"),
            };
            node.rank = PriorityRank {
                urgency,
                reason: label.into(),
            };
            node.queue_pos = None;
            node.is_dismissed_side = false;
        }

        // Dynamic cylinder yield based on active Fovea panel width
        let w = f32::from(self.viewport.width).max(800.0);
        let h = f32::from(self.viewport.height).max(560.0);
        let width_ratio = (self.panel_w / w).clamp(0.28, 0.92);
        let front_gap = (0.34 + width_ratio * 0.22).min(0.62);
        let tau = self.tau();

        // The queue fans out to the left of the Fovea and the trail to the right, each with its
        // nearest seat first (#1 for Alt+N, the card left last for Alt+P).
        const UNIFORM_RING_RADIUS: f32 = 570.0;
        const MAX_SEAT_STEP: f32 = 0.36;
        let queue_len = self.arcs.queue_len;
        let trail_len = self.arcs.ring.len() - queue_len;
        let half = std::f32::consts::PI - front_gap;
        for (k, addr) in self.arcs.ring.iter().enumerate() {
            let Some(&idx) = addr_to_idx.get(addr) else {
                continue;
            };
            let node = &mut self.nodes[idx];
            let is_right = k >= queue_len;
            let (seat, n_side, side) = if is_right {
                (self.arcs.ring.len() - 1 - k, trail_len, 1.0_f32)
            } else {
                (k, queue_len, -1.0_f32)
            };
            let step = (half / n_side as f32).min(MAX_SEAT_STEP);
            let th = side * (front_gap + (seat as f32 + 0.5) * step);
            node.is_dismissed_side = is_right;
            if !is_right {
                node.queue_pos = Some(k + 1);
                if let Some(tier) = self.arcs.tiers[k] {
                    node.rank.urgency = tier.urgency();
                    node.rank.reason = tier.label().into();
                }
            }
            if !node.msg.is_empty() {
                node.rank.reason = format!("{} · {}", node.rank.reason, truncate_chars(&node.msg, 90)).into();
            }

            let frontness = 0.5 + 0.5 * th.cos();
            let backness = (1.0 - th.cos()) * 0.5;
            let base_elev = 115.0 + backness * 215.0;
            let base_r = UNIFORM_RING_RADIUS;
            let base_opacity = if !is_right {
                let clears_tau = node.rank.urgency >= tau;
                if clears_tau {
                    (0.55 + 0.34 * frontness).min(0.88)
                } else if node.is_chrome() {
                    0.15 + 0.18 * frontness
                } else {
                    match node.effective_status() {
                        EffectiveStatus::Waiting | EffectiveStatus::Working => {
                            0.22 + 0.24 * frontness
                        }
                        EffectiveStatus::Done => 0.12 + 0.14 * frontness,
                    }
                }
            } else {
                let is_working = node.effective_status() == EffectiveStatus::Working;
                if is_working {
                    0.18 + 0.16 * frontness
                } else {
                    0.11 + 0.14 * frontness
                }
            };

            node.target_theta = th;
            node.target_radius = base_r;
            node.target_elev_y = base_elev;
            node.rest_theta = th;
            node.rest_radius = base_r;
            node.rest_elev_y = base_elev;
            node.target_opacity = base_opacity;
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
        // Pinned cards have no seat (`None`), so they follow the focused card.
        let seat = |i: usize| self.arcs.ring.iter().position(|a| *a == self.nodes[i].address);
        let mut overview_order: Vec<usize> = (0..self.nodes.len()).collect();
        overview_order.sort_by(|&a, &b| {
            let a_focus = self.focused_addr.as_deref() == Some(self.nodes[a].address.as_str());
            let b_focus = self.focused_addr.as_deref() == Some(self.nodes[b].address.as_str());
            b_focus
                .cmp(&a_focus)
                .then_with(|| seat(a).cmp(&seat(b)))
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

    pub(crate) fn next_incoming_address(&self) -> Option<String> {
        self.arcs.ring.first().cloned()
    }

    /// Jumps to a card. A jump out of the center drops the Alt+N way back.
    pub(crate) fn focus_session(&mut self, addr: String, cx: &mut Context<Self>) {
        if !self.base_plane_addrs().contains(&addr) {
            self.forward.clear();
        }
        self.focus_card(addr, cx);
    }

    fn focus_card(&mut self, addr: String, cx: &mut Context<Self>) {
        let already_on_plane = self.base_plane_addrs().iter().any(|a| a == &addr);
        self.overview_mode = false;
        if let Some(node) = self.nodes.iter_mut().find(|n| n.address == addr) {
            node.simulated_waiting = false;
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
        if !same_addr {
            self.log_flow();
        }
        let outgoing = self.focused_addr.replace(addr.clone());
        if let Some(out) = outgoing
            && !self.base_plane_addrs().contains(&out)
            && let Some(node) = self.nodes.iter_mut().find(|n| n.address == out)
        {
            node.left_at = Some(Instant::now());
        }
        self.dock_hover_addr = None;
        self.dock_pointer_inside = false;
        self.last_peek_addr = None;
        self.peek_t = 0.0;
        self.peek_vel = 0.0;
        self.clear_selection();
        self.slash_selected = 0;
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

    pub(crate) fn dismiss_and_pull_next(&mut self, cx: &mut Context<Self>) {
        self.sync_arcs();
        if let Some(next) = self.next_incoming_address() {
            self.forward.retain(|a| *a != next);
            // The outgoing pane leaves toward the right arc.
            self.step_to(next, 1.15, cx);
        }
    }

    pub(crate) fn recall_dismissed(&mut self, cx: &mut Context<Self>) {
        self.sync_arcs();
        let visited = |a: &&String| {
            self.nodes.iter().any(|n| n.address == **a && n.left_at.is_some())
        };
        let Some(prev) = self.arcs.ring[self.arcs.queue_len..].last().filter(visited).cloned()
        else {
            return;
        };
        if let Some(cur) = self.focused_addr.clone() {
            self.back_at.get_or_insert_with(Instant::now);
            self.forward.retain(|a| *a != cur);
            self.forward.push(cur);
        }
        self.step_to(prev, -1.15, cx);
    }

    /// Replaces the focused card, in its pinned slot if it has one. `spin` is the launch speed
    /// of an unpinned outgoing card, positive toward the right arc.
    fn step_to(&mut self, addr: String, spin: f32, cx: &mut Context<Self>) {
        if let Some(cur) = self.focused_addr.clone() {
            if let Some(slot) = self.pinned_addrs.iter().position(|a| *a == cur) {
                self.pinned_addrs[slot] = addr.clone();
            } else if let Some(node) = self.nodes.iter_mut().find(|n| n.address == cur) {
                node.theta = 0.0;
                node.theta_vel = spin;
                node.radius = 520.0;
                node.opacity = 0.94;
            }
        }
        self.focus_card(addr, cx);
    }

    pub(crate) fn simulate_waiting(&mut self, cx: &mut Context<Self>) {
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
            let node = &mut self.nodes[idx];
            node.simulated_waiting = true;
            node.stopped_at = Some(now);
            self.recompute_carousel_targets();
            cx.notify();
        }
    }

    pub(crate) fn step_physics(&mut self, dt: f32) -> bool {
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
        let peek_target = if self.dock_pointer_inside && self.active_peek_addr().is_some() {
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

        // Wings beside the Fovea panel, where the hovered card may sit
        let dock_edge = if self.dock_open { 296.0 } else { 14.0 };
        let left_wing = (dock_edge, f_left - 12.0);
        let right_wing = (f_left + f_w + 12.0, vw - 14.0);
        let bezel_h = (self.ui_font_px + 20.0).max(34.0);
        let hover_y_range = (54.0, vh - bezel_h - 14.0);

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

            // Compute projected 3D trapezoid and resting slot quad (golden ratio 243:150 ≈ φ)
            let is_focused = self.focused_addr.as_deref() == Some(node.address.as_str());
            let corners_3d =
                cylinder_plane_corners(node.theta, node.radius, node.elev_y, 243.0, 150.0);
            let rest_corners_3d =
                cylinder_plane_corners(node.rest_theta, node.rest_radius, node.rest_elev_y, 243.0, 150.0);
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
            // The hovered plane flattens into the rect that its live preview fills
            let is_lifted = !is_focused
                && !self.overview_mode
                && self.hovered_addr.as_deref() == Some(node.address.as_str());
            let lift_target = if is_lifted { 1.0 } else { 0.0 };
            let d_lift = lift_target - node.lift_t;
            if d_lift.abs() <= 0.01 {
                node.lift_t = lift_target;
            } else {
                node.lift_t += d_lift * (dt * 14.0).min(1.0);
                moving = true;
            }
            if node.lift_t > 0.0 {
                let (x, y, cw, ch) =
                    hover_card_rect(&cyl_quad, left_wing, right_wing, hover_y_range);
                let flat = [
                    point(x, y),
                    point(x + cw, y),
                    point(x + cw, y + ch),
                    point(x, y + ch),
                ];
                for i in 0..4 {
                    cyl_quad[i] = lerp_pt(cyl_quad[i], flat[i], node.lift_t);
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

    pub(crate) fn hit_test(&self, cursor: Point<Pixels>) -> Option<String> {
        let p = point(f32::from(cursor.x), f32::from(cursor.y));
        let center = self.base_plane_addrs();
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
                && center.contains(&node.address)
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
    pub(crate) fn on_dismiss_next(
        &mut self,
        _: &DismissAndNext,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.dismiss_and_pull_next(cx);
    }

    pub(crate) fn on_recall(&mut self, _: &RecallDismissed, _window: &mut Window, cx: &mut Context<Self>) {
        self.recall_dismissed(cx);
    }

    pub(crate) fn on_toggle_overview(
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

    pub(crate) fn on_toggle_curtain(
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

    pub(crate) fn on_toggle_show_tabs(
        &mut self,
        _: &ToggleShowTabs,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.show_chrome_tabs = !self.show_chrome_tabs;
        self.sync_chrome_nodes();
        cx.notify();
    }

    pub(crate) fn on_close_focused_tab(
        &mut self,
        _: &CloseFocusedTab,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(addr) = self.focused_addr.clone() {
            self.close_session_by_addr(addr, cx);
        }
    }

    pub(crate) fn close_session_by_addr(&mut self, addr: String, cx: &mut Context<Self>) {
        let origin = self
            .nodes
            .iter()
            .find(|n| n.address == addr)
            .map(|n| n.origin.clone());
        let Some(origin) = origin else {
            return;
        };
        match origin {
            NodeOrigin::Chrome(tab) => {
                self.pinned_addrs.retain(|a| a != &addr);
                self.close_chrome_tab(&tab, cx);
            }
            NodeOrigin::Herdr => {
                self.nodes.retain(|n| n.address != addr);
                self.pinned_addrs.retain(|a| a != &addr);
                self.sync_arcs();
                self.vt_frames.remove(&addr);
                if self.dock_hover_addr.as_deref() == Some(addr.as_str()) {
                    self.dock_hover_addr = None;
                }
                if self.hovered_addr.as_deref() == Some(addr.as_str()) {
                    self.hovered_addr = None;
                }
                if self.last_peek_addr.as_deref() == Some(addr.as_str()) {
                    self.last_peek_addr = None;
                }
                if self.focused_addr.as_deref() == Some(addr.as_str()) {
                    self.focused_addr = None;
                    self.vt_frame = None;
                    if let Some(next_addr) = self
                        .pinned_addrs
                        .first()
                        .cloned()
                        .or_else(|| self.next_incoming_address())
                    {
                        self.focus_session(next_addr, cx);
                    } else {
                        self.sync_live_screen_target();
                    }
                }
                self.send_feedback = Some((format!("Closed {addr}").into(), Instant::now()));
                self.recompute_carousel_targets();
                cx.notify();

                let kill_addr = addr;
                cx.spawn(async move |this, cx| {
                    let status = cx
                        .background_executor()
                        .spawn(async move {
                            std::process::Command::new("hc")
                                .arg("kill")
                                .arg(&kill_addr)
                                .status()
                        })
                        .await;
                    let _ = this.update(cx, |app, cx| {
                        match status {
                            Ok(st) if st.success() => {}
                            Ok(st) => {
                                app.send_feedback = Some((
                                    format!("`hc kill` exited with {st}").into(),
                                    Instant::now(),
                                ));
                            }
                            Err(err) => {
                                app.send_feedback = Some((
                                    format!("`hc kill` failed: {err}").into(),
                                    Instant::now(),
                                ));
                            }
                        }
                        app.refresh_now(cx);
                        cx.notify();
                    });
                })
                .detach();
            }
        }
    }

    pub(crate) fn on_new_terminal(
        &mut self,
        _: &NewTerminal,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.spawn_new_terminal(cx);
    }

    pub(crate) fn spawn_new_terminal(&mut self, cx: &mut Context<Self>) {
        let home = std::env::var("HOME").unwrap_or_else(|_| ".".to_string());
        // Start beside the focused terminal: same machine, same folder. Without one, local ~.
        let (machine, cwd) = self
            .focused_addr
            .as_deref()
            .and_then(|a| self.nodes.iter().find(|n| n.address == a))
            .filter(|n| !n.is_chrome() && n.cwd.starts_with('/'))
            .map(|n| (n.machine.to_string(), n.cwd.to_string()))
            .unwrap_or_else(|| ("local".to_string(), home.clone()));
        let place = if machine == "local" { cwd.clone() } else { format!("{machine}:{cwd}") };
        self.send_feedback = Some((format!("Opening new terminal in {place}…").into(), Instant::now()));
        cx.notify();

        cx.spawn(async move |this, cx| {
            let outcome = cx
                .background_executor()
                .spawn(async move {
                    let mut args = vec!["run", "--bg", "--json", "--no-parent", "--cwd", cwd.as_str()];
                    if machine != "local" {
                        args.extend(["--on", machine.as_str()]);
                    }
                    let output = std::process::Command::new("hc")
                        .current_dir(&home)
                        .args(&args)
                        .output()
                        .map_err(|e| format!("failed to launch `hc`: {e}"))?;
                    if !output.status.success() {
                        let stderr = String::from_utf8_lossy(&output.stderr);
                        return Err(format!(
                            "`hc run` failed ({}): {}",
                            output.status,
                            stderr.trim()
                        ));
                    }
                    let stdout = String::from_utf8_lossy(&output.stdout);
                    let new_addr = parse_new_terminal_addr(&stdout);
                    let ls_result = fetch_hc_ls();
                    Ok((new_addr, ls_result))
                })
                .await;

            let _ = this.update(cx, |app, cx| {
                match outcome {
                    Ok((new_addr, Ok(data))) => {
                        app.poll_error = None;
                        app.merge_fleet(data, cx);
                        if let Some(addr) = new_addr
                            && app.nodes.iter().any(|n| n.address == addr)
                        {
                            app.focus_session(addr.clone(), cx);
                            app.send_feedback =
                                Some((format!("Opened {addr} in {place}").into(), Instant::now()));
                        } else {
                            app.send_feedback =
                                Some((format!("Opened terminal in {place}").into(), Instant::now()));
                        }
                    }
                    Ok((_, Err(err))) => {
                        app.send_feedback = Some((
                            format!("Opened, refresh err: {err}").into(),
                            Instant::now(),
                        ));
                    }
                    Err(err) => {
                        app.send_feedback = Some((err.into(), Instant::now()));
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub(crate) fn on_simulate_waiting(
        &mut self,
        _: &SimulateWaiting,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.simulate_waiting(cx);
    }

    pub(crate) fn on_refresh(&mut self, _: &RefreshFleet, _window: &mut Window, cx: &mut Context<Self>) {
        self.refresh_now(cx);
    }

    pub(crate) fn on_toggle_settings(
        &mut self,
        _: &ToggleSettings,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.settings_open = !self.settings_open;
        if self.settings_open {
            self.quick_find_open = false;
            self.trm_open = false;
        }
        cx.notify();
    }

    pub(crate) fn on_toggle_dock(
        &mut self,
        _: &ToggleDock,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.dock_open = !self.dock_open;
        if !self.dock_open {
            self.dock_pointer_inside = false;
            self.dock_hover_addr = None;
        }
        self.sync_live_screen_target();
        self.recompute_carousel_targets();
        cx.notify();
    }

    pub(crate) fn on_unpin_all(
        &mut self,
        _: &UnpinAll,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.unpin_all(cx);
    }

    pub(crate) fn clamp_panel_size(&mut self) {
        let w = f32::from(self.viewport.width).max(800.0);
        let h = f32::from(self.viewport.height).max(560.0);
        let max_w = (w - 80.0).max(420.0);
        let max_h = (h - 130.0).max(300.0);
        let (gw, gh) = golden_rect_fit(
            self.panel_w.clamp(420.0, max_w),
            self.panel_h.clamp(260.0, max_h),
        );
        self.panel_w = gw;
        self.panel_h = gh;
    }

    pub(crate) fn set_focus_mode(&mut self, mode: FocusMode, cx: &mut Context<Self>) {
        self.focus_mode = mode;
        self.recompute_carousel_targets();
        cx.notify();
    }

    pub(crate) fn adjust_fovea_size(&mut self, dw: f32, _dh: f32, cx: &mut Context<Self>) {
        self.panel_w = (self.panel_w + dw).max(420.0);
        self.panel_h = self.panel_w / PHI;
        self.clamp_panel_size();
        self.persist_state();
        self.recompute_carousel_targets();
        cx.notify();
    }

    pub(crate) fn cycle_fovea_preset(&mut self, cx: &mut Context<Self>) {
        let w = f32::from(self.viewport.width).max(800.0);
        let h = f32::from(self.viewport.height).max(560.0);
        let (std_w, std_h) = golden_fovea_size(w, h);
        let (wide_w, wide_h) = golden_rect_fit((w * 0.80).max(520.0), (h - 140.0).max(340.0));
        let (compact_w, compact_h) = golden_rect_fit((w * 0.44).max(460.0), (h * 0.52).max(290.0));
        if self.panel_w < std_w - 40.0 {
            self.panel_w = std_w;
            self.panel_h = std_h;
        } else if self.panel_w < wide_w - 40.0 {
            self.panel_w = wide_w;
            self.panel_h = wide_h;
        } else {
            self.panel_w = compact_w;
            self.panel_h = compact_h;
        }
        self.clamp_panel_size();
        self.persist_state();
        self.recompute_carousel_targets();
        cx.notify();
    }

    pub(crate) fn cycle_mono_font(&mut self, cx: &mut Context<Self>) {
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
        self.persist_state();
        self.send_feedback = Some((format!("Font: {next}").into(), Instant::now()));
        cx.notify();
    }

    pub(crate) fn on_set_deep_focus(&mut self, _: &SetDeepFocus, _window: &mut Window, cx: &mut Context<Self>) {
        self.set_focus_mode(FocusMode::DeepFocus, cx);
    }

    pub(crate) fn on_set_flow(&mut self, _: &SetFlow, _window: &mut Window, cx: &mut Context<Self>) {
        self.set_focus_mode(FocusMode::Flow, cx);
    }

    pub(crate) fn on_set_poll_stack(&mut self, _: &SetPollStack, _window: &mut Window, cx: &mut Context<Self>) {
        self.set_focus_mode(FocusMode::PollStack, cx);
    }

    pub(crate) fn on_shrink_fovea(&mut self, _: &ShrinkFovea, _window: &mut Window, cx: &mut Context<Self>) {
        self.adjust_fovea_size(-80.0, -50.0, cx);
    }

    pub(crate) fn on_expand_fovea(&mut self, _: &ExpandFovea, _window: &mut Window, cx: &mut Context<Self>) {
        self.adjust_fovea_size(80.0, 50.0, cx);
    }

    pub(crate) fn send_chrome_cmd(&self, action: &'static str, tab: &ChromeTab) {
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

    pub(crate) fn close_chrome_tab(&mut self, tab: &ChromeTab, cx: &mut Context<Self>) {
        self.send_chrome_cmd("close", tab);
        let addr = format!("tab:{}", tab.id);
        self.nodes.retain(|n| n.address != addr);
        self.pinned_addrs.retain(|a| a != &addr);
        self.sync_arcs();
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

    pub(crate) fn chrome_snapshot(&self) -> (Vec<ChromeTab>, bool, u64) {
        let Ok(guard) = self.chrome_shared.lock() else {
            return (Vec::new(), false, 0);
        };
        let connected = guard
            .last_seen
            .is_some_and(|t| t.elapsed() < Duration::from_secs(45));
        // Tab titles and URLs are private, so a redacted recording shows no tabs.
        let tabs = if crate::demo::redacting() { Vec::new() } else { guard.tabs.clone() };
        (tabs, connected, guard.revision)
    }

    pub(crate) fn chrome_tab_url(&self, addr: &str) -> Option<String> {
        self.nodes.iter().find(|n| n.address == addr).and_then(|n| match &n.origin {
            NodeOrigin::Chrome(tab) => Some(tab.url.clone()),
            _ => None,
        })
    }

    /// Links a Chrome tab to the focused terminal through its `ref_url` label, or unlinks it
    /// when it is already the linked tab. Only tabs link: terminals have their own hierarchy.
    pub(crate) fn toggle_tab_link(&mut self, url: String, cx: &mut Context<Self>) {
        let Some(node) = self
            .focused_addr
            .as_deref()
            .and_then(|a| self.nodes.iter_mut().find(|n| n.address == a))
            .filter(|n| !n.is_chrome())
        else {
            self.send_feedback = Some(("Focus a terminal to link this tab".into(), Instant::now()));
            cx.notify();
            return;
        };
        let addr = node.address.clone();
        let unlink = node.labels.get("ref_url") == Some(&url);
        if unlink {
            node.labels.remove("ref_url");
        } else {
            node.labels.insert("ref_url".to_string(), url.clone());
        }
        let label = if unlink { "ref_url=".to_string() } else { format!("ref_url={url}") };
        let verb = if unlink { "Unlinked tab from" } else { "Linked tab to" };
        self.send_feedback = Some((format!("{verb} {}", node.label).into(), Instant::now()));
        cx.notify();
        cx.background_executor()
            .spawn(async move {
                let _ = run_hc(&["label", &addr, &label]);
            })
            .detach();
    }

    pub(crate) fn related_tabs_for(&self, node: &CarouselNode) -> Vec<(ChromeTab, SharedString)> {
        let (tabs, _, _) = self.chrome_snapshot();
        match_related_tabs(node, self.focused_screen.as_ref(), &tabs)
    }

    pub(crate) fn maybe_auto_bring_tab(&mut self, addr: &str) {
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

    pub(crate) fn on_bring_related_tab(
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

    pub(crate) fn on_toggle_auto_bring(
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

    pub(crate) fn related_cluster_nodes(&self, focused: &CarouselNode) -> Vec<(&'static str, CarouselNode)> {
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
}

pub(crate) fn parse_new_terminal_addr(stdout: &str) -> Option<String> {
    let trimmed = stdout.trim();
    if trimmed.is_empty() {
        return None;
    }
    if let Ok(val) = serde_json::from_str::<serde_json::Value>(trimmed) {
        for candidate in [
            val.get("address").and_then(|v| v.as_str()),
            val.get("terminal").and_then(|v| v.as_str()),
            val.get("terminal")
                .and_then(|v| v.get("address"))
                .and_then(|v| v.as_str()),
            val.get("id").and_then(|v| v.as_str()),
        ] {
            if let Some(s) = candidate.map(str::trim).filter(|s| !s.is_empty()) {
                return Some(s.to_string());
            }
        }
    }
    trimmed
        .split_whitespace()
        .next()
        .map(|s| {
            s.trim_matches(|c| c == ',' || c == ':' || c == '"')
                .to_string()
        })
        .filter(|s| !s.is_empty())
}

#[cfg(test)]
mod tests {
    use super::parse_new_terminal_addr;

    #[test]
    fn parse_new_terminal_addr_handles_json_and_plain_text() {
        assert_eq!(parse_new_terminal_addr(""), None);
        assert_eq!(
            parse_new_terminal_addr(r#"{"address":"t9z","state":"live"}"#).as_deref(),
            Some("t9z")
        );
        assert_eq!(
            parse_new_terminal_addr(r#"{"terminal":{"address":"t42"}}"#).as_deref(),
            Some("t42")
        );
        assert_eq!(parse_new_terminal_addr("t17\n").as_deref(), Some("t17"));
    }
}

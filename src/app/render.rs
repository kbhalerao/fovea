use std::time::Instant;

use gpui::{
    Bounds, Context, CursorStyle, FontWeight, Hsla, MouseButton, MouseDownEvent, MouseMoveEvent,
    MouseUpEvent, PathBuilder, Pixels, Point, Render, SharedString, Window, canvas, div,
    linear_color_stop, linear_gradient, point, prelude::*, quad, px, rgb, size,
};

use crate::{
    carousel::{
        Camera, CarouselNode, EffectiveStatus, FocusMode, ResizeEdge, Vec3, bilerp_quad,
        compute_equal_plane_rects, lerp_f32, lerp_pt, lerp_rect,
    },
    chrome_bridge::{ChromeTab, match_related_tabs},
    state::save_persisted_state,
    widgets::{cockpit_btn, corner_grip, resize_strip},
};

use super::FoveaApp;

impl Render for FoveaApp {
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
            && self.peek_t <= 0.01
            && !self.trm_open
            && !self.quick_find_open;

        let mut root = div()
            .id("fovea-root")
            .key_context("Fovea")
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
                            .child("FOVEA"),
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
                    .child(cockpit_btn(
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
                    .child(cockpit_btn(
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

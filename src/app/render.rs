use std::{rc::Rc, time::Instant};

use gpui::{
    Bounds, Context, CursorStyle, FontWeight, Hsla, MouseButton, MouseDownEvent, MouseMoveEvent,
    MouseUpEvent, ObjectFit, PathBuilder, Pixels, Point, Render, SharedString, Window,
    WindowBackgroundAppearance, canvas, div, img, linear_color_stop, linear_gradient, point,
    prelude::*, quad, px, rgb, size,
};

use crate::{
    carousel::{
        Camera, CarouselNode, EffectiveStatus, FocusMode, NodeOrigin, ResizeEdge, bilerp_quad,
        compute_equal_plane_rects, golden_rect_fit, lerp_f32, lerp_pt, lerp_rect,
    },
    chrome_bridge::{ChromeTab, match_related_tabs, truncate_chars},
    icons::{AgentIcon, backdrop_image, render_node_badge},
    state::BackgroundMode,
    vt::{fit_vt_cell_layout, paint_vt_frame},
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
        self.window_active = window.is_window_active();
        if self.window_active && !self.focus_handle.is_focused(window) {
            window.focus(&self.focus_handle, cx);
        }

        let vp = window.viewport_size();
        if (f32::from(vp.width) - f32::from(self.viewport.width)).abs() > 1.0
            || (f32::from(vp.height) - f32::from(self.viewport.height)).abs() > 1.0
        {
            self.viewport = vp;
            self.clamp_panel_size();
            self.recompute_carousel_targets();
        }

        let (chrome_tabs, chrome_connected, chrome_rev) = self.chrome_snapshot();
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
        let tau = self.tau();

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
        let draw_nodes = Rc::new(draw_nodes);

        let hovered_addr_copy = self.hovered_addr.clone();
        let skip_3d_copy = skip_3d_addrs.clone();
        let canvas_nodes = Rc::clone(&draw_nodes);

        let background_mode = self.background_mode;
        let backdrop_opacity = self.backdrop_opacity;
        let ui_px = self.ui_font_px;
        let sm_px = (ui_px - 1.5).max(11.0);
        let bezel_h = (ui_px + 20.0).max(34.0);

        // Coplanar Fovea size & position: smoothly expands to Full-Screen Tiled when curtain drops
        let base_w = self.panel_w.clamp(420.0, (w - 80.0).max(420.0));
        let base_h = self.panel_h.clamp(260.0, (h - 130.0).max(300.0));
        let curtain_w = (w - 36.0).max(520.0);
        let curtain_h = (h - 60.0 - bezel_h).max(380.0);

        let panel_w = lerp_f32(base_w, curtain_w, curtain_t);
        let panel_h = lerp_f32(base_h, curtain_h, curtain_t);
        let panel_left = w * 0.5 - panel_w * 0.5;
        let panel_top = lerp_f32((h - bezel_h) * 0.50 - panel_h * 0.5, 52.0, curtain_t);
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
            && !self.dock_pointer_inside
            && self.dock_hover_addr.is_none()
            && self.peek_t <= 0.01
            && !self.trm_open
            && !self.quick_find_open
            && !self.settings_open;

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
            .on_action(cx.listener(Self::on_new_terminal))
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
            .on_action(cx.listener(Self::on_toggle_settings))
            .on_action(cx.listener(Self::on_toggle_dock))
            .on_action(cx.listener(Self::on_unpin_all))
            .on_action(cx.listener(Self::on_next_pinned))
            .on_action(cx.listener(Self::on_prev_pinned))
            .on_action(cx.listener(Self::on_select_related_1))
            .on_action(cx.listener(Self::on_select_related_2))
            .on_action(cx.listener(Self::on_select_related_3))
            .on_action(cx.listener(Self::on_select_related_4))
            .on_action(cx.listener(Self::on_select_related_5))
            .on_action(cx.listener(Self::on_select_related_6))
            .relative()
            .size_full()
            .bg(if background_mode == BackgroundMode::Transparent {
                Hsla::from(rgb(0x070a10)).alpha(backdrop_opacity)
            } else {
                rgb(0x070a10).into()
            })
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
                if !this.dock_pointer_inside && this.dock_hover_addr.is_none() {
                    let hit = this.hit_test(ev.position);
                    if hit != this.hovered_addr {
                        this.hovered_addr = hit;
                        this.recompute_carousel_targets();
                        this.sync_live_screen_target();
                        cx.notify();
                    }
                }
            }))
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(|this, _: &MouseUpEvent, _, cx| {
                    if this.resize_drag.take().is_some() {
                        this.persist_state();
                    }
                    if this.selecting_mouse {
                        this.selecting_mouse = false;
                        if this.selection_anchor == this.selection_head {
                            this.clear_selection();
                        }
                        cx.notify();
                    }
                }),
            )
            .on_mouse_up_out(
                MouseButton::Left,
                cx.listener(|this, _: &MouseUpEvent, _, cx| {
                    if this.resize_drag.take().is_some() {
                        this.persist_state();
                    }
                    if this.selecting_mouse {
                        this.selecting_mouse = false;
                        if this.selection_anchor == this.selection_head {
                            this.clear_selection();
                        }
                        cx.notify();
                    }
                }),
            )
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, ev: &MouseDownEvent, window, cx| {
                    this.claim_terminal_focus(window, cx);
                    if let Some(addr) = this.hit_test(ev.position) {
                        this.focus_session(addr, cx);
                    }
                }),
            )
            // Layer 0: High-resolution studio backdrop (or custom ~/.config/fovea/backdrop.{png,jpg,webp})
            .when(background_mode == BackgroundMode::Image && curtain_t < 0.98, |el| {
                el.child(
                    div()
                        .absolute()
                        .inset_0()
                        .overflow_hidden()
                        .child(
                            img(backdrop_image())
                                .size_full()
                                .object_fit(ObjectFit::Cover),
                        )
                        .child(
                            div()
                                .absolute()
                                .inset_0()
                                .bg(Hsla::from(rgb(0x070a10)).alpha(backdrop_opacity)),
                        ),
                )
            })
            // Layer 1: Minimal gradient (when Minimal) and angled cylinder planes
            .child(
                canvas(
                    move |_, _, _| {},
                    move |_, _, window, _| {
                        if curtain_t >= 0.98 {
                            return;
                        }
                        if background_mode == BackgroundMode::Minimal {
                            // Clean gradient backdrop (skipped for Transparent and Image modes)
                            window.paint_quad(quad(
                                Bounds::new(
                                    point(px(0.0), px(0.0)),
                                    size(px(w), px(cam.horizon_y + 40.0)),
                                ),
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
                        }

                        // Depth-sorted angled window planes
                        for node in canvas_nodes.iter() {
                            if overview_t < 0.05
                                && card_alpha > 0.96
                                && skip_3d_copy.iter().any(|a| a == &node.address)
                            {
                                continue;
                            }

                            let is_hovered =
                                hovered_addr_copy.as_deref() == Some(node.address.as_str());
                            // The opaque preview card covers a fully lifted plane
                            if is_hovered && node.lift_t >= 1.0 && overview_t < 0.05 {
                                continue;
                            }

                            let q = node.rendered_quad;
                            let px_quad: [Point<Pixels>; 4] = [
                                point(px(q[0].x), px(q[0].y)),
                                point(px(q[1].x), px(q[1].y)),
                                point(px(q[2].x), px(q[2].y)),
                                point(px(q[3].x), px(q[3].y)),
                            ];

                            let accent = node.accent_color();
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

                            // 4. Crisp minimal border stroke
                            let mut border = PathBuilder::stroke(px(if is_hovered {
                                2.4
                            } else if is_next {
                                1.6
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
            for node in draw_nodes.iter() {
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
                                    .flex()
                                    .items_center()
                                    .gap_1p5()
                                    .child(render_node_badge(node, 13.0))
                                    .child(
                                        div()
                                            .text_xs()
                                            .text_color(rgb(0xa6adc8))
                                            .child(node.workspace.clone()),
                                    ),
                            )
                            .child(
                                div()
                                    .text_xs()
                                    .text_color(rgb(0x7f849c))
                                    .child(node.rank.reason.clone()),
                            ),
                    );
                } else if is_hovered {
                    // Live VT100 preview drawn on the lifted plane itself
                    let st = node.effective_status();
                    let card_x = (q[0].x + q[3].x) * 0.5;
                    let card_y = (q[0].y + q[1].y) * 0.5;
                    let card_w = (q[1].x + q[2].x) * 0.5 - card_x;
                    let card_h = (q[2].y + q[3].y) * 0.5 - card_y;
                    let preview_body: gpui::AnyElement = match &node.origin {
                        NodeOrigin::Chrome(tab) => div()
                            .flex_1()
                            .p_3()
                            .bg(rgb(0x0b0e16))
                            .flex()
                            .flex_col()
                            .justify_center()
                            .gap_1p5()
                            .child(
                                div()
                                    .text_size(px(sm_px))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(rgb(0xcdd6f4))
                                    .overflow_hidden()
                                    .child(if tab.title.is_empty() {
                                        tab.url.clone()
                                    } else {
                                        tab.title.clone()
                                    }),
                            )
                            .child(
                                div()
                                    .font_family(self.mono_font_family.clone())
                                    .text_size(px((sm_px - 1.0).max(11.0)))
                                    .text_color(rgb(0x94e2d5))
                                    .overflow_hidden()
                                    .child(truncate_chars(&tab.url, 64)),
                            )
                            .into_any_element(),
                        NodeOrigin::Herdr => {
                            let frame_opt = self.vt_frames.get(&node.address).cloned();
                            let frame_cols = frame_opt
                                .as_ref()
                                .and_then(|f| f.lines.first())
                                .map(|r| r.plain_cells.len())
                                .unwrap_or(120);
                            let fallback_msg: SharedString =
                                format!("Attaching live stream {}…", node.address).into();
                            let mono_family = self.mono_font_family.clone();
                            let preview_font_px = 11.5_f32;
                            div()
                                .flex_1()
                                .bg(rgb(0x13161b))
                                .overflow_hidden()
                                .child(
                                    canvas(
                                        move |bounds, window, _cx| {
                                            fit_vt_cell_layout(
                                                f32::from(bounds.size.width),
                                                frame_cols,
                                                preview_font_px,
                                                8.0,
                                                mono_family.clone(),
                                                window,
                                            )
                                        },
                                        move |bounds, (font_size, cell_w, cell_h, base_font), window, cx| {
                                            paint_vt_frame(
                                                bounds,
                                                frame_opt.as_deref(),
                                                &fallback_msg,
                                                font_size,
                                                cell_w,
                                                cell_h,
                                                &base_font,
                                                None,
                                                true,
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

                    root = root.child(
                        div()
                            .absolute()
                            .left(px(card_x))
                            .top(px(card_y))
                            .w(px(card_w))
                            .h(px(card_h))
                            .rounded_xl()
                            .bg(rgb(0x111726))
                            .border_1()
                            .border_color(rgb(0x61afef))
                            .shadow_lg()
                            .opacity(node.lift_t)
                            .overflow_hidden()
                            .flex()
                            .flex_col()
                            .child(
                                div()
                                    .px_3()
                                    .py_2()
                                    .bg(rgb(0x161d2e))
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
                                            .child(div().size_2().rounded_full().bg(st.color()))
                                            .child(render_node_badge(node, 15.0))
                                            .child(
                                                div()
                                                    .text_size(px(sm_px))
                                                    .font_weight(FontWeight::BOLD)
                                                    .text_color(rgb(0xffffff))
                                                    .overflow_hidden()
                                                    .child(node.label.clone()),
                                            ),
                                    )
                                    .child(
                                        div()
                                            .text_size(px((sm_px - 1.0).max(11.0)))
                                            .text_color(rgb(0x89b4fa))
                                            .child(format!("{} · {}", node.address, st.label())),
                                    ),
                            )
                            .child(preview_body),
                    );
                } else if op > 0.36 || node.queue_pos == Some(1) {
                    // Corner-fanned card badge positioned at the outer top corner of prominent ring planes
                    let tag_w = width_px.clamp(124.0, 210.0);
                    let is_left_wing = top_mid.x < w * 0.5;
                    let corner_x = if is_left_wing {
                        q[0].x
                    } else {
                        q[1].x - tag_w
                    }
                    .clamp(8.0, (w - tag_w - 8.0).max(8.0));
                    let corner_y = (if is_left_wing { q[0].y } else { q[1].y } - 10.0)
                        .clamp(48.0, (h - bezel_h - 32.0).max(48.0));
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
                            .left(px(corner_x))
                            .top(px(corner_y))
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
                            .child(render_node_badge(node, 13.0))
                            .child(
                                div()
                                    .flex_1()
                                    .text_size(px((ui_px - 2.5).max(11.0)))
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
                    .id(("focus-mode", mode as usize))
                    .px_2()
                    .py_0p5()
                    .rounded_sm()
                    .cursor_pointer()
                    .text_size(px(sm_px))
                    .bg(if active { accent.alpha(0.22) } else { Hsla::transparent_black() })
                    .text_color(if active { accent } else { rgb(0x7f849c).into() })
                    .hover(|s| s.text_color(rgb(0xcdd6f4)))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.set_focus_mode(mode, cx);
                    }))
                    .child(self.focus_mode_label(mode)),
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
                            .text_size(px(ui_px))
                            .font_weight(gpui::FontWeight::BOLD)
                            .text_color(rgb(0x89b4fa))
                            .child("FOVEA"),
                    )
                    .child(focus_pill)
                    .child(div().text_size(px(sm_px)).text_color(rgb(0xa6adc8)).child(format!(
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
                            .text_size(px(sm_px))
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
                            .flex()
                            .items_center()
                            .gap_1()
                            .child(gpui::img(AgentIcon::Chrome.image()).size(px(sm_px + 2.0)))
                            .child(if chrome_connected {
                                chrome_tabs.len().to_string()
                            } else {
                                "load chrome-bridge/".to_string()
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
                                        .text_size(px(sm_px))
                                        .text_color(rgb(0x9399b2))
                                        .child("Next:"),
                                )
                                .child(
                                    div()
                                        .text_size(px(sm_px))
                                        .font_weight(gpui::FontWeight::SEMIBOLD)
                                        .text_color(rgb(0xcdd6f4))
                                        .child(format!("{} ({})", next.label, next.address)),
                                ),
                        )
                    })
                    .child(cockpit_btn(
                        "hud-new-term",
                        "+ New (Alt+Shift+N)",
                        true,
                        sm_px,
                        cx.listener(|this, _, _, cx| this.spawn_new_terminal(cx)),
                    ))
                    .child(cockpit_btn(
                        "hud-curtain",
                        if self.curtain_down {
                            "Exit Fullscreen (Alt+F)"
                        } else {
                            "Fullscreen (Alt+F)"
                        },
                        self.curtain_down,
                        sm_px,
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
                            "Overview (Alt+O)"
                        },
                        self.overview_mode,
                        sm_px,
                        cx.listener(|this, _, _, cx| {
                            this.overview_mode = !this.overview_mode;
                            if this.overview_mode {
                                this.curtain_down = false;
                            }
                            this.recompute_carousel_targets();
                            cx.notify();
                        }),
                    ))
                    .child(cockpit_btn(
                        "hud-settings",
                        "⚙ Settings (Alt+,)",
                        self.settings_open,
                        sm_px,
                        cx.listener(|this, _, _, cx| {
                            this.settings_open = !this.settings_open;
                            if this.settings_open {
                                this.quick_find_open = false;
                                this.trm_open = false;
                            }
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

        // Layer 2C: Resizable Coplanar Fovea Plane (1 card centered, or up to 4 pinned cards sharing space equally + right-sliding Fovea on left-dock hover)
        if card_alpha > 0.04 {
            let dock_clear_x = lerp_f32(if self.dock_open { 296.0 } else { 18.0 }, 18.0, curtain_t);
            let stage_x = dock_clear_x;
            let stage_w = (w - dock_clear_x - 20.0).max(520.0);
            let multi_y = 56.0_f32;
            let multi_h = (h - 68.0 - bezel_h).max(320.0);

            let multi_or_pinned = base_plane_addrs.len() > 1
                || (!self.pinned_addrs.is_empty() && !base_plane_addrs.is_empty());

            // Build (node_opt, (x, y, w, h), alpha, is_focused, is_peek, is_pinned) slots
            enum PlaneSlotKind {
                Focused(Option<CarouselNode>, Option<usize>),
                Secondary {
                    node: CarouselNode,
                    is_peek: bool,
                    is_pinned: bool,
                    slot_num: Option<usize>,
                },
            }
            let mut plane_slots: Vec<(PlaneSlotKind, (f32, f32, f32, f32), f32)> = Vec::new();
            let mut primary_rect = (card_left.max(dock_clear_x), panel_top, panel_w.min(stage_w), panel_h);

            if base_plane_addrs.is_empty() {
                plane_slots.push((PlaneSlotKind::Focused(None, None), primary_rect, card_alpha));
            } else if base_plane_addrs.len() == 1 {
                let addr0 = &base_plane_addrs[0];
                let n0 = self.nodes.iter().find(|n| &n.address == addr0).cloned();
                let rect0 = if let Some(ref pa) = peek_addr_active
                    && self.peek_t > 0.005
                {
                    let pair = compute_equal_plane_rects(2, stage_x, multi_y, stage_w, multi_h);
                    let left_slot = pair[0];
                    let right_slot = pair[1];
                    let slid_right = lerp_rect(primary_rect, right_slot, self.peek_t);
                    primary_rect = slid_right;
                    if let Some(p_node) = self.nodes.iter().find(|n| &n.address == pa).cloned() {
                        let start_peek = (
                            (left_slot.0 - 36.0).max(16.0),
                            left_slot.1 + 20.0,
                            left_slot.2 * 0.94,
                            left_slot.3 * 0.94,
                        );
                        let peek_rect = lerp_rect(start_peek, left_slot, self.peek_t);
                        plane_slots.push((
                            PlaneSlotKind::Secondary {
                                node: p_node,
                                is_peek: true,
                                is_pinned: false,
                                slot_num: None,
                            },
                            peek_rect,
                            card_alpha * self.peek_t,
                        ));
                    }
                    slid_right
                } else {
                    primary_rect
                };
                let is_f = self.focused_addr.as_deref() == Some(addr0.as_str());
                let kind0 = if is_f || n0.is_none() {
                    PlaneSlotKind::Focused(n0, None)
                } else if let Some(node) = n0 {
                    PlaneSlotKind::Secondary {
                        node,
                        is_peek: false,
                        is_pinned: self.is_pinned(addr0),
                        slot_num: None,
                    }
                } else {
                    PlaneSlotKind::Focused(None, None)
                };
                plane_slots.push((kind0, rect0, card_alpha));
            } else {
                let n_base = base_plane_addrs.len();
                let has_peek = peek_addr_active.is_some() && self.peek_t > 0.005 && n_base < 4;
                let base_rects =
                    compute_equal_plane_rects(n_base, stage_x, multi_y, stage_w, multi_h);
                let target_rects = if has_peek {
                    compute_equal_plane_rects(n_base + 1, stage_x, multi_y, stage_w, multi_h)
                } else {
                    base_rects.clone()
                };
                if has_peek
                    && let Some(pa) = peek_addr_active.as_ref()
                    && let Some(p_node) = self.nodes.iter().find(|n| &n.address == pa).cloned()
                {
                    let dst = target_rects[0];
                    let start_peek = ((dst.0 - 36.0).max(16.0), dst.1 + 20.0, dst.2 * 0.94, dst.3 * 0.94);
                    plane_slots.push((
                        PlaneSlotKind::Secondary {
                            node: p_node,
                            is_peek: true,
                            is_pinned: false,
                            slot_num: None,
                        },
                        lerp_rect(start_peek, dst, self.peek_t),
                        card_alpha * self.peek_t,
                    ));
                }
                for (idx, addr) in base_plane_addrs.iter().enumerate() {
                    let r = if has_peek {
                        lerp_rect(base_rects[idx], target_rects[idx + 1], self.peek_t)
                    } else {
                        base_rects[idx]
                    };
                    let is_f = self.focused_addr.as_deref() == Some(addr.as_str());
                    if is_f {
                        primary_rect = r;
                    }
                    if let Some(node) = self.nodes.iter().find(|n| &n.address == addr).cloned() {
                        let kind = if is_f {
                            PlaneSlotKind::Focused(Some(node), Some(idx + 1))
                        } else {
                            PlaneSlotKind::Secondary {
                                node,
                                is_peek: false,
                                is_pinned: self.is_pinned(addr),
                                slot_num: Some(idx + 1),
                            }
                        };
                        plane_slots.push((kind, r, card_alpha));
                    }
                }
            }

            let compact_font = plane_slots.len() >= 3;
            let show_single_resize =
                curtain_t < 0.25 && !multi_or_pinned && self.peek_t < 0.05 && plane_slots.len() == 1;
            let zen_fullscreen =
                curtain_t > 0.5 && self.fullscreen_max_cols > 0 && base_plane_addrs.len() <= 1;

            for (kind, (sx, sy, sw, sh), slot_alpha) in plane_slots {
                if slot_alpha <= 0.02 {
                    continue;
                }
                match kind {
                    PlaneSlotKind::Focused(f_opt, slot_num) => {
                        let is_multi_pane = base_plane_addrs.len() > 1;
                        let mut card = div()
                            .absolute()
                            .left(px(sx))
                            .top(px(sy))
                            .w(px(sw))
                            .h(px(sh))
                            .rounded_xl()
                            .bg(rgb(0x13161b))
                            .when(is_multi_pane, |el| el.border_2().border_color(rgb(0x61afef)))
                            .when(!is_multi_pane, |el| {
                                el.border_1().border_color(match f_opt.as_ref() {
                                    Some(n) => n.accent_color().alpha(0.65),
                                    None => rgb(0x323844).into(),
                                })
                            })
                            .shadow_lg()
                            .when(slot_alpha < 0.995, |el| el.opacity(slot_alpha))
                            .overflow_hidden()
                            .flex()
                            .flex_col()
                            .on_mouse_down(
                                MouseButton::Left,
                                cx.listener(|this, _, window, cx| {
                                    cx.stop_propagation();
                                    this.claim_terminal_focus(window, cx);
                                }),
                            )
                            .on_mouse_move(cx.listener(|this, _, _, cx| {
                                cx.stop_propagation();
                                if !this.dock_pointer_inside
                                    && this.dock_hover_addr.is_none()
                                    && this.hovered_addr.is_some()
                                {
                                    this.hovered_addr = None;
                                    this.recompute_carousel_targets();
                                    this.sync_live_screen_target();
                                    cx.notify();
                                }
                            }))
                            .child(match f_opt {
                                Some(node) => self.render_focused_card(
                                    node,
                                    children_of_focused.clone(),
                                    focused_tabs.clone(),
                                    curtain_t,
                                    allow_vt_resize,
                                    zen_fullscreen,
                                    is_multi_pane,
                                    slot_num,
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
                        slot_num,
                    } => {
                        let pane_tabs = if is_peek || node.is_chrome() {
                            Vec::new()
                        } else {
                            let screen = self
                                .vt_frames
                                .get(&node.address)
                                .map(|f| f.prompt_tail_text.clone())
                                .unwrap_or_default();
                            match_related_tabs(&node, screen.as_ref(), &chrome_tabs)
                        };
                        let border_col: Hsla = if is_peek {
                            rgb(0x61afef).into()
                        } else if is_pinned {
                            rgb(0x2d3548).into()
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
                                .on_mouse_down(
                                    MouseButton::Left,
                                    cx.listener(|this, _, window, cx| {
                                        cx.stop_propagation();
                                        this.claim_terminal_focus(window, cx);
                                    }),
                                )
                                .on_mouse_move(cx.listener(|this, _, _, cx| {
                                    cx.stop_propagation();
                                    if !this.dock_pointer_inside
                                        && this.dock_hover_addr.is_none()
                                        && this.hovered_addr.is_some()
                                    {
                                        this.hovered_addr = None;
                                        this.recompute_carousel_targets();
                                        this.sync_live_screen_target();
                                        cx.notify();
                                    }
                                }))
                                .child(self.render_plane_secondary_card(
                                    node,
                                    is_peek,
                                    is_pinned,
                                    compact_font,
                                    slot_num,
                                    pane_tabs,
                                    cx,
                                )),
                        );
                    }
                }
            }

            // Orbiting Satellite Cluster: golden-ratio live-preview cards filling open wing space without moving Fovea
            if !cluster_satellites.is_empty()
                && curtain_t < 0.35
                && overview_t < 0.15
                && base_plane_addrs.len() <= 1
                && self.peek_t < 0.08
                && !self.dock_pointer_inside
            {
                let sat_gap = 12.0_f32;
                let dock_clear = if self.dock_open { 296.0 } else { 16.0 };
                let left_wing_w = (primary_rect.0 - dock_clear - 28.0).max(0.0);
                let right_wing_w = ((w - 16.0) - (primary_rect.0 + primary_rect.2 + 20.0)).max(0.0);
                let left_fits = left_wing_w >= 240.0;
                let right_fits = right_wing_w >= 240.0;
                let sat_alpha = card_alpha * (1.0 - curtain_t * 2.5).clamp(0.0, 1.0);

                if left_fits || right_fits {
                    let mut left_sats = Vec::new();
                    let mut right_sats = Vec::new();
                    for (idx, (rel, sat)) in cluster_satellites.into_iter().enumerate() {
                        let num = idx + 1;
                        if right_fits && (!left_fits || right_wing_w >= left_wing_w || idx % 2 == 0)
                        {
                            if right_sats.len() < 3 {
                                right_sats.push((num, rel, sat));
                            } else if left_fits && left_sats.len() < 3 {
                                left_sats.push((num, rel, sat));
                            }
                        } else if left_fits && left_sats.len() < 3 {
                            left_sats.push((num, rel, sat));
                        }
                    }

                    let avail_h = (h - 64.0 - bezel_h - 16.0).max(220.0);
                    for (is_left, wing_w, list) in [
                        (true, left_wing_w, left_sats),
                        (false, right_wing_w, right_sats),
                    ] {
                        if list.is_empty() {
                            continue;
                        }
                        let k = list.len();
                        let max_h_each = (avail_h - (k.saturating_sub(1) as f32) * sat_gap) / k as f32;
                        let (sat_w, sat_h) = golden_rect_fit(wing_w.min(720.0), max_h_each);
                        let side_x = if is_left {
                            primary_rect.0 - sat_w - 18.0
                        } else {
                            primary_rect.0 + primary_rect.2 + 18.0
                        };
                        let total_h = k as f32 * sat_h + (k.saturating_sub(1) as f32) * sat_gap;
                        let start_y = (primary_rect.1 + primary_rect.3 * 0.5 - total_h * 0.5)
                            .clamp(56.0, (h - total_h - bezel_h - 12.0).max(56.0));
                        for (i, (num, rel, sat)) in list.into_iter().enumerate() {
                            let sy = start_y + i as f32 * (sat_h + sat_gap);
                            let sat_addr = sat.address.clone();
                            let sat_accent = sat.accent_color();
                            let sat_status = sat.effective_status();
                            let sat_body: gpui::AnyElement = {
                                let frame_opt = self.vt_frames.get(&sat.address).cloned();
                                let frame_cols = frame_opt
                                    .as_ref()
                                    .and_then(|f| f.lines.first())
                                    .map(|r| r.plain_cells.len())
                                    .unwrap_or(120);
                                let fallback_msg: SharedString =
                                    format!("{} ({})", sat.workspace, sat.address).into();
                                let mono_family = self.mono_font_family.clone();
                                let sat_font_px = if sat_h >= 240.0 { 12.5 } else { 11.0 };
                                div()
                                    .flex_1()
                                    .bg(rgb(0x13161b))
                                    .overflow_hidden()
                                    .child(
                                        canvas(
                                            move |bounds, window, _cx| {
                                                fit_vt_cell_layout(
                                                    f32::from(bounds.size.width),
                                                    frame_cols,
                                                    sat_font_px,
                                                    8.0,
                                                    mono_family.clone(),
                                                    window,
                                                )
                                            },
                                            move |bounds, (font_size, cell_w, cell_h, base_font), window, cx| {
                                                paint_vt_frame(
                                                    bounds,
                                                    frame_opt.as_deref(),
                                                    &fallback_msg,
                                                    font_size,
                                                    cell_w,
                                                    cell_h,
                                                    &base_font,
                                                    None,
                                                    true,
                                                    window,
                                                    cx,
                                                );
                                            },
                                        )
                                        .size_full(),
                                    )
                                    .into_any_element()
                            };
                            root = root.child(
                                div()
                                    .id(SharedString::from(format!("sat-{sat_addr}")))
                                    .absolute()
                                    .left(px(side_x))
                                    .top(px(sy))
                                    .w(px(sat_w))
                                    .h(px(sat_h))
                                    .rounded_xl()
                                    .bg(rgb(0x11151d))
                                    .border_1()
                                    .border_color(sat_accent.alpha(0.55))
                                    .opacity(sat_alpha)
                                    .overflow_hidden()
                                    .cursor_pointer()
                                    .hover(|s| s.border_color(rgb(0x61afef)))
                                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        this.focus_session(sat_addr.clone(), cx);
                                    }))
                                    .flex()
                                    .flex_col()
                                    .child(
                                        div()
                                            .px_2p5()
                                            .py_1p5()
                                            .bg(rgb(0x151b29))
                                            .border_b_1()
                                            .border_color(rgb(0x232b3b))
                                            .flex()
                                            .justify_between()
                                            .items_center()
                                            .gap_1p5()
                                            .child(
                                                div()
                                                    .flex_1()
                                                    .flex()
                                                    .items_center()
                                                    .gap_1()
                                                    .overflow_hidden()
                                                    .child(
                                                        div()
                                                            .px_1p5()
                                                            .rounded_sm()
                                                            .bg(rgb(0x253554))
                                                            .text_size(px(sm_px))
                                                            .font_weight(FontWeight::BOLD)
                                                            .text_color(rgb(0xf9e2af))
                                                            .child(format!("Alt+{num}")),
                                                    )
                                                    .child(
                                                        div()
                                                            .px_1()
                                                            .rounded_sm()
                                                            .bg(rgb(0x1a2234))
                                                            .text_size(px((sm_px - 1.0).max(11.0)))
                                                            .font_weight(FontWeight::BOLD)
                                                            .text_color(rgb(0x89b4fa))
                                                            .child(rel),
                                                    )
                                                    .child(render_node_badge(&sat, 15.0))
                                                    .child(
                                                        div()
                                                            .text_size(px(sm_px))
                                                            .font_weight(FontWeight::SEMIBOLD)
                                                            .text_color(rgb(0xd4dae6))
                                                            .overflow_hidden()
                                                            .child(format!("{} ({})", sat.label, sat.address)),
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
                                                            .text_size(px((sm_px - 1.0).max(11.0)))
                                                            .text_color(sat_status.color())
                                                            .child(sat_status.label()),
                                                    ),
                                            ),
                                    )
                                    .child(sat_body),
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
                                        .text_size(px(sm_px))
                                        .font_weight(FontWeight::BOLD)
                                        .text_color(rgb(0xf9e2af))
                                        .child(format!("Alt+{num}")),
                                )
                                .child(
                                    div()
                                        .text_size(px(sm_px))
                                        .font_weight(FontWeight::BOLD)
                                        .text_color(rgb(0x89b4fa))
                                        .child(rel),
                                )
                                .child(render_node_badge(&sat, 13.0))
                                .child(
                                    div()
                                        .text_size(px(sm_px))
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
            root = root.child(self.render_left_dock(h, bezel_h, next_addr.as_deref(), cx));
        }

        // Layer 2D: Bottom Bezel Keybindings Bar
        let is_pinned_multi = base_plane_addrs.len() > 1;
        let mut bezel_items: Vec<(&'static str, &'static str)> = vec![
            ("Alt+G", "Go"),
            ("Alt+N/P", "Ring"),
            ("Alt+I", "Pin"),
        ];
        if is_pinned_multi {
            bezel_items.push(("Alt+1-4", "Pinned"));
            bezel_items.push(("Alt+[ ]", "Cycle Pin"));
        } else {
            bezel_items.push(("Alt+1-6", "Related"));
        }
        bezel_items.extend_from_slice(&[
            ("Alt+D", "Dock"),
            ("Alt+F", "Fullscreen"),
            ("Alt+T", "TRM"),
            ("Alt+B", "Tab"),
            ("Alt+Shift+N", "New"),
            ("Alt+Shift+X", "Close"),
            ("Alt+,", "Settings"),
        ]);
        let mut bezel = div()
            .absolute()
            .left_0()
            .right_0()
            .bottom_0()
            .h(px(bezel_h))
            .px_4()
            .bg(rgb(0x090d14))
            .border_t_1()
            .border_color(rgb(0x1f2636))
            .flex()
            .items_center()
            .justify_center()
            .gap_4()
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation());
        for (key, desc) in bezel_items {
            bezel = bezel.child(
                div()
                    .flex()
                    .items_center()
                    .gap_1p5()
                    .child(
                        div()
                            .px_1p5()
                            .py_0p5()
                            .rounded_sm()
                            .bg(rgb(0x141b28))
                            .border_1()
                            .border_color(rgb(0x283247))
                            .text_size(px((ui_px - 2.0).max(11.0)))
                            .font_weight(FontWeight::BOLD)
                            .text_color(rgb(0x89b4fa))
                            .child(key),
                    )
                    .child(
                        div()
                            .text_size(px((ui_px - 1.5).max(11.0)))
                            .text_color(rgb(0x9aa5be))
                            .child(desc),
                    ),
            );
        }
        root = root.child(bezel);

        // Layer 3: Settings Panel (`Alt+,`)
        if self.settings_open {
            root = root.child(self.render_settings_panel(cx));
        }

        // Layer 4: Quick Go Palette (`Alt+G`)
        if self.quick_find_open {
            root = root.child(self.render_quick_find_overlay(w, cx));
        }

        if let Some(caption) = self.demo_caption.clone() {
            root = root.child(
                div()
                    .absolute()
                    .left_0()
                    .right_0()
                    .bottom(px(bezel_h + 28.0))
                    .flex()
                    .justify_center()
                    .child(
                        div()
                            .px_5()
                            .py_2()
                            .rounded_md()
                            .bg(gpui::rgba(0x090d14e8))
                            .border_1()
                            .border_color(rgb(0x283247))
                            .text_size(px(ui_px + 8.0))
                            .text_color(rgb(0xcdd6f4))
                            .child(caption),
                    ),
            );
        }

        root
    }
}

impl FoveaApp {
    fn render_settings_panel(&self, cx: &mut Context<Self>) -> gpui::AnyElement {
        let ui_px = self.ui_font_px;
        let sm_px = (ui_px - 1.5).max(11.0);
        let font_choices = if self.available_mono_fonts.is_empty() {
            crate::fonts::CURATED_MONO_FONTS
                .iter()
                .map(|s| (*s).to_string())
                .collect::<Vec<_>>()
        } else {
            self.available_mono_fonts.clone()
        };

        let mut font_row = div().flex().flex_wrap().gap_1p5();
        for (i, fam) in font_choices.into_iter().enumerate() {
            let active = self.mono_font_family.as_ref() == fam;
            let fam_c = fam.clone();
            font_row = font_row.child(cockpit_btn(
                match i {
                    0 => "set-font-0",
                    1 => "set-font-1",
                    2 => "set-font-2",
                    3 => "set-font-3",
                    4 => "set-font-4",
                    5 => "set-font-5",
                    6 => "set-font-6",
                    _ => "set-font-n",
                },
                fam,
                active,
                sm_px,
                cx.listener(move |this, _, _, cx| {
                    this.mono_font_family = SharedString::from(fam_c.clone());
                    this.font_initialized = true;
                    this.persist_state();
                    cx.notify();
                }),
            ));
        }

        div()
            .id("fovea-settings-panel")
            .absolute()
            .top(px(58.0))
            .right(px(16.0))
            .w(px(430.0))
            .p_4()
            .rounded_xl()
            .bg(rgb(0x0d111a))
            .border_1()
            .border_color(rgb(0x61afef))
            .shadow_lg()
            .flex()
            .flex_col()
            .gap_3()
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_mouse_move(|_, _, cx| cx.stop_propagation())
            .child(
                div()
                    .flex()
                    .justify_between()
                    .items_center()
                    .pb_2()
                    .border_b_1()
                    .border_color(rgb(0x1f2636))
                    .child(
                        div()
                            .text_size(px(ui_px + 1.0))
                            .font_weight(FontWeight::BOLD)
                            .text_color(rgb(0xcdd6f4))
                            .child("Fovea Settings (Alt+,)"),
                    )
                    .child(cockpit_btn(
                        "set-close",
                        "Close (Esc)",
                        false,
                        sm_px,
                        cx.listener(|this, _, _, cx| {
                            this.settings_open = false;
                            cx.notify();
                        }),
                    )),
            )
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap_1p5()
                    .child(
                        div()
                            .text_size(px(sm_px))
                            .font_weight(FontWeight::BOLD)
                            .text_color(rgb(0x89b4fa))
                            .child("Control UI Font Size"),
                    )
                    .child({
                        let mut r = div().flex().gap_1p5();
                        for (id, sz) in [
                            ("set-ui-13", 13.0_f32),
                            ("set-ui-15", 15.0_f32),
                            ("set-ui-17", 17.0_f32),
                            ("set-ui-19", 19.0_f32),
                        ] {
                            r = r.child(cockpit_btn(
                                id,
                                format!("{}px", sz as i32),
                                (self.ui_font_px - sz).abs() < 0.5,
                                sm_px,
                                cx.listener(move |this, _, _, cx| {
                                    this.ui_font_px = sz;
                                    this.persist_state();
                                    cx.notify();
                                }),
                            ));
                        }
                        r
                    }),
            )
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap_1p5()
                    .child(
                        div()
                            .text_size(px(sm_px))
                            .font_weight(FontWeight::BOLD)
                            .text_color(rgb(0x89b4fa))
                            .child("Terminal Font Size"),
                    )
                    .child({
                        let mut r = div().flex().flex_wrap().gap_1p5();
                        for (id, sz) in [
                            ("set-term-15", 15.0_f32),
                            ("set-term-17", 17.0_f32),
                            ("set-term-19", 19.0_f32),
                            ("set-term-21", 21.0_f32),
                            ("set-term-24", 24.0_f32),
                        ] {
                            r = r.child(cockpit_btn(
                                id,
                                format!("{}px", sz as i32),
                                (self.term_font_px - sz).abs() < 0.5,
                                sm_px,
                                cx.listener(move |this, _, _, cx| {
                                    this.term_font_px = sz;
                                    this.persist_state();
                                    cx.notify();
                                }),
                            ));
                        }
                        r
                    }),
            )
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap_1p5()
                    .child(
                        div()
                            .text_size(px(sm_px))
                            .font_weight(FontWeight::BOLD)
                            .text_color(rgb(0x89b4fa))
                            .child("Terminal Font Family"),
                    )
                    .child(font_row),
            )
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap_1p5()
                    .child(
                        div()
                            .text_size(px(sm_px))
                            .font_weight(FontWeight::BOLD)
                            .text_color(rgb(0x89b4fa))
                            .child("Fullscreen CLI Reading Width (Alt+F)"),
                    )
                    .child({
                        let mut r = div().flex().gap_1p5();
                        for (id, cols, lbl) in [
                            ("set-fs-100", 100_u16, "100 cols"),
                            ("set-fs-120", 120_u16, "120 cols"),
                            ("set-fs-140", 140_u16, "140 cols"),
                            ("set-fs-full", 0_u16, "Full"),
                        ] {
                            r = r.child(cockpit_btn(
                                id,
                                lbl,
                                self.fullscreen_max_cols == cols,
                                sm_px,
                                cx.listener(move |this, _, _, cx| {
                                    this.fullscreen_max_cols = cols;
                                    this.persist_state();
                                    cx.notify();
                                }),
                            ));
                        }
                        r
                    }),
            )
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap_1p5()
                    .child(
                        div()
                            .text_size(px(sm_px))
                            .font_weight(FontWeight::BOLD)
                            .text_color(rgb(0x89b4fa))
                            .child("Background"),
                    )
                    .child({
                        let mut r = div().flex().flex_wrap().gap_1p5();
                        for (id, mode, lbl) in [
                            ("set-bg-minimal", BackgroundMode::Minimal, "Minimal Dark"),
                            ("set-bg-transparent", BackgroundMode::Transparent, "Transparent"),
                            ("set-bg-image", BackgroundMode::Image, "High-Res Image"),
                        ] {
                            r = r.child(cockpit_btn(
                                id,
                                lbl,
                                self.background_mode == mode,
                                sm_px,
                                cx.listener(move |this, _, window, cx| {
                                    this.background_mode = mode;
                                    window.set_background_appearance(
                                        if mode == BackgroundMode::Transparent {
                                            WindowBackgroundAppearance::Transparent
                                        } else {
                                            WindowBackgroundAppearance::Opaque
                                        },
                                    );
                                    this.persist_state();
                                    cx.notify();
                                }),
                            ));
                        }
                        r
                    })
                    .when(self.background_mode != BackgroundMode::Minimal, |col| {
                        let mut r = div().flex().items_center().flex_wrap().gap_1p5();
                        r = r.child(
                            div()
                                .text_size(px((sm_px - 1.0).max(10.5)))
                                .text_color(rgb(0x9aa7c7))
                                .child("Tint:"),
                        );
                        for (id, op, lbl) in [
                            ("set-bg-dim-35", 0.35_f32, "35%"),
                            ("set-bg-dim-55", 0.55_f32, "55%"),
                            ("set-bg-dim-72", 0.72_f32, "72%"),
                            ("set-bg-dim-86", 0.86_f32, "86%"),
                        ] {
                            r = r.child(cockpit_btn(
                                id,
                                lbl,
                                (self.backdrop_opacity - op).abs() < 0.04,
                                sm_px,
                                cx.listener(move |this, _, _, cx| {
                                    this.backdrop_opacity = op;
                                    this.persist_state();
                                    cx.notify();
                                }),
                            ));
                        }
                        col.child(r)
                    })
                    .when(self.background_mode == BackgroundMode::Image, |col| {
                        col.child(
                            div()
                                .text_size(px((sm_px - 1.5).max(10.0)))
                                .text_color(rgb(0x7f849c))
                                .child("Custom image: ~/.config/fovea/backdrop.{png,jpg,webp}"),
                        )
                    }),
            )
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap_1p5()
                    .child(
                        div()
                            .text_size(px(sm_px))
                            .font_weight(FontWeight::BOLD)
                            .text_color(rgb(0x89b4fa))
                            .child("Chrome Bridge"),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_wrap()
                            .gap_1p5()
                            .child(cockpit_btn(
                                "set-chrome-ring",
                                if self.show_chrome_tabs {
                                    "Chrome in Ring: ON"
                                } else {
                                    "Chrome in Ring: OFF"
                                },
                                self.show_chrome_tabs,
                                sm_px,
                                cx.listener(|this, _, _, cx| {
                                    this.show_chrome_tabs = !this.show_chrome_tabs;
                                    this.sync_chrome_nodes();
                                    cx.notify();
                                }),
                            ))
                            .child(cockpit_btn(
                                "set-auto-bring",
                                if self.auto_bring_tab {
                                    "Auto-Bring Tab: ON"
                                } else {
                                    "Auto-Bring Tab: OFF"
                                },
                                self.auto_bring_tab,
                                sm_px,
                                cx.listener(|this, _, _, cx| {
                                    this.auto_bring_tab = !this.auto_bring_tab;
                                    cx.notify();
                                }),
                            )),
                    ),
            )
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap_1p5()
                    .child(
                        div()
                            .text_size(px(sm_px))
                            .font_weight(FontWeight::BOLD)
                            .text_color(rgb(0x89b4fa))
                            .child("Attention Focus Mode (τ)"),
                    )
                    .child({
                        let mut r = div().flex().gap_1p5();
                        for (id, mode) in [
                            ("set-tau-deep", FocusMode::DeepFocus),
                            ("set-tau-flow", FocusMode::Flow),
                            ("set-tau-poll", FocusMode::PollStack),
                        ] {
                            r = r.child(cockpit_btn(
                                id,
                                self.focus_mode_label(mode),
                                self.focus_mode == mode,
                                sm_px,
                                cx.listener(move |this, _, _, cx| {
                                    this.set_focus_mode(mode, cx);
                                }),
                            ));
                        }
                        r
                    }),
            )
            .into_any_element()
    }
}

use std::{
    collections::HashMap,
    sync::Arc,
    time::Duration,
};

use gpui::{
    Context, CursorStyle, FontWeight, Hsla, MouseButton, MouseDownEvent, MouseMoveEvent,
    MouseUpEvent, ScrollDelta, ScrollEvent, SharedString, canvas, div, prelude::*, px, rgb,
};

use crate::{
    carousel::{CarouselNode, EffectiveStatus, NodeOrigin, flatten_session_hierarchy},
    chrome_bridge::{ChromeTab, truncate_chars},
    fonts::{default_mono_font_family, installed_mono_fonts, measure_mono_cell, terminal_mono_font},
    icons::{AgentIcon, render_node_badge, render_node_badge_ringed},
    vt::paint_vt_frame,
    widgets::{cockpit_btn, lineage_btn},
};

use super::FoveaApp;

pub(super) fn compact_cwd(cwd: &str) -> String {
    let trimmed = cwd.trim();
    if crate::demo::redacting() {
        return String::new();
    }
    if trimmed.is_empty() || trimmed == "—" {
        return String::new();
    }
    let segs: Vec<&str> = trimmed.split('/').filter(|s| !s.is_empty()).collect();
    let short = if segs.len() >= 2 {
        format!("{}/{}", segs[segs.len() - 2], segs[segs.len() - 1])
    } else if let Some(only) = segs.first() {
        (*only).to_string()
    } else {
        trimmed.to_string()
    };
    truncate_chars(&short, 32)
}

fn close_pane_btn(
    id: impl Into<SharedString>,
    font_px: f32,
    on_click: impl Fn(&gpui::ClickEvent, &mut gpui::Window, &mut gpui::App) + 'static,
) -> gpui::Stateful<gpui::Div> {
    div()
        .id(id.into())
        .px_2()
        .py_0p5()
        .rounded_sm()
        .bg(rgb(0x211820))
        .border_1()
        .border_color(rgb(0x472834))
        .text_size(px(font_px))
        .font_weight(FontWeight::BOLD)
        .text_color(rgb(0xf38ba8))
        .cursor_pointer()
        .hover(|s| s.bg(rgb(0x3b1f29)))
        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
        .on_click(move |ev, window, cx| {
            cx.stop_propagation();
            on_click(ev, window, cx);
        })
        .child("×")
}

impl FoveaApp {
    pub(super) fn render_focused_card(
        &self,
        node: CarouselNode,
        children: Vec<(String, SharedString, EffectiveStatus)>,
        related_tabs: Vec<(ChromeTab, SharedString)>,
        curtain_t: f32,
        allow_vt_resize: bool,
        zen_fullscreen: bool,
        is_multi_pane: bool,
        slot_num: Option<usize>,
        cx: &mut Context<Self>,
    ) -> gpui::AnyElement {
        if let NodeOrigin::Chrome(ref tab) = node.origin {
            return self.render_chrome_tab_card(node.clone(), tab.clone(), cx);
        }

        let ui_px = self.ui_font_px;
        let sm_px = if is_multi_pane {
            (ui_px - 2.5).max(10.5)
        } else {
            (ui_px - 1.5).max(11.0)
        };
        let status = node.effective_status();
        let parent_addr = node.parent.clone();
        let has_lineage = !is_multi_pane && (parent_addr.is_some() || !children.is_empty());
        let show_companions_pane =
            !is_multi_pane && curtain_t > 0.35 && (!children.is_empty() || !related_tabs.is_empty());

        let terminal_viewport =
            self.render_vt_terminal(&node.address, allow_vt_resize, zen_fullscreen, cx);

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
                                    .child(cockpit_btn(
                                        "comp-focus",
                                        "Focus",
                                        true,
                                        sm_px,
                                        cx.listener(move |this, _, _, _| {
                                            this.send_chrome_cmd("focus", &focus_t);
                                        }),
                                    ))
                                    .child(cockpit_btn(
                                        "comp-pop",
                                        "Pop Out ↗",
                                        false,
                                        sm_px,
                                        cx.listener(move |this, _, _, _| {
                                            this.send_chrome_cmd("popout", &pop_t);
                                        }),
                                    ))
                                    .child(cockpit_btn(
                                        "comp-close",
                                        "Close ×",
                                        false,
                                        sm_px,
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

        let inline_cwd = compact_cwd(&node.cwd);
        let close_addr = node.address.clone();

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
                    .gap_2()
                    .child(
                        div()
                            .flex_1()
                            .overflow_hidden()
                            .flex()
                            .items_center()
                            .gap_2()
                            .when_some(slot_num, |row, n| {
                                row.child(
                                    div()
                                        .px_1p5()
                                        .py_0p5()
                                        .rounded_sm()
                                        .bg(rgb(0x16243d))
                                        .border_1()
                                        .border_color(rgb(0x61afef))
                                        .text_size(px(sm_px))
                                        .font_weight(FontWeight::BOLD)
                                        .text_color(rgb(0x89b4fa))
                                        .child(format!("Alt+{n}")),
                                )
                            })
                            .child(div().size_2p5().rounded_full().bg(status.color()))
                            .child(
                                div()
                                    .text_size(px(if is_multi_pane {
                                        (ui_px - 0.5).max(12.5)
                                    } else {
                                        ui_px + 2.0
                                    }))
                                    .font_weight(gpui::FontWeight::BOLD)
                                    .text_color(rgb(0xcdd6f4))
                                    .overflow_hidden()
                                    .child(node.label.clone()),
                            )
                            .when(!is_multi_pane, |row| {
                                row.child(
                                    div()
                                        .px_1p5()
                                        .py_0p5()
                                        .rounded_sm()
                                        .bg(rgb(0x242938))
                                        .text_size(px(sm_px))
                                        .text_color(rgb(0x89b4fa))
                                        .child(node.address.clone()),
                                )
                            })
                            .child(render_node_badge(&node, 18.0))
                            .when(!is_multi_pane && !inline_cwd.is_empty(), |row| {
                                row.child(
                                    div()
                                        .text_size(px(sm_px))
                                        .text_color(rgb(0x7f849c))
                                        .overflow_hidden()
                                        .child(inline_cwd),
                                )
                            })
                            .when(!is_multi_pane && node.machine.as_ref() != "local", |el| {
                                el.child(
                                    div()
                                        .px_1p5()
                                        .py_0p5()
                                        .rounded_sm()
                                        .bg(rgb(0x2e2340))
                                        .text_size(px(sm_px))
                                        .text_color(rgb(0xcba6f7))
                                        .child(node.machine.clone()),
                                )
                            }),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_1p5()
                            .when(is_multi_pane, |row| {
                                row.child(
                                    div()
                                        .px_2()
                                        .py_0p5()
                                        .rounded_sm()
                                        .bg(rgb(0x16243d))
                                        .border_1()
                                        .border_color(rgb(0x61afef))
                                        .text_size(px(sm_px))
                                        .font_weight(gpui::FontWeight::BOLD)
                                        .text_color(rgb(0x89b4fa))
                                        .child("ACTIVE · Alt+N/P"),
                                )
                            })
                            .when(!is_multi_pane, |row| {
                                row.child(
                                    div()
                                        .text_size(px(sm_px))
                                        .text_color(rgb(0xa6adc8))
                                        .child(format!("{} · {} turns", node.agent, node.turn)),
                                )
                            })
                            .child(
                                div()
                                    .px_2()
                                    .py_0p5()
                                    .rounded_full()
                                    .bg(status.color().alpha(0.18))
                                    .text_size(px(sm_px))
                                    .font_weight(gpui::FontWeight::SEMIBOLD)
                                    .text_color(status.color())
                                    .child(status.label()),
                            )
                            .child(cockpit_btn(
                                "btn-pin-focused",
                                if is_multi_pane {
                                    if self.is_pinned(&node.address) {
                                        "Unpin"
                                    } else {
                                        "Pin"
                                    }
                                } else if self.is_pinned(&node.address) {
                                    "Pinned × (Alt+I)"
                                } else {
                                    "Pin (Alt+I)"
                                },
                                self.is_pinned(&node.address),
                                sm_px,
                                {
                                    let p_addr = node.address.clone();
                                    cx.listener(move |this, _, _, cx| {
                                        this.toggle_pin(p_addr.clone(), cx);
                                    })
                                },
                            ))
                            .when(!is_multi_pane, |row| {
                                row.child(cockpit_btn(
                                    "btn-cycle-size",
                                    format!("{}×{}", self.panel_w as i32, self.panel_h as i32),
                                    false,
                                    sm_px,
                                    cx.listener(|this, _, _, cx| this.cycle_fovea_preset(cx)),
                                ))
                            })
                            .child(close_pane_btn(
                                SharedString::from(format!("btn-close-{}", node.address)),
                                sm_px,
                                cx.listener(move |this, _, _, cx| {
                                    this.close_session_by_addr(close_addr.clone(), cx);
                                }),
                            )),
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
                        sm_px,
                        cx,
                    ));
                }
                for (c_addr, c_label, c_status) in children {
                    row = row.child(lineage_btn(
                        format!("↳ {c_label}"),
                        c_addr,
                        c_status.color(),
                        sm_px,
                        cx,
                    ));
                }
                el.child(row)
            })
            // Related Chrome Tabs bar (shown only when matching tabs exist)
            .when(!related_tabs.is_empty(), |el| {
                let mut bar = div()
                    .h(px(if is_multi_pane { 28.0 } else { 34.0 }))
                    .px_4()
                    .bg(rgb(0x111622))
                    .border_b_1()
                    .border_color(rgb(0x23293a))
                    .overflow_hidden()
                    .flex()
                    .justify_between()
                    .items_center()
                    .gap_2();

                let tabs_row = self.render_tab_pills(&node.address, related_tabs, is_multi_pane, cx);

                bar = bar.child(tabs_row);
                if !is_multi_pane {
                    bar = bar.child(cockpit_btn(
                    "btn-auto-bring",
                    if self.auto_bring_tab {
                        "Auto-bring: ON (Alt+A)"
                    } else {
                        "Auto-bring: OFF (Alt+A)"
                    },
                    self.auto_bring_tab,
                    sm_px,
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
                }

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
                self.trm_open
                    .then(|| self.active_trm_slash_completions())
                    .flatten(),
                |el, (query, matches)| {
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
                                        .child("↑↓ select · Tab complete"),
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
                                    this.apply_trm_slash_completion(&q_c, &name_c, cx);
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
                                .child(cockpit_btn(
                                    "btn-send-input",
                                    "Send ↵",
                                    !is_empty,
                                    sm_px,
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
                            .overflow_hidden()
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
                                            .text_size(px(sm_px))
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
                                                .text_size(px(sm_px))
                                                .text_color(rgb(0x56b6c2))
                                                .child(format!("KITTY {kitty_flags}")),
                                        )
                                    })
                                    .when(!is_multi_pane, |row| {
                                        row.child(
                                            div()
                                                .text_size(px(sm_px))
                                                .text_color(rgb(0x7f849c))
                                                .child("/commands · F5/F6 or Hold Space: voice · Shift+↵: newline"),
                                        )
                                    }),
                            )
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap_1p5()
                                    .when_some(feedback, |row, msg| {
                                        row.child(
                                            div()
                                                .text_size(px(sm_px))
                                                .text_color(rgb(0x98c379))
                                                .child(msg),
                                        )
                                    })
                                    .when(!is_multi_pane, |row| {
                                        row.child(cockpit_btn(
                                            "key-esc",
                                            "Esc",
                                            false,
                                            sm_px,
                                            cx.listener(|this, _, _, cx| {
                                                this.send_pty_bytes(b"\x1b", cx);
                                            }),
                                        ))
                                        .child(cockpit_btn(
                                            "key-tab",
                                            "Tab",
                                            false,
                                            sm_px,
                                            cx.listener(|this, _, _, cx| {
                                                this.send_pty_bytes(b"\t", cx);
                                            }),
                                        ))
                                        .child(cockpit_btn(
                                            "key-ctrlc",
                                            "Ctrl+C",
                                            false,
                                            sm_px,
                                            cx.listener(|this, _, _, cx| {
                                                this.send_pty_bytes(b"\x03", cx);
                                            }),
                                        ))
                                        .child(cockpit_btn(
                                            "key-up",
                                            "↑",
                                            false,
                                            sm_px,
                                            cx.listener(|this, _, _, cx| {
                                                let (_, _, app_cursor, _) = this.live_terminal.modes();
                                                let bytes = if app_cursor { b"\x1bOA" } else { b"\x1b[A" };
                                                this.send_pty_bytes(bytes, cx);
                                            }),
                                        ))
                                        .child(cockpit_btn(
                                            "key-down",
                                            "↓",
                                            false,
                                            sm_px,
                                            cx.listener(|this, _, _, cx| {
                                                let (_, _, app_cursor, _) = this.live_terminal.modes();
                                                let bytes = if app_cursor { b"\x1bOB" } else { b"\x1b[B" };
                                                this.send_pty_bytes(bytes, cx);
                                            }),
                                        ))
                                        .child(cockpit_btn(
                                            "key-enter",
                                            "Enter",
                                            false,
                                            sm_px,
                                            cx.listener(|this, _, _, cx| {
                                                this.send_pty_bytes(b"\r", cx);
                                            }),
                                        ))
                                    })
                                    .when(has_selection, |row| {
                                        row.child(cockpit_btn(
                                            "btn-copy-sel",
                                            "Copy",
                                            true,
                                            sm_px,
                                            cx.listener(|this, _, _, cx| {
                                                if this.copy_selection(cx) {
                                                    this.clear_selection();
                                                }
                                            }),
                                        ))
                                    })
                                    .child(cockpit_btn(
                                        "btn-toggle-trm",
                                        if is_multi_pane {
                                            "TRM (Alt+T)"
                                        } else {
                                            "TRM @route (Alt+T)"
                                        },
                                        self.trm_open,
                                        sm_px,
                                        cx.listener(|this, _, _, cx| {
                                            this.trm_open = !this.trm_open;
                                            cx.notify();
                                        }),
                                    ))
                                    .when(is_multi_pane, |row| {
                                        row.child(cockpit_btn(
                                            "btn-recall",
                                            "← Prev",
                                            false,
                                            sm_px,
                                            cx.listener(|this, _, _, cx| this.recall_dismissed(cx)),
                                        ))
                                        .child(cockpit_btn(
                                            "btn-dismiss-next",
                                            "Next →",
                                            true,
                                            sm_px,
                                            cx.listener(|this, _, _, cx| this.dismiss_and_pull_next(cx)),
                                        ))
                                    }),
                            ),
                    )
            })
            .when(!is_multi_pane, |el| {
                el.child(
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
                                .child(cockpit_btn(
                                    "btn-sim-wait",
                                    "Sim Waiting (Alt+Shift+W)",
                                    false,
                                    sm_px,
                                    cx.listener(|this, _, _, cx| this.simulate_waiting(cx)),
                                ))
                                .child(cockpit_btn(
                                    "btn-recall",
                                    "← Prev (Alt+P)",
                                    false,
                                    sm_px,
                                    cx.listener(|this, _, _, cx| this.recall_dismissed(cx)),
                                )),
                        )
                        .child(cockpit_btn(
                            "btn-dismiss-next",
                            "Next → (Alt+N)",
                            true,
                            sm_px,
                            cx.listener(|this, _, _, cx| this.dismiss_and_pull_next(cx)),
                        )),
                )
            })
            .into_any_element()
    }

    pub(super) fn render_vt_terminal(
        &self,
        expected_addr: &str,
        allow_vt_resize: bool,
        zen_fullscreen: bool,
        cx: &mut Context<Self>,
    ) -> gpui::AnyElement {
        let frame_opt = self
            .vt_frame
            .as_ref()
            .filter(|f| f.addr == expected_addr)
            .cloned();
        let scrollback_offset = frame_opt.as_ref().map(|f| f.scrollback_offset).unwrap_or(0);
        let bottom_anchor = scrollback_offset == 0;
        let prepaint_frame = frame_opt.clone();
        let selection = self.selection_for(expected_addr);
        let term_bounds_ref = Arc::clone(&self.term_bounds);
        let pane_layouts_ref = Arc::clone(&self.pane_vt_layouts);
        let layout_addr = expected_addr.to_string();
        let mdown_addr = layout_addr.clone();
        let mmove_addr = layout_addr.clone();
        let mup_addr = layout_addr.clone();
        let live_terminal = self.live_terminal.clone();
        let entity = cx.entity().clone();
        let fallback_msg = self.focused_screen.clone();
        let active_mono_family = self.mono_font_family.clone();
        let term_font_px = self.term_font_px;
        let needs_font_init = !self.font_initialized || self.available_mono_fonts.is_empty();
        let prev_cell_w = self.term_cell_w;
        let prev_cell_h = self.term_cell_h;
        let max_zen_w = (self.fullscreen_max_cols as f32 * self.term_cell_w.max(6.0) + 28.0)
            .max(520.0);

        let viewport = div()
            .id("fovea-vt-viewport")
            .relative()
            .flex_1()
            .bg(rgb(0x13161b))
            .overflow_hidden()
            .cursor(CursorStyle::IBeam)
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |this, ev: &MouseDownEvent, window, cx| {
                    cx.stop_propagation();
                    this.claim_terminal_focus(window, cx);
                    this.handle_vt_mouse_down(&mdown_addr, ev, cx);
                }),
            )
            .on_mouse_down(
                MouseButton::Middle,
                cx.listener(|this, _, _, cx| {
                    cx.stop_propagation();
                    this.paste_clipboard_into(None, cx);
                }),
            )
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(|this, _, _, cx| {
                    cx.stop_propagation();
                    this.handle_vt_right_click(None, cx);
                }),
            )
            .on_mouse_move(cx.listener(move |this, ev: &MouseMoveEvent, _, cx| {
                this.handle_vt_mouse_move(&mmove_addr, ev, cx);
            }))
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(move |this, _: &MouseUpEvent, _, cx| {
                    this.handle_vt_mouse_up(&mup_addr, false, cx);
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
                            measure_mono_cell(window, &base_font, term_font_px);
                        let start_row = prepaint_frame
                            .as_ref()
                            .map(|f| crate::vt::vt_start_row(bounds, f, cell_h, bottom_anchor))
                            .unwrap_or(0);
                        if let Ok(mut layouts) = pane_layouts_ref.lock() {
                            layouts.insert(
                                layout_addr.clone(),
                                (bounds, measured_w, cell_h, start_row),
                            );
                        }
                        if allow_vt_resize {
                            let usable_w = (f32::from(bounds.size.width) - 20.0).max(120.0);
                            let usable_h = (f32::from(bounds.size.height) - 20.0).max(80.0);
                            let cols = (usable_w / measured_w).floor().clamp(30.0, 260.0) as u16;
                            let rows = (usable_h / cell_h).floor().clamp(10.0, 100.0) as u16;
                            live_terminal.resize(cols, rows);
                        }
                        if needs_font_init
                            || (prev_cell_w - measured_w).abs() > 0.01
                            || (prev_cell_h - cell_h).abs() > 0.01
                        {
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
                        }
                        (measured_w, cell_h, base_font)
                    },
                    move |bounds, (cell_w, cell_h, base_font), window, cx| {
                        paint_vt_frame(
                            bounds,
                            frame_opt.as_deref(),
                            &fallback_msg,
                            term_font_px,
                            cell_w,
                            cell_h,
                            &base_font,
                            selection,
                            bottom_anchor,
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
            });

        if zen_fullscreen {
            div()
                .flex_1()
                .bg(rgb(0x13161b))
                .flex()
                .flex_col()
                .items_center()
                .pb(px(36.0))
                .overflow_hidden()
                .child(viewport.w(px(max_zen_w)).max_w_full())
                .into_any_element()
        } else {
            viewport.into_any_element()
        }
    }

    pub(super) fn render_chrome_tab_card(
        &self,
        node: CarouselNode,
        tab: ChromeTab,
        cx: &mut Context<Self>,
    ) -> gpui::AnyElement {
        let focus_t = tab.clone();
        let pop_t = tab.clone();
        let close_t = tab.clone();
        let accent: Hsla = rgb(0x94e2d5).into();
        let ui_px = self.ui_font_px;
        let sm_px = (ui_px - 1.5).max(11.0);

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
                            .child(cockpit_btn(
                                "tab-pin-focused",
                                if self.is_pinned(&node.address) {
                                    "Pinned × (Alt+I)"
                                } else {
                                    "Pin (Alt+I)"
                                },
                                self.is_pinned(&node.address),
                                sm_px,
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
                            .child(cockpit_btn(
                                "tab-card-focus",
                                "Focus in Chrome (Alt+B)",
                                true,
                                sm_px,
                                cx.listener(move |this, _, _, _| {
                                    this.send_chrome_cmd("focus", &focus_t);
                                }),
                            ))
                            .child(cockpit_btn(
                                "tab-card-popout",
                                "Pop Out Window ↗",
                                false,
                                sm_px,
                                cx.listener(move |this, _, _, _| {
                                    this.send_chrome_cmd("popout", &pop_t);
                                }),
                            ))
                            .child(cockpit_btn(
                                "tab-card-close",
                                "Close Chrome Tab (Alt+Shift+X)",
                                false,
                                sm_px,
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
                    .child(cockpit_btn(
                        "tab-card-recall",
                        "← Prev (Alt+P)",
                        false,
                        sm_px,
                        cx.listener(|this, _, _, cx| this.recall_dismissed(cx)),
                    ))
                    .child(cockpit_btn(
                        "tab-card-dismiss",
                        "Next → (Alt+N)",
                        true,
                        sm_px,
                        cx.listener(|this, _, _, cx| this.dismiss_and_pull_next(cx)),
                    )),
            )
            .into_any_element()
    }

    /// Pill row of Chrome tabs matched to one session. `compact` drops the match reason
    /// for the narrow multi-pane panels.
    pub(super) fn render_tab_pills(
        &self,
        pane_addr: &str,
        related_tabs: Vec<(ChromeTab, SharedString)>,
        compact: bool,
        cx: &mut Context<Self>,
    ) -> gpui::Div {
        let mut tabs_row = div()
            .flex_1()
            .overflow_hidden()
            .flex()
            .items_center()
            .gap_1p5();
        for (tab, reason) in related_tabs {
            let short_title = truncate_chars(
                if tab.title.is_empty() {
                    &tab.url
                } else {
                    &tab.title
                },
                if compact { 20 } else { 28 },
            );
            let label = if compact {
                short_title
            } else {
                format!("Tab: {short_title} ({reason})")
            };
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
                            .id(SharedString::from(format!("tab-focus-{pane_addr}-{}", focus_tab.id)))
                            .px_2()
                            .py_0p5()
                            .cursor_pointer()
                            .text_xs()
                            .text_color(rgb(0x94e2d5))
                            .hover(|s| s.bg(rgb(0x253047)))
                            .on_click(cx.listener(move |this, _, _, _| {
                                this.send_chrome_cmd("focus", &focus_tab);
                            }))
                            .child(label),
                    )
                    .child(
                        div()
                            .id(SharedString::from(format!("tab-pop-{pane_addr}-{}", pop_tab.id)))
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
                            .id(SharedString::from(format!("tab-close-{pane_addr}-{}", close_tab.id)))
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
        tabs_row
    }

    pub(super) fn render_plane_secondary_card(
        &self,
        node: CarouselNode,
        is_peek: bool,
        is_pinned: bool,
        compact_font: bool,
        slot_num: Option<usize>,
        related_tabs: Vec<(ChromeTab, SharedString)>,
        cx: &mut Context<Self>,
    ) -> gpui::AnyElement {
        let addr = node.address.clone();
        let hover_addr = node.address.clone();
        let pin_addr = node.address.clone();
        let focus_addr = node.address.clone();
        let close_addr = node.address.clone();
        let ui_px = self.ui_font_px;
        let sm_px = (ui_px - 1.5).max(11.0);
        let st = node.effective_status();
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
                            .child(cockpit_btn(
                                "sec-tab-focus",
                                "Focus in Chrome",
                                true,
                                sm_px,
                                cx.listener(move |this, _, _, _| {
                                    this.send_chrome_cmd("focus", &focus_t);
                                }),
                            ))
                            .child(cockpit_btn(
                                "sec-tab-popout",
                                "Pop Out ↗",
                                false,
                                sm_px,
                                cx.listener(move |this, _, _, _| {
                                    this.send_chrome_cmd("popout", &pop_t);
                                }),
                            ))
                            .child(cockpit_btn(
                                "sec-tab-close",
                                "Close",
                                false,
                                sm_px,
                                cx.listener(move |this, _, _, cx| {
                                    this.close_chrome_tab(&close_t, cx);
                                }),
                            )),
                    )
                    .into_any_element()
            }
            NodeOrigin::Herdr => {
                let frame_opt = self.vt_frames.get(&node.address).cloned();
                let frame_cols = frame_opt
                    .as_ref()
                    .and_then(|f| f.lines.first())
                    .map(|r| r.plain_cells.len())
                    .unwrap_or(120);
                let fallback_msg: SharedString =
                    format!("Streaming live output from {} ({})…", node.label, node.address).into();
                let preferred_px = if compact_font {
                    (self.term_font_px - 2.0).max(12.5)
                } else {
                    self.term_font_px
                };
                let mono_family = self.mono_font_family.clone();
                let pane_layouts_ref = Arc::clone(&self.pane_vt_layouts);
                let layout_addr = node.address.clone();
                let sec_selection = self.selection_for(&node.address);
                let prepaint_frame = frame_opt.clone();
                let mdown_addr = node.address.clone();
                let mmove_addr = node.address.clone();
                let mup_addr = node.address.clone();
                let mid_addr = node.address.clone();
                let right_addr = node.address.clone();
                let mut vp = div()
                    .id(SharedString::from(format!("sec-vt-{addr}")))
                    .flex_1()
                    .bg(rgb(0x13161b))
                    .overflow_hidden();
                if !is_peek {
                    vp = vp
                        .cursor(CursorStyle::IBeam)
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(move |this, ev: &MouseDownEvent, window, cx| {
                                cx.stop_propagation();
                                this.claim_terminal_focus(window, cx);
                                this.handle_vt_mouse_down(&mdown_addr, ev, cx);
                            }),
                        )
                        .on_mouse_down(
                            MouseButton::Middle,
                            cx.listener(move |this, _, _, cx| {
                                cx.stop_propagation();
                                this.paste_clipboard_into(Some(mid_addr.clone()), cx);
                            }),
                        )
                        .on_mouse_down(
                            MouseButton::Right,
                            cx.listener(move |this, _, _, cx| {
                                cx.stop_propagation();
                                this.handle_vt_right_click(Some(right_addr.clone()), cx);
                            }),
                        )
                        .on_mouse_move(cx.listener(move |this, ev: &MouseMoveEvent, _, cx| {
                            this.handle_vt_mouse_move(&mmove_addr, ev, cx);
                        }))
                        .on_mouse_up(
                            MouseButton::Left,
                            cx.listener(move |this, _: &MouseUpEvent, _, cx| {
                                this.handle_vt_mouse_up(&mup_addr, true, cx);
                            }),
                        );
                }
                vp.child(
                    canvas(
                        move |bounds, window, _cx| {
                            let (font_size, cell_w, cell_h, base_font) =
                                crate::vt::fit_vt_cell_layout(
                                    f32::from(bounds.size.width),
                                    frame_cols,
                                    preferred_px,
                                    8.5,
                                    mono_family.clone(),
                                    window,
                                );
                            let start_row = prepaint_frame
                                .as_ref()
                                .map(|f| crate::vt::vt_start_row(bounds, f, cell_h, true))
                                .unwrap_or(0);
                            if let Ok(mut layouts) = pane_layouts_ref.lock() {
                                layouts.insert(
                                    layout_addr.clone(),
                                    (bounds, cell_w, cell_h, start_row),
                                );
                            }
                            (font_size, cell_w, cell_h, base_font)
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
                                sec_selection,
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

        let has_sec_selection = !is_peek && self.selection_for(&addr).is_some();

        div()
            .id(SharedString::from(format!("plane-sec-{addr}")))
            .size_full()
            .flex()
            .flex_col()
            .child(
                div()
                    .id(SharedString::from(format!("plane-sec-hdr-{addr}")))
                    .px_3()
                    .py_2()
                    .bg(rgb(0x181d2c))
                    .border_b_1()
                    .border_color(rgb(0x283044))
                    .flex()
                    .justify_between()
                    .items_center()
                    .gap_2()
                    .when(!is_peek, |el| {
                        el.cursor_pointer().on_click(cx.listener(move |this, _, _, cx| {
                            this.focus_session(focus_addr.clone(), cx);
                        }))
                    })
                    .child(
                        div()
                            .flex_1()
                            .flex()
                            .items_center()
                            .gap_1p5()
                            .overflow_hidden()
                            .when_some(slot_num, |row, n| {
                                row.child(
                                    div()
                                        .px_1p5()
                                        .py_0p5()
                                        .rounded_sm()
                                        .bg(rgb(0x1d2333))
                                        .border_1()
                                        .border_color(rgb(0x33405c))
                                        .text_size(px((self.ui_font_px - 2.5).max(10.5)))
                                        .font_weight(FontWeight::BOLD)
                                        .text_color(rgb(0x9aa7c7))
                                        .child(format!("Alt+{n}")),
                                )
                            })
                            .child(div().size_2().rounded_full().bg(accent))
                            .child(render_node_badge(&node, 16.0))
                            .child(
                                div()
                                    .text_size(px((self.ui_font_px - 1.0).max(11.5)))
                                    .font_weight(FontWeight::BOLD)
                                    .text_color(rgb(0xcdd6f4))
                                    .overflow_hidden()
                                    .child(node.label.clone()),
                            )
                            .when(!compact_font, |row| {
                                row.child(
                                    div()
                                        .px_1()
                                        .rounded_sm()
                                        .bg(rgb(0x242938))
                                        .text_size(px((self.ui_font_px - 2.5).max(10.5)))
                                        .text_color(rgb(0x89b4fa))
                                        .child(node.address.clone()),
                                )
                            }),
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
                            .when(has_sec_selection, |row| {
                                let copy_id = SharedString::from(format!("sec-copy-{addr}"));
                                row.child(
                                    div()
                                        .id(copy_id)
                                        .px_2()
                                        .py_0p5()
                                        .rounded_sm()
                                        .bg(rgb(0x1f3654))
                                        .border_1()
                                        .border_color(rgb(0x61afef))
                                        .text_xs()
                                        .font_weight(FontWeight::BOLD)
                                        .text_color(rgb(0x89b4fa))
                                        .cursor_pointer()
                                        .hover(|s| s.bg(rgb(0x2b4b75)))
                                        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                                        .on_click(cx.listener(|this, _, _, cx| {
                                            cx.stop_propagation();
                                            if this.copy_selection(cx) {
                                                this.clear_selection();
                                            }
                                        }))
                                        .child("Copy"),
                                )
                            })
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
                            )
                            .when(!is_peek, |row| {
                                row.child(close_pane_btn(
                                    SharedString::from(format!("sec-close-{addr}")),
                                    (self.ui_font_px - 3.0).max(11.0),
                                    cx.listener(move |this, _, _, cx| {
                                        this.close_session_by_addr(close_addr.clone(), cx);
                                    }),
                                ))
                            }),
                    ),
            )
            .when(!related_tabs.is_empty(), |el| {
                el.child(
                    div()
                        .h(px(28.0))
                        .px_3()
                        .bg(rgb(0x111622))
                        .border_b_1()
                        .border_color(rgb(0x23293a))
                        .overflow_hidden()
                        .flex()
                        .items_center()
                        .child(self.render_tab_pills(&addr, related_tabs, true, cx)),
                )
            })
            .child(body)
            .into_any_element()
    }

    pub(super) fn render_dock_row(
        &self,
        n: &CarouselNode,
        depth: usize,
        is_last: bool,
        next_addr: Option<&str>,
        cx: &mut Context<Self>,
    ) -> gpui::AnyElement {
        let addr = n.address.clone();
        let hover_addr = n.address.clone();
        let pin_addr = n.address.clone();
        let ui_px = self.ui_font_px;
        let sm_px = (ui_px - 2.0).max(11.0);
        let indent_px = (depth.min(4) as f32) * 14.0;
        let branch_glyph = if depth > 0 {
            Some(if is_last { "└" } else { "├" })
        } else {
            None
        };
        let is_active = self.focused_addr.as_deref() == Some(addr.as_str());
        let is_pinned = self.is_pinned(&addr);
        let is_hovered_dock = self.dock_hover_addr.as_deref() == Some(addr.as_str());
        let is_next = next_addr == Some(addr.as_str()) && !is_active;
        let st = n.effective_status();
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
            .pl(px(8.0 + indent_px))
            .pr_2()
            .py_1p5()
            .rounded_md()
            .bg(if is_active {
                rgb(0x1a2538)
            } else if is_hovered_dock {
                rgb(0x172033)
            } else if depth > 0 {
                rgb(0x0b1019)
            } else {
                rgb(0x0e131e)
            })
            .border_l_2()
            .border_color(border_left_col)
            .cursor_pointer()
            .hover(|s| s.bg(rgb(0x172030)))
            .on_hover(cx.listener(move |this, hovered: &bool, _, cx| {
                if *hovered && this.dock_hover_addr.as_deref() != Some(hover_addr.as_str()) {
                    this.dock_hover_addr = Some(hover_addr.clone());
                    this.hovered_addr = Some(hover_addr.clone());
                    this.dock_pointer_inside = true;
                    this.recompute_carousel_targets();
                    this.sync_live_screen_target();
                    cx.notify();
                }
            }))
            .on_click(cx.listener(move |this, ev: &gpui::ClickEvent, _, cx| {
                if ev.modifiers().alt
                    && let Some(url) = this.chrome_tab_url(&addr)
                {
                    this.toggle_tab_link(url, cx);
                    return;
                }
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
                    .when_some(branch_glyph, |el, glyph| {
                        el.child(
                            div()
                                .text_size(px(sm_px))
                                .text_color(rgb(0x4b556e))
                                .child(glyph),
                        )
                    })
                    .child(render_node_badge_ringed(
                        n,
                        14.0,
                        if n.is_chrome() { Hsla::from(rgb(0x313244)) } else { st.color() },
                    ))
                    .child(
                        div()
                            .flex_1()
                            .text_size(px((ui_px - 1.0).max(12.0)))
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
                            .text_size(px(sm_px))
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
                            .text_size(px(sm_px))
                            .text_color(rgb(0x6c7388))
                            .overflow_hidden()
                            .child(sub_tag),
                    )
                    .when_some(badge, |el, (txt, col)| {
                        el.child(
                            div()
                                .text_size(px(sm_px))
                                .font_weight(FontWeight::BOLD)
                                .text_color(col)
                                .child(txt),
                        )
                    }),
            )
            .into_any_element()
    }

    pub(super) fn render_left_dock(
        &self,
        h: f32,
        bezel_h: f32,
        next_addr: Option<&str>,
        cx: &mut Context<Self>,
    ) -> gpui::AnyElement {
        let total = self.nodes.len();
        let ui_px = self.ui_font_px;
        let sm_px = (ui_px - 2.0).max(11.0);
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
                .text_size(px(ui_px - 1.0))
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

        let hierarchy = flatten_session_hierarchy(&self.nodes);
        let by_addr: HashMap<&str, &CarouselNode> = self
            .nodes
            .iter()
            .map(|n| (n.address.as_str(), n))
            .collect();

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

        let dock_h = (h - 68.0 - bezel_h).clamp(240.0, 1400.0);
        let mut scroll_col = div()
            .id("fovea-left-dock-scroll")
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
                    .text_size(px(sm_px))
                    .font_weight(FontWeight::BOLD)
                    .text_color(rgb(0x7f849c))
                    .child(format!("SESSIONS ({})", hierarchy.len())),
            );

        for row in hierarchy {
            if let Some(n) = by_addr.get(row.address.as_str()) {
                scroll_col =
                    scroll_col.child(self.render_dock_row(n, row.depth, row.is_last, next_addr, cx));
            }
        }

        let (all_tabs, chrome_connected, _) = self.chrome_snapshot();
        let tab_count = all_tabs
            .iter()
            .filter(|t| {
                let u = t.url.to_lowercase();
                !u.starts_with("chrome://") && !u.starts_with("chrome-extension://")
            })
            .count();
        {
            // Collapsed, the tabs also leave the ring: they are reference, not work.
            let arrow = if self.show_chrome_tabs { "▾" } else { "▸" };
            let count = if chrome_connected { tab_count.to_string() } else { "…".to_string() };
            scroll_col = scroll_col.child(
                div()
                    .id("dock-chrome-header")
                    .mt_1p5()
                    .px_1()
                    .py_0p5()
                    .flex()
                    .items_center()
                    .gap_1()
                    .cursor_pointer()
                    .text_size(px(sm_px))
                    .font_weight(FontWeight::BOLD)
                    .text_color(if chrome_connected { rgb(0x56b6c2) } else { rgb(0x6c7086) })
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.show_chrome_tabs = !this.show_chrome_tabs;
                        this.sync_chrome_nodes();
                        cx.notify();
                    }))
                    .child(arrow)
                    .child(gpui::img(AgentIcon::Chrome.image()).size(px(sm_px + 2.0)))
                    .child(count),
            );
            for n in tabs {
                scroll_col = scroll_col.child(self.render_dock_row(n, 0, true, next_addr, cx));
            }
        }

        div()
            .id("fovea-left-dock")
            .absolute()
            .left(px(12.0))
            .top(px(54.0))
            .w(px(276.0))
            .h(px(dock_h))
            .rounded_xl()
            .bg(Hsla::from(rgb(0x0b0f17)).alpha(0.90))
            .border_1()
            .border_color(if self.dock_pointer_inside {
                rgb(0x61afef)
            } else {
                rgb(0x283044)
            })
            .overflow_hidden()
            .flex()
            .flex_col()
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_mouse_move(|_, _, cx| cx.stop_propagation())
            .on_hover(cx.listener(|this, hovered: &bool, _, cx| {
                this.dock_pointer_inside = *hovered;
                if !*hovered {
                    if let Some(prev) = this.dock_hover_addr.take()
                        && this.hovered_addr.as_deref() == Some(prev.as_str())
                    {
                        this.hovered_addr = None;
                    }
                    this.recompute_carousel_targets();
                }
                this.sync_live_screen_target();
                cx.notify();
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
                                    .text_size(px(sm_px))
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
                                        .text_size(px(sm_px))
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
                                    .text_size(px(sm_px))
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
                                    .text_size(px(sm_px))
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
                                    .text_size(px(sm_px))
                                    .font_weight(FontWeight::BOLD)
                                    .text_color(rgb(0x7f849c))
                                    .cursor_pointer()
                                    .hover(|s| s.bg(rgb(0x243044)).text_color(rgb(0xffffff)))
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.dock_open = false;
                                        this.dock_pointer_inside = false;
                                        this.dock_hover_addr = None;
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

    pub(super) fn render_quick_find_overlay(&self, w: f32, cx: &mut Context<Self>) -> gpui::AnyElement {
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
                                .child(render_node_badge(&n, 16.0))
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

    pub(super) fn render_empty_card(&self, cx: &mut Context<Self>) -> gpui::AnyElement {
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
                    .child("Fovea Open"),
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
                    .child(cockpit_btn(
                        "empty-pull",
                        "Pull #1 Left (Alt+N)",
                        true,
                        (self.ui_font_px - 1.5).max(11.0),
                        cx.listener(|this, _, _, cx| this.dismiss_and_pull_next(cx)),
                    ))
                    .child(cockpit_btn(
                        "empty-overview",
                        "Overview Grid (Alt+O)",
                        false,
                        (self.ui_font_px - 1.5).max(11.0),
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

#[cfg(test)]
mod tests {
    use super::compact_cwd;

    #[test]
    fn compact_cwd_shortens_paths_and_ignores_placeholders() {
        assert_eq!(compact_cwd(""), "");
        assert_eq!(compact_cwd("—"), "");
        assert_eq!(compact_cwd("/home/user/Documents/fovea"), "Documents/fovea");
        assert_eq!(compact_cwd("/fovea"), "fovea");
    }
}

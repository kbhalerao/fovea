//! Direct recursive `div()` tree view for small/shallow hierarchies.
//!
//! Compare this with `examples/tree_view.rs`:
//! - `nested_tree` (this file) renders children recursively inside nested `div()`s,
//!   so CSS borders give you continuous vertical guide lines for free. Best for
//!   small trees (configs, menus, outlines < ~200 nodes).
//! - `tree_view` flattens visible nodes into a `Vec` inside `uniform_list`, which
//!   scales to thousands of nodes and supports fast linear keyboard navigation.
//!
//! Run with: `cargo run --example nested_tree`

use std::collections::HashSet;

use gpui::{
    AnyElement, App, Bounds, Context, QuitMode, Render, Window, WindowBounds, WindowOptions, div,
    prelude::*, px, rgb, size,
};
use gpui_platform::application;

struct Node {
    id: usize,
    label: &'static str,
    children: Vec<Node>,
}

struct NestedTree {
    roots: Vec<Node>,
    expanded: HashSet<usize>,
    selected: Option<usize>,
}

impl NestedTree {
    fn new() -> Self {
        let mut expanded = HashSet::new();
        expanded.extend([1, 2, 6]);

        let roots = vec![Node {
            id: 1,
            label: "Application",
            children: vec![
                Node {
                    id: 2,
                    label: "Window (Root View)",
                    children: vec![
                        Node {
                            id: 3,
                            label: "Sidebar",
                            children: vec![],
                        },
                        Node {
                            id: 4,
                            label: "Editor Pane",
                            children: vec![],
                        },
                        Node {
                            id: 5,
                            label: "Status Bar",
                            children: vec![],
                        },
                    ],
                },
                Node {
                    id: 6,
                    label: "Entity Store",
                    children: vec![
                        Node {
                            id: 7,
                            label: "Entity<Workspace>",
                            children: vec![],
                        },
                        Node {
                            id: 8,
                            label: "Entity<Theme>",
                            children: vec![],
                        },
                    ],
                },
                Node {
                    id: 9,
                    label: "Background Tasks",
                    children: vec![],
                },
            ],
        }];

        Self {
            roots,
            expanded,
            selected: Some(2),
        }
    }

    fn render_node(&self, node: &Node, cx: &mut Context<Self>) -> AnyElement {
        let has_children = !node.children.is_empty();
        let is_expanded = has_children && self.expanded.contains(&node.id);
        let is_selected = self.selected == Some(node.id);
        let node_id = node.id;

        let chevron = if !has_children {
            "•"
        } else if is_expanded {
            "▾"
        } else {
            "▸"
        };

        let mut container = div().flex().flex_col().gap_0p5().child(
            div()
                .id(node.id)
                .px_2()
                .py_1()
                .rounded_sm()
                .cursor_pointer()
                .flex()
                .items_center()
                .gap_2()
                .bg(if is_selected {
                    rgb(0x313244)
                } else {
                    rgb(0x1e1e2e)
                })
                .hover(|s| s.bg(rgb(0x262637)))
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.selected = Some(node_id);
                    if has_children && !this.expanded.remove(&node_id) {
                        this.expanded.insert(node_id);
                    }
                    cx.notify();
                }))
                .child(
                    div()
                        .w(px(12.0))
                        .text_xs()
                        .text_color(rgb(0x89b4fa))
                        .child(chevron),
                )
                .child(
                    div()
                        .text_sm()
                        .text_color(if is_selected {
                            rgb(0x89b4fa)
                        } else {
                            rgb(0xcdd6f4)
                        })
                        .child(node.label),
                ),
        );

        if is_expanded {
            container = container.child(
                div()
                    .ml_3()
                    .pl_3()
                    .border_l_1()
                    .border_color(rgb(0x45475a))
                    .flex()
                    .flex_col()
                    .gap_0p5()
                    .children(
                        node.children
                            .iter()
                            .map(|child| self.render_node(child, cx)),
                    ),
            );
        }

        container.into_any_element()
    }
}

impl Render for NestedTree {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .size_full()
            .p_5()
            .bg(rgb(0x1e1e2e))
            .text_color(rgb(0xcdd6f4))
            .flex()
            .flex_col()
            .gap_3()
            .child(
                div()
                    .pb_2()
                    .border_b_1()
                    .border_color(rgb(0x313244))
                    .flex()
                    .justify_between()
                    .items_center()
                    .child(
                        div()
                            .text_base()
                            .font_weight(gpui::FontWeight::BOLD)
                            .text_color(rgb(0x89b4fa))
                            .child("Recursive div() Tree"),
                    )
                    .child(
                        div()
                            .text_xs()
                            .text_color(rgb(0xa6adc8))
                            .child(format!("Selected ID: {:?}", self.selected)),
                    ),
            )
            .children(self.roots.iter().map(|root| self.render_node(root, cx)))
    }
}

fn main() {
    application()
        .with_quit_mode(QuitMode::LastWindowClosed)
        .run(|cx: &mut App| {
            let bounds = Bounds::centered(None, size(px(460.0), px(420.0)), cx);
            cx.open_window(
                WindowOptions {
                    window_bounds: Some(WindowBounds::Windowed(bounds)),
                    ..Default::default()
                },
                |_, cx| cx.new(|_| NestedTree::new()),
            )
            .detach_and_log_err(cx);
            cx.activate(true);
        });
}

//! Idiomatic Zed-style virtualized tree view using a flattened projection + `uniform_list`.
//!
//! Instead of nesting thousands of `div()` elements, keep your tree in memory,
//! flatten only the currently expanded nodes into `Vec<VisibleRow>`, and let
//! `uniform_list` render just the rows visible in the viewport.
//!
//! Run with: `cargo run --example tree_view`

use std::collections::HashSet;

use gpui::{
    App, Bounds, Context, FocusHandle, Focusable, Hsla, KeyBinding, QuitMode, Render,
    ScrollStrategy, SharedString, UniformListScrollHandle, Window, WindowBounds, WindowOptions,
    actions, div, prelude::*, px, rgb, size, uniform_list,
};
use gpui_platform::application;

actions!(
    tree_view,
    [
        SelectNext,
        SelectPrev,
        ExpandOrDescend,
        CollapseOrParent,
        ToggleExpand
    ]
);

#[derive(Clone, Copy, PartialEq, Eq)]
enum NodeKind {
    Folder,
    File(&'static str),
}

struct TreeNode {
    id: usize,
    label: SharedString,
    kind: NodeKind,
    children: Vec<TreeNode>,
}

#[derive(Clone)]
struct VisibleRow {
    id: usize,
    parent_id: Option<usize>,
    depth: usize,
    label: SharedString,
    kind: NodeKind,
    is_expanded: bool,
    child_count: usize,
    path: SharedString,
}

struct TreeView {
    roots: Vec<TreeNode>,
    expanded: HashSet<usize>,
    rows: Vec<VisibleRow>,
    selected_id: Option<usize>,
    large_mode: bool,
    focus_handle: FocusHandle,
    scroll_handle: UniformListScrollHandle,
}

impl TreeView {
    fn new(cx: &mut Context<Self>) -> Self {
        let mut view = Self {
            roots: Vec::new(),
            expanded: HashSet::new(),
            rows: Vec::new(),
            selected_id: None,
            large_mode: false,
            focus_handle: cx.focus_handle(),
            scroll_handle: UniformListScrollHandle::new(),
        };
        view.load_tree(false);
        view
    }

    fn load_tree(&mut self, large_mode: bool) {
        self.large_mode = large_mode;
        self.expanded.clear();
        self.roots = if large_mode {
            build_large_tree(&mut self.expanded)
        } else {
            build_workspace_tree(&mut self.expanded)
        };
        self.rebuild_rows();
        self.selected_id = self.rows.first().map(|r| r.id);
    }

    fn rebuild_rows(&mut self) {
        self.rows.clear();
        for root in &self.roots {
            Self::flatten_node(root, None, 0, "", &self.expanded, &mut self.rows);
        }
    }

    fn flatten_node(
        node: &TreeNode,
        parent_id: Option<usize>,
        depth: usize,
        parent_path: &str,
        expanded: &HashSet<usize>,
        out: &mut Vec<VisibleRow>,
    ) {
        let path: SharedString = if parent_path.is_empty() {
            node.label.clone()
        } else {
            format!("{}/{}", parent_path, node.label).into()
        };
        let is_expanded = node.kind == NodeKind::Folder && expanded.contains(&node.id);

        out.push(VisibleRow {
            id: node.id,
            parent_id,
            depth,
            label: node.label.clone(),
            kind: node.kind,
            is_expanded,
            child_count: node.children.len(),
            path: path.clone(),
        });

        if is_expanded {
            for child in &node.children {
                Self::flatten_node(child, Some(node.id), depth + 1, &path, expanded, out);
            }
        }
    }

    fn selected_index(&self) -> Option<usize> {
        let id = self.selected_id?;
        self.rows.iter().position(|row| row.id == id)
    }

    fn select_index(&mut self, idx: usize, cx: &mut Context<Self>) {
        if let Some(row) = self.rows.get(idx) {
            self.selected_id = Some(row.id);
            self.scroll_handle
                .scroll_to_item(idx, ScrollStrategy::Nearest);
            cx.notify();
        }
    }

    fn toggle_folder(&mut self, id: usize, cx: &mut Context<Self>) {
        if !self.expanded.remove(&id) {
            self.expanded.insert(id);
        }
        self.rebuild_rows();
        cx.notify();
    }

    fn expand_all(&mut self, cx: &mut Context<Self>) {
        fn collect(nodes: &[TreeNode], expanded: &mut HashSet<usize>) {
            for node in nodes {
                if node.kind == NodeKind::Folder {
                    expanded.insert(node.id);
                    collect(&node.children, expanded);
                }
            }
        }
        collect(&self.roots, &mut self.expanded);
        self.rebuild_rows();
        cx.notify();
    }

    fn collapse_all(&mut self, cx: &mut Context<Self>) {
        self.expanded.clear();
        self.rebuild_rows();
        if let Some(selected) = self.selected_id
            && !self.rows.iter().any(|r| r.id == selected)
        {
            self.selected_id = self.rows.first().map(|r| r.id);
        }
        cx.notify();
    }

    fn select_next(&mut self, _: &SelectNext, _window: &mut Window, cx: &mut Context<Self>) {
        if self.rows.is_empty() {
            return;
        }
        let next = match self.selected_index() {
            Some(idx) => (idx + 1).min(self.rows.len() - 1),
            None => 0,
        };
        self.select_index(next, cx);
    }

    fn select_prev(&mut self, _: &SelectPrev, _window: &mut Window, cx: &mut Context<Self>) {
        if self.rows.is_empty() {
            return;
        }
        let prev = match self.selected_index() {
            Some(idx) => idx.saturating_sub(1),
            None => 0,
        };
        self.select_index(prev, cx);
    }

    fn expand_or_descend(
        &mut self,
        _: &ExpandOrDescend,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(idx) = self.selected_index() else {
            return;
        };
        let row = self.rows[idx].clone();
        if row.kind != NodeKind::Folder {
            return;
        }
        if !row.is_expanded {
            self.expanded.insert(row.id);
            self.rebuild_rows();
            cx.notify();
        } else if row.child_count > 0 && idx + 1 < self.rows.len() {
            self.select_index(idx + 1, cx);
        }
    }

    fn collapse_or_parent(
        &mut self,
        _: &CollapseOrParent,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(idx) = self.selected_index() else {
            return;
        };
        let row = self.rows[idx].clone();
        if row.kind == NodeKind::Folder && row.is_expanded {
            self.expanded.remove(&row.id);
            self.rebuild_rows();
            cx.notify();
        } else if let Some(parent_id) = row.parent_id
            && let Some(parent_idx) = self.rows.iter().position(|r| r.id == parent_id)
        {
            self.select_index(parent_idx, cx);
        }
    }

    fn toggle_selected(&mut self, _: &ToggleExpand, _window: &mut Window, cx: &mut Context<Self>) {
        let Some(idx) = self.selected_index() else {
            return;
        };
        let row = self.rows[idx].clone();
        if row.kind == NodeKind::Folder {
            self.toggle_folder(row.id, cx);
        }
    }
}

impl Focusable for TreeView {
    fn focus_handle(&self, _cx: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl Render for TreeView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let selected_row = self.selected_index().and_then(|i| self.rows.get(i)).cloned();
        let row_count = self.rows.len();
        let large_mode = self.large_mode;

        div()
            .id("tree-view-root")
            .key_context("TreeView")
            .track_focus(&self.focus_handle)
            .on_action(cx.listener(Self::select_next))
            .on_action(cx.listener(Self::select_prev))
            .on_action(cx.listener(Self::expand_or_descend))
            .on_action(cx.listener(Self::collapse_or_parent))
            .on_action(cx.listener(Self::toggle_selected))
            .size_full()
            .flex()
            .flex_col()
            .bg(rgb(0x1e1e2e))
            .text_color(rgb(0xcdd6f4))
            .child(
                // Top toolbar
                div()
                    .px_4()
                    .py_3()
                    .bg(rgb(0x181825))
                    .border_b_1()
                    .border_color(rgb(0x313244))
                    .flex()
                    .justify_between()
                    .items_center()
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_3()
                            .child(
                                div()
                                    .text_base()
                                    .font_weight(gpui::FontWeight::BOLD)
                                    .text_color(rgb(0x89b4fa))
                                    .child("Virtualized Tree View"),
                            )
                            .child(
                                div()
                                    .px_2()
                                    .py_0p5()
                                    .rounded_sm()
                                    .bg(rgb(0x313244))
                                    .text_xs()
                                    .text_color(rgb(0xa6adc8))
                                    .child(format!("{row_count} visible rows")),
                            ),
                    )
                    .child(
                        div()
                            .flex()
                            .gap_2()
                            .child(toolbar_btn(
                                "expand-all",
                                "Expand All",
                                false,
                                cx.listener(|this, _, _, cx| this.expand_all(cx)),
                            ))
                            .child(toolbar_btn(
                                "collapse-all",
                                "Collapse All",
                                false,
                                cx.listener(|this, _, _, cx| this.collapse_all(cx)),
                            ))
                            .child(toolbar_btn(
                                "toggle-scale",
                                if large_mode {
                                    "Workspace (25 nodes)"
                                } else {
                                    "Stress Test (~5,000 nodes)"
                                },
                                large_mode,
                                cx.listener(|this, _, _, cx| {
                                    this.load_tree(!this.large_mode);
                                    cx.notify();
                                }),
                            )),
                    ),
            )
            .child(
                // Split pane: virtualized tree left, inspector right
                div()
                    .flex_1()
                    .flex()
                    .overflow_hidden()
                    .child(
                        div().flex_1().h_full().p_2().child(
                            uniform_list(
                                "tree-rows",
                                row_count,
                                cx.processor(|this, range: std::ops::Range<usize>, _window, cx| {
                                    let selected_id = this.selected_id;
                                    range
                                        .map(|ix| {
                                            let row = &this.rows[ix];
                                            let is_selected = selected_id == Some(row.id);
                                            let row_id = row.id;
                                            let is_folder = row.kind == NodeKind::Folder;

                                            let (badge, badge_color) = badge_for(row.kind, row.is_expanded);
                                            let chevron = match row.kind {
                                                NodeKind::Folder if row.is_expanded => "▾",
                                                NodeKind::Folder => "▸",
                                                NodeKind::File(_) => " ",
                                            };

                                            div()
                                                .id(row.id)
                                                .h(px(28.0))
                                                .px_2()
                                                .rounded_sm()
                                                .cursor_pointer()
                                                .flex()
                                                .items_center()
                                                .gap_1p5()
                                                .bg(if is_selected {
                                                    rgb(0x313244)
                                                } else {
                                                    rgb(0x1e1e2e)
                                                })
                                                .hover(|s| s.bg(rgb(0x262637)))
                                                .on_click(cx.listener(move |this, _, _, cx| {
                                                    this.selected_id = Some(row_id);
                                                    if is_folder {
                                                        this.toggle_folder(row_id, cx);
                                                    } else {
                                                        cx.notify();
                                                    }
                                                }))
                                                // Indent guides
                                                .children((0..row.depth).map(|_| {
                                                    div()
                                                        .w(px(16.0))
                                                        .h_full()
                                                        .border_l_1()
                                                        .border_color(rgb(0x313244))
                                                }))
                                                .child(
                                                    div()
                                                        .w(px(14.0))
                                                        .text_xs()
                                                        .text_color(rgb(0xa6adc8))
                                                        .child(chevron),
                                                )
                                                .child(
                                                    div()
                                                        .w(px(28.0))
                                                        .text_xs()
                                                        .font_weight(gpui::FontWeight::BOLD)
                                                        .text_color(badge_color)
                                                        .child(badge),
                                                )
                                                .child(
                                                    div()
                                                        .text_sm()
                                                        .text_color(if is_selected {
                                                            rgb(0x89b4fa)
                                                        } else {
                                                            rgb(0xcdd6f4)
                                                        })
                                                        .child(row.label.clone()),
                                                )
                                        })
                                        .collect()
                                }),
                            )
                            .size_full()
                            .track_scroll(&self.scroll_handle),
                        ),
                    )
                    .child(render_inspector(selected_row.as_ref())),
            )
    }
}

fn render_inspector(selected: Option<&VisibleRow>) -> impl IntoElement {
    div()
        .w(px(290.0))
        .h_full()
        .bg(rgb(0x181825))
        .border_l_1()
        .border_color(rgb(0x313244))
        .p_4()
        .flex()
        .flex_col()
        .gap_4()
        .child(
            div()
                .text_sm()
                .font_weight(gpui::FontWeight::BOLD)
                .text_color(rgb(0x89b4fa))
                .child("Node Inspector"),
        )
        .child(match selected {
            Some(row) => {
                let kind_text = match row.kind {
                    NodeKind::Folder => format!("Folder ({} direct children)", row.child_count),
                    NodeKind::File(ext) => format!("File (.{ext})"),
                };
                div()
                    .p_3()
                    .rounded_md()
                    .bg(rgb(0x1e1e2e))
                    .border_1()
                    .border_color(rgb(0x313244))
                    .flex()
                    .flex_col()
                    .gap_2()
                    .child(meta_line("Name", row.label.clone()))
                    .child(meta_line("Path", row.path.clone()))
                    .child(meta_line("Kind", kind_text.into()))
                    .child(meta_line("Depth", row.depth.to_string().into()))
            }
            None => div()
                .text_sm()
                .text_color(rgb(0x6c7086))
                .child("No node selected"),
        })
        .child(div().flex_1())
        .child(
            div()
                .p_3()
                .rounded_md()
                .bg(rgb(0x1e1e2e))
                .border_1()
                .border_color(rgb(0x313244))
                .flex()
                .flex_col()
                .gap_1()
                .child(
                    div()
                        .text_xs()
                        .font_weight(gpui::FontWeight::BOLD)
                        .text_color(rgb(0xcdd6f4))
                        .child("Keyboard Navigation"),
                )
                .child(shortcut_line("Up / k, Down / j", "Move selection"))
                .child(shortcut_line("Right / l", "Expand or descend"))
                .child(shortcut_line("Left / h", "Collapse or parent"))
                .child(shortcut_line("Enter / Space", "Toggle folder")),
        )
}

fn meta_line(key: &'static str, value: SharedString) -> impl IntoElement {
    div()
        .flex()
        .flex_col()
        .gap_0p5()
        .child(div().text_xs().text_color(rgb(0x6c7086)).child(key))
        .child(div().text_xs().text_color(rgb(0xcdd6f4)).child(value))
}

fn shortcut_line(keys: &'static str, desc: &'static str) -> impl IntoElement {
    div()
        .flex()
        .justify_between()
        .text_xs()
        .child(div().text_color(rgb(0x89b4fa)).child(keys))
        .child(div().text_color(rgb(0xa6adc8)).child(desc))
}

fn toolbar_btn(
    id: &'static str,
    label: &'static str,
    highlighted: bool,
    on_click: impl Fn(&gpui::ClickEvent, &mut Window, &mut App) + 'static,
) -> impl IntoElement {
    div()
        .id(id)
        .px_3()
        .py_1()
        .rounded_md()
        .cursor_pointer()
        .text_xs()
        .border_1()
        .border_color(if highlighted {
            rgb(0x89b4fa)
        } else {
            rgb(0x45475a)
        })
        .bg(if highlighted {
            rgb(0x313244)
        } else {
            rgb(0x1e1e2e)
        })
        .text_color(if highlighted {
            rgb(0x89b4fa)
        } else {
            rgb(0xcdd6f4)
        })
        .hover(|s| s.bg(rgb(0x313244)))
        .on_click(on_click)
        .child(label)
}

fn badge_for(kind: NodeKind, is_expanded: bool) -> (&'static str, Hsla) {
    match kind {
        NodeKind::Folder if is_expanded => ("DIR", rgb(0xf9e2af).into()),
        NodeKind::Folder => ("DIR", rgb(0xfab387).into()),
        NodeKind::File("rs") => ("RS ", rgb(0xf38ba8).into()),
        NodeKind::File("toml") => ("CFG", rgb(0xa6e3a1).into()),
        NodeKind::File("md") => ("DOC", rgb(0x89b4fa).into()),
        NodeKind::File(_) => ("TXT", rgb(0xa6adc8).into()),
    }
}

fn build_workspace_tree(expanded: &mut HashSet<usize>) -> Vec<TreeNode> {
    let mut next_id = 1;
    let mut id = || {
        let v = next_id;
        next_id += 1;
        v
    };

    let file = |id: usize, label: &'static str, ext: &'static str| TreeNode {
        id,
        label: label.into(),
        kind: NodeKind::File(ext),
        children: Vec::new(),
    };
    let folder = |id: usize, label: &'static str, children: Vec<TreeNode>| TreeNode {
        id,
        label: label.into(),
        kind: NodeKind::Folder,
        children,
    };

    let root_id = id();
    let crates_id = id();
    let gpui_id = id();
    let src_id = id();
    let elements_id = id();
    let examples_id = id();
    let docs_id = id();

    expanded.extend([root_id, crates_id, gpui_id, src_id, examples_id]);

    vec![folder(
        root_id,
        "gpui-workspace",
        vec![
            folder(
                crates_id,
                "crates",
                vec![
                    folder(
                        gpui_id,
                        "gpui",
                        vec![
                            folder(
                                src_id,
                                "src",
                                vec![
                                    folder(
                                        elements_id,
                                        "elements",
                                        vec![
                                            file(id(), "div.rs", "rs"),
                                            file(id(), "canvas.rs", "rs"),
                                            file(id(), "uniform_list.rs", "rs"),
                                            file(id(), "text.rs", "rs"),
                                        ],
                                    ),
                                    file(id(), "app.rs", "rs"),
                                    file(id(), "entity.rs", "rs"),
                                    file(id(), "window.rs", "rs"),
                                    file(id(), "lib.rs", "rs"),
                                ],
                            ),
                            file(id(), "Cargo.toml", "toml"),
                        ],
                    ),
                    folder(
                        id(),
                        "gpui_platform",
                        vec![file(id(), "lib.rs", "rs"), file(id(), "Cargo.toml", "toml")],
                    ),
                ],
            ),
            folder(
                examples_id,
                "examples",
                vec![
                    file(id(), "hello_world.rs", "rs"),
                    file(id(), "tree_view.rs", "rs"),
                    file(id(), "nested_tree.rs", "rs"),
                    file(id(), "painting.rs", "rs"),
                ],
            ),
            folder(
                docs_id,
                "docs",
                vec![
                    file(id(), "architecture.md", "md"),
                    file(id(), "ownership.md", "md"),
                ],
            ),
            file(id(), "Cargo.toml", "toml"),
            file(id(), "README.md", "md"),
        ],
    )]
}

fn build_large_tree(expanded: &mut HashSet<usize>) -> Vec<TreeNode> {
    let mut next_id = 1;
    let mut id = || {
        let v = next_id;
        next_id += 1;
        v
    };

    let mut modules = Vec::new();
    for m in 0..25 {
        let mod_id = id();
        if m < 3 {
            expanded.insert(mod_id);
        }
        let mut submodules = Vec::new();
        for s in 0..10 {
            let sub_id = id();
            if m == 0 && s < 2 {
                expanded.insert(sub_id);
            }
            let mut files = Vec::new();
            for f in 0..20 {
                files.push(TreeNode {
                    id: id(),
                    label: format!("component_{f:02}.rs").into(),
                    kind: NodeKind::File("rs"),
                    children: Vec::new(),
                });
            }
            submodules.push(TreeNode {
                id: sub_id,
                label: format!("submodule_{s:02}").into(),
                kind: NodeKind::Folder,
                children: files,
            });
        }
        modules.push(TreeNode {
            id: mod_id,
            label: format!("package_{m:02}").into(),
            kind: NodeKind::Folder,
            children: submodules,
        });
    }

    let root_id = id();
    expanded.insert(root_id);
    vec![TreeNode {
        id: root_id,
        label: "monorepo (5,276 nodes)".into(),
        kind: NodeKind::Folder,
        children: modules,
    }]
}

fn main() {
    application()
        .with_quit_mode(QuitMode::LastWindowClosed)
        .run(|cx: &mut App| {
            cx.bind_keys([
                KeyBinding::new("down", SelectNext, Some("TreeView")),
                KeyBinding::new("j", SelectNext, Some("TreeView")),
                KeyBinding::new("up", SelectPrev, Some("TreeView")),
                KeyBinding::new("k", SelectPrev, Some("TreeView")),
                KeyBinding::new("right", ExpandOrDescend, Some("TreeView")),
                KeyBinding::new("l", ExpandOrDescend, Some("TreeView")),
                KeyBinding::new("left", CollapseOrParent, Some("TreeView")),
                KeyBinding::new("h", CollapseOrParent, Some("TreeView")),
                KeyBinding::new("enter", ToggleExpand, Some("TreeView")),
                KeyBinding::new("space", ToggleExpand, Some("TreeView")),
            ]);

            let bounds = Bounds::centered(None, size(px(880.0), px(560.0)), cx);
            cx.open_window(
                WindowOptions {
                    window_bounds: Some(WindowBounds::Windowed(bounds)),
                    ..Default::default()
                },
                |window, cx| {
                    let view = cx.new(TreeView::new);
                    view.focus_handle(cx).focus(window, cx);
                    view
                },
            )
            .detach_and_log_err(cx);
            cx.activate(true);
        });
}

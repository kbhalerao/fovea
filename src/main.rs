use std::collections::HashSet;

use gpui::{
    AnyElement, App, Bounds, Context, Hsla, MouseButton, MouseDownEvent, MouseMoveEvent,
    PathBuilder, Pixels, Point, QuitMode, Render, SharedString, Window, WindowBounds,
    WindowOptions, canvas, div, prelude::*, px, rgb, size, uniform_list,
};
use gpui_platform::application;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Tab {
    Tree,
    Hello,
    Counter,
    List,
    Canvas,
}

impl Tab {
    const ALL: [Self; 5] = [
        Self::Tree,
        Self::Hello,
        Self::Counter,
        Self::List,
        Self::Canvas,
    ];

    fn label(self) -> &'static str {
        match self {
            Self::Tree => "1. Tree View",
            Self::Hello => "2. Hello & Layout",
            Self::Counter => "3. State & Events",
            Self::List => "4. Virtualized List",
            Self::Canvas => "5. Custom Canvas",
        }
    }

    fn summary(self) -> &'static str {
        match self {
            Self::Tree => "Flattened tree projection rendered inside uniform_list() with indent guides.",
            Self::Hello => "Declarative flexbox div() tree with Tailwind-like method chaining.",
            Self::Counter => "Entity state mutated via cx.listener(...) and redrawn with cx.notify().",
            Self::List => "uniform_list() renders only the visible slice of 10,000 items.",
            Self::Canvas => "Immediate-mode canvas() + PathBuilder for custom GPU vector paths.",
        }
    }
}

struct DemoTreeNode {
    id: usize,
    label: &'static str,
    is_folder: bool,
    children: Vec<DemoTreeNode>,
}

#[derive(Clone)]
struct DemoTreeRow {
    id: usize,
    depth: usize,
    label: &'static str,
    is_folder: bool,
    is_expanded: bool,
    path: SharedString,
}

/// Root view holding state across all five interactive GPUI demos.
struct Playground {
    active_tab: Tab,
    tree_roots: Vec<DemoTreeNode>,
    expanded_folders: HashSet<usize>,
    tree_rows: Vec<DemoTreeRow>,
    selected_tree_id: Option<usize>,
    count: i32,
    selected_row: Option<usize>,
    strokes: Vec<Vec<Point<Pixels>>>,
    drawing: bool,
}

impl Playground {
    fn new() -> Self {
        let mut expanded_folders = HashSet::from([1, 2, 5]);
        let tree_roots = sample_demo_tree();
        let mut view = Self {
            active_tab: Tab::Tree,
            tree_roots,
            expanded_folders: std::mem::take(&mut expanded_folders),
            tree_rows: Vec::new(),
            selected_tree_id: Some(3),
            count: 0,
            selected_row: Some(0),
            strokes: Vec::new(),
            drawing: false,
        };
        view.rebuild_tree_rows();
        view
    }

    fn rebuild_tree_rows(&mut self) {
        fn flatten(
            node: &DemoTreeNode,
            depth: usize,
            parent_path: &str,
            expanded: &HashSet<usize>,
            out: &mut Vec<DemoTreeRow>,
        ) {
            let path: SharedString = if parent_path.is_empty() {
                node.label.into()
            } else {
                format!("{parent_path}/{}", node.label).into()
            };
            let is_expanded = node.is_folder && expanded.contains(&node.id);
            out.push(DemoTreeRow {
                id: node.id,
                depth,
                label: node.label,
                is_folder: node.is_folder,
                is_expanded,
                path: path.clone(),
            });
            if is_expanded {
                for child in &node.children {
                    flatten(child, depth + 1, &path, expanded, out);
                }
            }
        }

        self.tree_rows.clear();
        for root in &self.tree_roots {
            flatten(root, 0, "", &self.expanded_folders, &mut self.tree_rows);
        }
    }

    fn expand_all_tree(&mut self, cx: &mut Context<Self>) {
        fn collect(nodes: &[DemoTreeNode], out: &mut HashSet<usize>) {
            for node in nodes {
                if node.is_folder {
                    out.insert(node.id);
                    collect(&node.children, out);
                }
            }
        }
        collect(&self.tree_roots, &mut self.expanded_folders);
        self.rebuild_tree_rows();
        cx.notify();
    }

    fn collapse_all_tree(&mut self, cx: &mut Context<Self>) {
        self.expanded_folders.clear();
        self.rebuild_tree_rows();
        cx.notify();
    }

    fn render_sidebar(&self, cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .w(px(220.0))
            .h_full()
            .bg(rgb(0x181825))
            .border_r_1()
            .border_color(rgb(0x313244))
            .p_4()
            .flex()
            .flex_col()
            .gap_2()
            .child(
                div()
                    .pb_3()
                    .mb_2()
                    .border_b_1()
                    .border_color(rgb(0x313244))
                    .flex()
                    .flex_col()
                    .gap_1()
                    .child(
                        div()
                            .text_lg()
                            .font_weight(gpui::FontWeight::BOLD)
                            .text_color(rgb(0x89b4fa))
                            .child("GPUI Playground"),
                    )
                    .child(
                        div()
                            .text_xs()
                            .text_color(rgb(0xa6adc8))
                            .child("v0.3.0 • Core Concepts"),
                    ),
            )
            .children(Tab::ALL.into_iter().map(|tab| {
                let active = self.active_tab == tab;
                div()
                    .id(tab.label())
                    .px_3()
                    .py_2()
                    .rounded_md()
                    .cursor_pointer()
                    .text_sm()
                    .bg(if active { rgb(0x313244) } else { rgb(0x181825) })
                    .text_color(if active { rgb(0x89b4fa) } else { rgb(0xcdd6f4) })
                    .hover(|s| s.bg(rgb(0x262637)))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.active_tab = tab;
                        cx.notify();
                    }))
                    .child(tab.label())
            }))
            .child(div().flex_1())
            .child(
                div()
                    .text_xs()
                    .text_color(rgb(0x6c7086))
                    .child("Tip: try `cargo run --example tree_view` or `nested_tree`."),
            )
    }

    fn render_tree_tab(&self, cx: &mut Context<Self>) -> AnyElement {
        let selected_path = self
            .selected_tree_id
            .and_then(|id| self.tree_rows.iter().find(|r| r.id == id))
            .map(|r| r.path.clone())
            .unwrap_or_else(|| "Click any folder or file below".into());
        let row_count = self.tree_rows.len();

        div()
            .flex_1()
            .flex()
            .flex_col()
            .gap_3()
            .child(
                div()
                    .flex()
                    .justify_between()
                    .items_center()
                    .gap_2()
                    .child(
                        div()
                            .flex_1()
                            .px_3()
                            .py_2()
                            .rounded_md()
                            .bg(rgb(0x313244))
                            .text_xs()
                            .text_color(rgb(0x89b4fa))
                            .child(format!("Selected: {selected_path}")),
                    )
                    .child(action_button(
                        "tree-expand-all",
                        "Expand All",
                        cx.listener(|this, _, _, cx| this.expand_all_tree(cx)),
                    ))
                    .child(action_button(
                        "tree-collapse-all",
                        "Collapse All",
                        cx.listener(|this, _, _, cx| this.collapse_all_tree(cx)),
                    )),
            )
            .child(
                div()
                    .flex_1()
                    .rounded_lg()
                    .border_1()
                    .border_color(rgb(0x313244))
                    .bg(rgb(0x181825))
                    .p_2()
                    .overflow_hidden()
                    .child(
                        uniform_list(
                            "demo-tree",
                            row_count,
                            cx.processor(|this, range: std::ops::Range<usize>, _window, cx| {
                                let selected_id = this.selected_tree_id;
                                range
                                    .map(|ix| {
                                        let row = &this.tree_rows[ix];
                                        let is_selected = selected_id == Some(row.id);
                                        let row_id = row.id;
                                        let is_folder = row.is_folder;
                                        let chevron = if !is_folder {
                                            " "
                                        } else if row.is_expanded {
                                            "▾"
                                        } else {
                                            "▸"
                                        };
                                        let kind_tag = if is_folder { "DIR" } else { "RS " };
                                        let kind_color = if is_folder {
                                            rgb(0xf9e2af)
                                        } else {
                                            rgb(0xf38ba8)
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
                                                rgb(0x181825)
                                            })
                                            .hover(|s| s.bg(rgb(0x262637)))
                                            .on_click(cx.listener(move |this, _, _, cx| {
                                                this.selected_tree_id = Some(row_id);
                                                if is_folder {
                                                    if !this.expanded_folders.remove(&row_id) {
                                                        this.expanded_folders.insert(row_id);
                                                    }
                                                    this.rebuild_tree_rows();
                                                }
                                                cx.notify();
                                            }))
                                            .children((0..row.depth).map(|_| {
                                                div()
                                                    .w(px(16.0))
                                                    .h_full()
                                                    .border_l_1()
                                                    .border_color(rgb(0x313244))
                                            }))
                                            .child(
                                                div()
                                                    .w(px(12.0))
                                                    .text_xs()
                                                    .text_color(rgb(0xa6adc8))
                                                    .child(chevron),
                                            )
                                            .child(
                                                div()
                                                    .w(px(26.0))
                                                    .text_xs()
                                                    .font_weight(gpui::FontWeight::BOLD)
                                                    .text_color(kind_color)
                                                    .child(kind_tag),
                                            )
                                            .child(
                                                div()
                                                    .text_sm()
                                                    .text_color(if is_selected {
                                                        rgb(0x89b4fa)
                                                    } else {
                                                        rgb(0xcdd6f4)
                                                    })
                                                    .child(row.label),
                                            )
                                    })
                                    .collect()
                            }),
                        )
                        .size_full(),
                    ),
            )
            .into_any_element()
    }

    fn render_hello_tab(&self) -> AnyElement {
        div()
            .flex()
            .flex_col()
            .gap_5()
            .child(
                div()
                    .p_5()
                    .bg(rgb(0x313244))
                    .border_1()
                    .border_color(rgb(0x45475a))
                    .rounded_lg()
                    .shadow_md()
                    .flex()
                    .flex_col()
                    .gap_2()
                    .child(
                        div()
                            .text_2xl()
                            .font_weight(gpui::FontWeight::BOLD)
                            .text_color(rgb(0xcdd6f4))
                            .child("Hello, GPUI!"),
                    )
                    .child(
                        div()
                            .text_sm()
                            .text_color(rgb(0xa6adc8))
                            .child("No Virtual DOM or hooks: Render returns a fresh tree of div() elements every time cx.notify() fires."),
                    ),
            )
            .child(
                div()
                    .flex()
                    .gap_3()
                    .child(swatch("Red", gpui::red().into()))
                    .child(swatch("Green", gpui::green().into()))
                    .child(swatch("Blue", gpui::blue().into()))
                    .child(swatch("Yellow", gpui::yellow().into())),
            )
            .child(
                div()
                    .grid()
                    .grid_cols(2)
                    .gap_3()
                    .child(concept_card("Application & Window", "gpui_platform::application() starts the OS event loop and opens GPU-backed windows."))
                    .child(concept_card("Entities & Context", "Views live as Entity<T>. Context<Self> lets callbacks mutate state and call cx.notify().")),
            )
            .into_any_element()
    }

    fn render_counter_tab(&self, cx: &mut Context<Self>) -> AnyElement {
        div()
            .flex_1()
            .flex()
            .flex_col()
            .justify_center()
            .items_center()
            .gap_5()
            .child(
                div()
                    .px_8()
                    .py_5()
                    .rounded_xl()
                    .bg(rgb(0x313244))
                    .border_1()
                    .border_color(rgb(0x45475a))
                    .text_3xl()
                    .font_weight(gpui::FontWeight::BOLD)
                    .text_color(rgb(0x89b4fa))
                    .child(format!("Count: {}", self.count)),
            )
            .child(
                div()
                    .flex()
                    .gap_3()
                    .child(action_button("dec", "− Decrement", cx.listener(|this, _, _, cx| {
                        this.count -= 1;
                        cx.notify();
                    })))
                    .child(action_button("inc", "+ Increment", cx.listener(|this, _, _, cx| {
                        this.count += 1;
                        cx.notify();
                    })))
                    .child(action_button("reset", "Reset", cx.listener(|this, _, _, cx| {
                        this.count = 0;
                        cx.notify();
                    }))),
            )
            .into_any_element()
    }

    fn render_list_tab(&self, cx: &mut Context<Self>) -> AnyElement {
        let selected_label = match self.selected_row {
            Some(ix) => format!("Selected row: #{}", ix + 1),
            None => "Click any row to select it".to_string(),
        };

        div()
            .flex_1()
            .flex()
            .flex_col()
            .gap_3()
            .child(
                div()
                    .px_3()
                    .py_2()
                    .rounded_md()
                    .bg(rgb(0x313244))
                    .text_sm()
                    .text_color(rgb(0x89b4fa))
                    .child(selected_label),
            )
            .child(
                div()
                    .flex_1()
                    .rounded_lg()
                    .border_1()
                    .border_color(rgb(0x313244))
                    .bg(rgb(0x181825))
                    .overflow_hidden()
                    .child(
                        uniform_list(
                            "playground-list",
                            10_000,
                            cx.processor(|this, range: std::ops::Range<usize>, _window, cx| {
                                let selected = this.selected_row;
                                range
                                    .map(|ix| {
                                        let is_selected = selected == Some(ix);
                                        div()
                                            .id(ix)
                                            .px_3()
                                            .py_2()
                                            .cursor_pointer()
                                            .text_sm()
                                            .bg(if is_selected {
                                                rgb(0x45475a)
                                            } else if ix % 2 == 0 {
                                                rgb(0x181825)
                                            } else {
                                                rgb(0x1e1e2e)
                                            })
                                            .text_color(if is_selected {
                                                rgb(0x89b4fa)
                                            } else {
                                                rgb(0xcdd6f4)
                                            })
                                            .hover(|s| s.bg(rgb(0x313244)))
                                            .on_click(cx.listener(move |this, _, _, cx| {
                                                this.selected_row = Some(ix);
                                                cx.notify();
                                            }))
                                            .child(format!("Virtualized Row #{} of 10,000", ix + 1))
                                    })
                                    .collect()
                            }),
                        )
                        .h_full(),
                    ),
            )
            .into_any_element()
    }

    fn render_canvas_tab(&self, cx: &mut Context<Self>) -> AnyElement {
        let strokes = self.strokes.clone();

        div()
            .flex_1()
            .flex()
            .flex_col()
            .gap_3()
            .child(
                div()
                    .flex()
                    .justify_between()
                    .items_center()
                    .child(
                        div()
                            .text_sm()
                            .text_color(rgb(0xa6adc8))
                            .child(format!("Drag below to draw ({} strokes)", strokes.len())),
                    )
                    .child(action_button("clear-canvas", "Clear", cx.listener(|this, _, _, cx| {
                        this.strokes.clear();
                        cx.notify();
                    }))),
            )
            .child(
                div()
                    .flex_1()
                    .rounded_lg()
                    .border_1()
                    .border_color(rgb(0x45475a))
                    .bg(rgb(0x181825))
                    .overflow_hidden()
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|this, ev: &MouseDownEvent, _, cx| {
                            this.drawing = true;
                            this.strokes.push(vec![ev.position]);
                            cx.notify();
                        }),
                    )
                    .on_mouse_move(cx.listener(|this, ev: &MouseMoveEvent, _, cx| {
                        if this.drawing
                            && let Some(stroke) = this.strokes.last_mut()
                        {
                            stroke.push(ev.position);
                            cx.notify();
                        }
                    }))
                    .on_mouse_up(
                        MouseButton::Left,
                        cx.listener(|this, _, _, _| {
                            this.drawing = false;
                        }),
                    )
                    .child(
                        canvas(
                            move |_, _, _| {},
                            move |_, _, window, _| {
                                for points in strokes {
                                    if points.len() < 2 {
                                        continue;
                                    }
                                    let mut builder = PathBuilder::stroke(px(2.5));
                                    for (i, pt) in points.into_iter().enumerate() {
                                        if i == 0 {
                                            builder.move_to(pt);
                                        } else {
                                            builder.line_to(pt);
                                        }
                                    }
                                    if let Ok(path) = builder.build() {
                                        window.paint_path(path, rgb(0x89b4fa));
                                    }
                                }
                            },
                        )
                        .size_full(),
                    ),
            )
            .into_any_element()
    }
}

impl Render for Playground {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let body = match self.active_tab {
            Tab::Tree => self.render_tree_tab(cx),
            Tab::Hello => self.render_hello_tab(),
            Tab::Counter => self.render_counter_tab(cx),
            Tab::List => self.render_list_tab(cx),
            Tab::Canvas => self.render_canvas_tab(cx),
        };

        div()
            .size_full()
            .flex()
            .bg(rgb(0x1e1e2e))
            .text_color(rgb(0xcdd6f4))
            .child(self.render_sidebar(cx))
            .child(
                div()
                    .flex_1()
                    .h_full()
                    .p_6()
                    .flex()
                    .flex_col()
                    .gap_4()
                    .child(
                        div()
                            .pb_3()
                            .border_b_1()
                            .border_color(rgb(0x313244))
                            .flex()
                            .flex_col()
                            .gap_1()
                            .child(
                                div()
                                    .text_xl()
                                    .font_weight(gpui::FontWeight::SEMIBOLD)
                                    .child(self.active_tab.label()),
                            )
                            .child(
                                div()
                                    .text_sm()
                                    .text_color(rgb(0xa6adc8))
                                    .child(self.active_tab.summary()),
                            ),
                    )
                    .child(body),
            )
    }
}

fn sample_demo_tree() -> Vec<DemoTreeNode> {
    vec![DemoTreeNode {
        id: 1,
        label: "gpui-app",
        is_folder: true,
        children: vec![
            DemoTreeNode {
                id: 2,
                label: "src",
                is_folder: true,
                children: vec![
                    DemoTreeNode {
                        id: 3,
                        label: "main.rs",
                        is_folder: false,
                        children: vec![],
                    },
                    DemoTreeNode {
                        id: 4,
                        label: "tree_view.rs",
                        is_folder: false,
                        children: vec![],
                    },
                    DemoTreeNode {
                        id: 5,
                        label: "components",
                        is_folder: true,
                        children: vec![
                            DemoTreeNode {
                                id: 6,
                                label: "button.rs",
                                is_folder: false,
                                children: vec![],
                            },
                            DemoTreeNode {
                                id: 7,
                                label: "panel.rs",
                                is_folder: false,
                                children: vec![],
                            },
                        ],
                    },
                ],
            },
            DemoTreeNode {
                id: 8,
                label: "examples",
                is_folder: true,
                children: vec![
                    DemoTreeNode {
                        id: 9,
                        label: "tree_view.rs",
                        is_folder: false,
                        children: vec![],
                    },
                    DemoTreeNode {
                        id: 10,
                        label: "nested_tree.rs",
                        is_folder: false,
                        children: vec![],
                    },
                ],
            },
        ],
    }]
}

fn swatch(name: &'static str, color: Hsla) -> impl IntoElement {
    div()
        .flex_1()
        .p_3()
        .rounded_md()
        .bg(color)
        .border_1()
        .border_dashed()
        .border_color(gpui::white())
        .text_sm()
        .font_weight(gpui::FontWeight::SEMIBOLD)
        .text_color(gpui::white())
        .child(name)
}

fn concept_card(title: &'static str, body: &'static str) -> impl IntoElement {
    div()
        .p_4()
        .rounded_lg()
        .bg(rgb(0x181825))
        .border_1()
        .border_color(rgb(0x313244))
        .flex()
        .flex_col()
        .gap_1()
        .child(
            div()
                .text_sm()
                .font_weight(gpui::FontWeight::SEMIBOLD)
                .text_color(rgb(0x89b4fa))
                .child(title),
        )
        .child(div().text_xs().text_color(rgb(0xa6adc8)).child(body))
}

fn action_button(
    id: impl Into<SharedString>,
    label: &'static str,
    on_click: impl Fn(&gpui::ClickEvent, &mut Window, &mut App) + 'static,
) -> impl IntoElement {
    div()
        .id(id.into())
        .px_4()
        .py_2()
        .rounded_md()
        .bg(rgb(0x313244))
        .border_1()
        .border_color(rgb(0x45475a))
        .text_sm()
        .text_color(rgb(0xcdd6f4))
        .cursor_pointer()
        .hover(|s| s.bg(rgb(0x45475a)))
        .active(|s| s.opacity(0.8))
        .on_click(on_click)
        .child(label)
}

fn main() {
    application()
        .with_quit_mode(QuitMode::LastWindowClosed)
        .run(|cx: &mut App| {
            let bounds = Bounds::centered(None, size(px(900.0), px(600.0)), cx);
            cx.open_window(
                WindowOptions {
                    window_bounds: Some(WindowBounds::Windowed(bounds)),
                    ..Default::default()
                },
                |_, cx| cx.new(|_| Playground::new()),
            )
            .detach_and_log_err(cx);
            cx.activate(true);
        });
}

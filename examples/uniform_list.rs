//! Virtualized scrolling list rendering only the visible rows out of 1,000 items.
//! Run with: `cargo run --example uniform_list`

use gpui::{
    App, Bounds, Context, QuitMode, Window, WindowBounds, WindowOptions, div, prelude::*, px,
    rgb, size, uniform_list,
};
use gpui_platform::application;

struct UniformListExample {
    selected: Option<usize>,
}

impl Render for UniformListExample {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let banner = match self.selected {
            Some(ix) => format!("Selected item #{}", ix + 1),
            None => "Click any row in this 1,000-item virtualized list".to_string(),
        };

        div()
            .size_full()
            .flex()
            .flex_col()
            .bg(rgb(0x1e1e2e))
            .text_color(rgb(0xcdd6f4))
            .child(
                div()
                    .px_3()
                    .py_2()
                    .bg(rgb(0x181825))
                    .border_b_1()
                    .border_color(rgb(0x313244))
                    .text_sm()
                    .text_color(rgb(0x89b4fa))
                    .child(banner),
            )
            .child(
                div().flex_1().child(
                    uniform_list(
                        "entries",
                        1_000,
                        cx.processor(|this, range: std::ops::Range<usize>, _window, cx| {
                            let selected = this.selected;
                            range
                                .map(|ix| {
                                    let is_selected = selected == Some(ix);
                                    div()
                                        .id(ix)
                                        .px_3()
                                        .py_1p5()
                                        .cursor_pointer()
                                        .bg(if is_selected {
                                            rgb(0x45475a)
                                        } else if ix % 2 == 0 {
                                            rgb(0x1e1e2e)
                                        } else {
                                            rgb(0x181825)
                                        })
                                        .hover(|s| s.bg(rgb(0x313244)))
                                        .on_click(cx.listener(move |this, _, _, cx| {
                                            this.selected = Some(ix);
                                            cx.notify();
                                        }))
                                        .child(format!("Item #{}", ix + 1))
                                })
                                .collect()
                        }),
                    )
                    .h_full(),
                ),
            )
    }
}

fn main() {
    application()
        .with_quit_mode(QuitMode::LastWindowClosed)
        .run(|cx: &mut App| {
            let bounds = Bounds::centered(None, size(px(360.0), px(420.0)), cx);
            cx.open_window(
                WindowOptions {
                    window_bounds: Some(WindowBounds::Windowed(bounds)),
                    ..Default::default()
                },
                |_, cx| cx.new(|_| UniformListExample { selected: None }),
            )
            .detach_and_log_err(cx);
            cx.activate(true);
        });
}

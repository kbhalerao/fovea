//! Responsive Holy Grail layout using CSS Grid + container_query().
//! Resize the window narrower than 450px to watch it collapse into a column.
//! Run with: `cargo run --example grid_layout`

use gpui::{
    App, Bounds, Context, Hsla, QuitMode, Window, WindowBounds, WindowOptions, container_query,
    div, prelude::*, px, rgb, size,
};
use gpui_platform::application;

struct HolyGrailExample;

impl Render for HolyGrailExample {
    fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        container_query(|container_size, _window, _cx| {
            let block = |color: Hsla| {
                div()
                    .size_full()
                    .p_2()
                    .bg(color)
                    .border_1()
                    .border_dashed()
                    .rounded_md()
                    .border_color(gpui::white())
                    .flex()
                    .items_center()
                    .justify_center()
            };

            let header = block(gpui::white())
                .text_color(gpui::black())
                .child(format!("Header — width {:.0}px", f32::from(container_size.width)));
            let sidebar = block(gpui::red())
                .text_color(gpui::white())
                .child("Table of contents");
            let content = block(gpui::green())
                .text_color(gpui::black())
                .child("Content");
            let aside = block(gpui::blue())
                .text_color(gpui::white())
                .child("Aside");
            let footer = block(gpui::black())
                .text_color(gpui::white())
                .child("Footer");

            let container = div().p_2().gap_2().bg(rgb(0x505050)).size_full();

            if container_size.width < px(450.0) {
                container
                    .flex()
                    .flex_col()
                    .child(header.h_12().flex_none())
                    .child(sidebar.h_16().flex_none())
                    .child(content.flex_1())
                    .child(aside.h_16().flex_none())
                    .child(footer.h_12().flex_none())
            } else {
                container
                    .grid()
                    .grid_cols(5)
                    .grid_rows(5)
                    .child(header.row_span(1).col_span_full())
                    .child(sidebar.col_span(1).row_span(3))
                    .child(content.col_span(3).row_span(3))
                    .child(aside.col_span(1).row_span(3))
                    .child(footer.row_span(1).col_span_full())
            }
        })
    }
}

fn main() {
    application()
        .with_quit_mode(QuitMode::LastWindowClosed)
        .run(|cx: &mut App| {
            let bounds = Bounds::centered(None, size(px(640.0), px(480.0)), cx);
            cx.open_window(
                WindowOptions {
                    window_bounds: Some(WindowBounds::Windowed(bounds)),
                    ..Default::default()
                },
                |_, cx| cx.new(|_| HolyGrailExample),
            )
            .detach_and_log_err(cx);
            cx.activate(true);
        });
}

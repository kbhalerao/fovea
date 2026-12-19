//! Custom immediate-mode vector drawing with canvas(), PathBuilder, and mouse events.
//! Run with: `cargo run --example painting`

use gpui::{
    App, Background, Bounds, Context, MouseButton, MouseDownEvent, MouseMoveEvent, Path,
    PathBuilder, Pixels, Point, QuitMode, Render, Window, WindowBounds, WindowOptions, canvas, div,
    linear_color_stop, linear_gradient, point, prelude::*, px, rgb, size,
};
use gpui_platform::application;

struct PaintingExample {
    presets: Vec<(Path, Background)>,
    strokes: Vec<Vec<Point<Pixels>>>,
    dashed: bool,
    drawing: bool,
}

impl PaintingExample {
    fn new() -> Self {
        let mut presets = Vec::new();

        // Gradient polygon
        let mut builder = PathBuilder::fill();
        builder.move_to(point(px(40.0), px(80.0)));
        builder.line_to(point(px(160.0), px(50.0)));
        builder.line_to(point(px(180.0), px(150.0)));
        builder.line_to(point(px(40.0), px(150.0)));
        builder.close();
        if let Ok(path) = builder.build() {
            presets.push((
                path,
                linear_gradient(
                    135.0,
                    linear_color_stop(gpui::blue(), 0.0),
                    linear_color_stop(gpui::red(), 1.0),
                ),
            ));
        }

        // Translucent overlapping squares
        for (x, color) in [
            (220.0, rgb(0xff5555).alpha(0.6)),
            (270.0, rgb(0x50fa7b).alpha(0.6)),
            (320.0, rgb(0x8be9fd).alpha(0.6)),
        ] {
            let mut b = PathBuilder::fill();
            b.move_to(point(px(x), px(60.0)));
            b.line_to(point(px(x + 80.0), px(60.0)));
            b.line_to(point(px(x + 80.0), px(140.0)));
            b.line_to(point(px(x), px(140.0)));
            b.close();
            if let Ok(path) = b.build() {
                presets.push((path, color.into()));
            }
        }

        // Sine wave stroke
        let mut wave = PathBuilder::stroke(px(2.5));
        wave.move_to(point(px(40.0), px(220.0)));
        for i in 1..60 {
            let x = 40.0 + i as f32 * 8.0;
            let y = 220.0 + (i as f32 * 0.35).sin() * 28.0;
            wave.line_to(point(px(x), px(y)));
        }
        if let Ok(path) = wave.build() {
            presets.push((path, gpui::green().into()));
        }

        Self {
            presets,
            strokes: Vec::new(),
            dashed: false,
            drawing: false,
        }
    }
}

fn toolbar_button(
    id: &'static str,
    label: &'static str,
    on_click: impl Fn(&gpui::ClickEvent, &mut Window, &mut App) + 'static,
) -> impl IntoElement {
    div()
        .id(id)
        .px_3()
        .py_1()
        .bg(gpui::black())
        .text_color(gpui::white())
        .text_sm()
        .rounded_sm()
        .cursor_pointer()
        .active(|s| s.opacity(0.8))
        .on_click(on_click)
        .child(label)
}

impl Render for PaintingExample {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let presets = self.presets.clone();
        let strokes = self.strokes.clone();
        let dashed = self.dashed;

        div()
            .bg(gpui::white())
            .text_color(gpui::black())
            .size_full()
            .p_4()
            .flex()
            .flex_col()
            .gap_3()
            .child(
                div()
                    .flex()
                    .justify_between()
                    .items_center()
                    .child("Drag anywhere below to paint freehand strokes")
                    .child(
                        div()
                            .flex()
                            .gap_2()
                            .child(toolbar_button(
                                "toggle-dash",
                                if dashed { "Solid" } else { "Dashed" },
                                cx.listener(|this, _, _, cx| {
                                    this.dashed = !this.dashed;
                                    cx.notify();
                                }),
                            ))
                            .child(toolbar_button(
                                "clear",
                                "Clear",
                                cx.listener(|this, _, _, cx| {
                                    this.strokes.clear();
                                    cx.notify();
                                }),
                            )),
                    ),
            )
            .child(
                div()
                    .flex_1()
                    .border_1()
                    .border_color(rgb(0xd0d0d0))
                    .rounded_md()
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
                                for (path, background) in presets {
                                    window.paint_path(path, background);
                                }
                                for points in strokes {
                                    if points.len() < 2 {
                                        continue;
                                    }
                                    let mut builder = PathBuilder::stroke(px(2.0));
                                    if dashed {
                                        builder = builder.dash_array(&[px(6.0), px(4.0)]);
                                    }
                                    for (i, pt) in points.into_iter().enumerate() {
                                        if i == 0 {
                                            builder.move_to(pt);
                                        } else {
                                            builder.line_to(pt);
                                        }
                                    }
                                    if let Ok(path) = builder.build() {
                                        window.paint_path(path, gpui::black());
                                    }
                                }
                            },
                        )
                        .size_full(),
                    ),
            )
    }
}

fn main() {
    application()
        .with_quit_mode(QuitMode::LastWindowClosed)
        .run(|cx: &mut App| {
            let bounds = Bounds::centered(None, size(px(640.0), px(460.0)), cx);
            cx.open_window(
                WindowOptions {
                    window_bounds: Some(WindowBounds::Windowed(bounds)),
                    ..Default::default()
                },
                |_, cx| cx.new(|_| PaintingExample::new()),
            )
            .detach_and_log_err(cx);
            cx.activate(true);
        });
}

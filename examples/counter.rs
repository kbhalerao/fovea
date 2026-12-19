//! Interactive counter demonstrating entities, focus, actions, and keybindings.
//! Run with: `cargo run --example counter`

use gpui::{
    App, Bounds, Context, FocusHandle, Focusable, KeyBinding, QuitMode, Render, Window,
    WindowBounds, WindowOptions, actions, div, prelude::*, px, rgb, size,
};
use gpui_platform::application;

actions!(counter, [Increment, Decrement, Reset]);

struct Counter {
    count: i32,
    focus_handle: FocusHandle,
}

impl Counter {
    fn new(cx: &mut Context<Self>) -> Self {
        Self {
            count: 0,
            focus_handle: cx.focus_handle(),
        }
    }

    fn increment(&mut self, _: &Increment, _window: &mut Window, cx: &mut Context<Self>) {
        self.count += 1;
        cx.notify();
    }

    fn decrement(&mut self, _: &Decrement, _window: &mut Window, cx: &mut Context<Self>) {
        self.count -= 1;
        cx.notify();
    }

    fn reset(&mut self, _: &Reset, _window: &mut Window, cx: &mut Context<Self>) {
        self.count = 0;
        cx.notify();
    }
}

impl Focusable for Counter {
    fn focus_handle(&self, _cx: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

fn button(
    id: &'static str,
    label: &'static str,
    on_click: impl Fn(&gpui::ClickEvent, &mut Window, &mut App) + 'static,
) -> impl IntoElement {
    div()
        .id(id)
        .px_4()
        .py_2()
        .bg(rgb(0x313244))
        .hover(|s| s.bg(rgb(0x45475a)))
        .active(|s| s.opacity(0.8))
        .rounded_md()
        .cursor_pointer()
        .text_color(rgb(0xcdd6f4))
        .on_click(on_click)
        .child(label)
}

impl Render for Counter {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .id("counter")
            .key_context("Counter")
            .track_focus(&self.focus_handle)
            .on_action(cx.listener(Self::increment))
            .on_action(cx.listener(Self::decrement))
            .on_action(cx.listener(Self::reset))
            .flex()
            .flex_col()
            .gap_4()
            .bg(rgb(0x1e1e2e))
            .size_full()
            .justify_center()
            .items_center()
            .child(
                div()
                    .text_3xl()
                    .text_color(rgb(0xcdd6f4))
                    .child(self.count.to_string()),
            )
            .child(
                div()
                    .flex()
                    .gap_2()
                    .child(button("decrement", "−", cx.listener(|this, _, window, cx| {
                        this.decrement(&Decrement, window, cx);
                    })))
                    .child(button("increment", "+", cx.listener(|this, _, window, cx| {
                        this.increment(&Increment, window, cx);
                    })))
                    .child(button("reset", "Reset", cx.listener(|this, _, window, cx| {
                        this.reset(&Reset, window, cx);
                    }))),
            )
            .child(
                div()
                    .text_xs()
                    .text_color(rgb(0xa6adc8))
                    .child("Keys: Up (+)  •  Down (−)  •  R (Reset)"),
            )
    }
}

fn main() {
    application()
        .with_quit_mode(QuitMode::LastWindowClosed)
        .run(|cx: &mut App| {
            cx.bind_keys([
                KeyBinding::new("up", Increment, Some("Counter")),
                KeyBinding::new("down", Decrement, Some("Counter")),
                KeyBinding::new("r", Reset, Some("Counter")),
            ]);

            let bounds = Bounds::centered(None, size(px(360.0), px(240.0)), cx);
            cx.open_window(
                WindowOptions {
                    window_bounds: Some(WindowBounds::Windowed(bounds)),
                    ..Default::default()
                },
                |window, cx| {
                    let view = cx.new(Counter::new);
                    view.focus_handle(cx).focus(window, cx);
                    view
                },
            )
            .detach_and_log_err(cx);
            cx.activate(true);
        });
}

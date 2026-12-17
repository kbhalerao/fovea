use gpui::{
    App, Context, CursorStyle, Hsla, MouseButton, MouseDownEvent, SharedString, Window, div,
    prelude::*, px, rgb,
};

use crate::{
    app::FoveaApp,
    carousel::ResizeEdge,
};

pub(crate) fn resize_strip(
    id: &'static str,
    cursor_style: CursorStyle,
    edge: ResizeEdge,
    cx: &mut Context<FoveaApp>,
) -> impl IntoElement {
    let base = div().id(id).absolute().cursor(cursor_style).on_mouse_down(
        MouseButton::Left,
        cx.listener(move |this, ev: &MouseDownEvent, _, cx| {
            this.resize_drag = Some((edge, ev.position, this.panel_w, this.panel_h));
            cx.stop_propagation();
        }),
    );

    match edge {
        ResizeEdge::Left => base.left_0().top_3().bottom_3().w(px(7.0)),
        ResizeEdge::Right => base.right_0().top_3().bottom_3().w(px(7.0)),
        ResizeEdge::Top => base.top_0().left_3().right_3().h(px(7.0)),
        ResizeEdge::Bottom => base.bottom_0().left_3().right_3().h(px(7.0)),
        ResizeEdge::BottomRight | ResizeEdge::BottomLeft => base,
    }
}

pub(crate) fn corner_grip(
    id: &'static str,
    cursor_style: CursorStyle,
    edge: ResizeEdge,
    cx: &mut Context<FoveaApp>,
) -> impl IntoElement {
    let base = div()
        .id(id)
        .absolute()
        .bottom_0()
        .size(px(14.0))
        .cursor(cursor_style)
        .flex()
        .items_end()
        .justify_end()
        .p_1()
        .on_mouse_down(
            MouseButton::Left,
            cx.listener(move |this, ev: &MouseDownEvent, _, cx| {
                this.resize_drag = Some((edge, ev.position, this.panel_w, this.panel_h));
                cx.stop_propagation();
            }),
        )
        .child(div().size_1p5().rounded_xs().bg(rgb(0x45475a)));

    match edge {
        ResizeEdge::BottomRight => base.right_0(),
        ResizeEdge::BottomLeft => base.left_0(),
        _ => base,
    }
}

pub(crate) fn lineage_btn(
    label: String,
    target_addr: String,
    accent: Hsla,
    font_px: f32,
    cx: &mut Context<FoveaApp>,
) -> impl IntoElement {
    div()
        .id(SharedString::from(format!("hlineage-{target_addr}")))
        .px_2()
        .py_0p5()
        .rounded_sm()
        .bg(rgb(0x1f2536))
        .border_1()
        .border_color(accent.alpha(0.45))
        .text_size(px(font_px))
        .text_color(accent)
        .cursor_pointer()
        .hover(|s| s.bg(rgb(0x2a3147)))
        .on_click(cx.listener(move |this, _, _, cx| {
            this.focus_session(target_addr.clone(), cx);
        }))
        .child(label)
}

pub(crate) fn cockpit_btn(
    id: &'static str,
    label: impl Into<SharedString>,
    primary: bool,
    font_px: f32,
    on_click: impl Fn(&gpui::ClickEvent, &mut Window, &mut App) + 'static,
) -> impl IntoElement {
    div()
        .id(id)
        .px_3()
        .py_1p5()
        .rounded_md()
        .cursor_pointer()
        .text_size(px(font_px))
        .font_weight(if primary {
            gpui::FontWeight::SEMIBOLD
        } else {
            gpui::FontWeight::NORMAL
        })
        .bg(if primary {
            rgb(0x89b4fa)
        } else {
            rgb(0x242938)
        })
        .text_color(if primary {
            rgb(0x0b0e14)
        } else {
            rgb(0xcdd6f4)
        })
        .hover(|s| {
            s.bg(if primary {
                rgb(0xb4befe)
            } else {
                rgb(0x31374a)
            })
        })
        .on_click(on_click)
        .child(label.into())
}

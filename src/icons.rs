use std::sync::{Arc, OnceLock};

use gpui::{AnyElement, FontWeight, Hsla, Image, ImageFormat, div, img, prelude::*, px, rgb};

use crate::carousel::CarouselNode;

static CLAUDE_SVG: &[u8] = include_bytes!("../assets/icons/claude.svg");
static ANTIGRAVITY_SVG: &[u8] = include_bytes!("../assets/icons/antigravity.svg");

static CLAUDE_IMAGE: OnceLock<Arc<Image>> = OnceLock::new();
static ANTIGRAVITY_IMAGE: OnceLock<Arc<Image>> = OnceLock::new();

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum AgentIcon {
    Claude,
    Antigravity,
}

impl AgentIcon {
    pub(crate) fn from_agent(agent: &str) -> Option<Self> {
        let lower = agent.to_ascii_lowercase();
        if lower.contains("claude") {
            Some(Self::Claude)
        } else if lower.contains("antigravity") || lower.contains("agy") {
            Some(Self::Antigravity)
        } else {
            None
        }
    }

    pub(crate) fn svg_bytes(self) -> &'static [u8] {
        match self {
            Self::Claude => CLAUDE_SVG,
            Self::Antigravity => ANTIGRAVITY_SVG,
        }
    }

    pub(crate) fn image(self) -> Arc<Image> {
        let slot = match self {
            Self::Claude => &CLAUDE_IMAGE,
            Self::Antigravity => &ANTIGRAVITY_IMAGE,
        };
        Arc::clone(
            slot.get_or_init(|| {
                Arc::new(Image::from_bytes(
                    ImageFormat::Svg,
                    self.svg_bytes().to_vec(),
                ))
            }),
        )
    }
}

pub(crate) fn render_node_badge(node: &CarouselNode, icon_px: f32) -> AnyElement {
    let (kind_tag, kind_col) = node.kind_badge();
    if !node.is_chrome()
        && let Some(icon) = AgentIcon::from_agent(node.agent.as_ref())
    {
        return div()
            .p(px(2.0))
            .rounded_sm()
            .bg(rgb(0x1c1d21))
            .border_1()
            .border_color(Hsla::from(kind_col).alpha(0.45))
            .flex()
            .items_center()
            .justify_center()
            .flex_shrink_0()
            .child(img(icon.image()).size(px(icon_px)))
            .into_any_element();
    }

    let badge = div()
        .rounded_sm()
        .bg(rgb(0x1c2130))
        .border_1()
        .border_color(kind_col)
        .text_xs()
        .font_weight(FontWeight::BOLD)
        .text_color(kind_col)
        .flex_shrink_0();
    let badge = if icon_px >= 16.0 {
        badge.px_1p5().py_0p5()
    } else {
        badge.px_1()
    };
    badge.child(kind_tag).into_any_element()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn from_agent_resolves_claude_and_antigravity_only() {
        assert_eq!(AgentIcon::from_agent("claude"), Some(AgentIcon::Claude));
        assert_eq!(AgentIcon::from_agent("claude-code"), Some(AgentIcon::Claude));
        assert_eq!(AgentIcon::from_agent("CLAUDE"), Some(AgentIcon::Claude));

        assert_eq!(
            AgentIcon::from_agent("antigravity"),
            Some(AgentIcon::Antigravity)
        );
        assert_eq!(AgentIcon::from_agent("agy"), Some(AgentIcon::Antigravity));
        assert_eq!(AgentIcon::from_agent("AGY"), Some(AgentIcon::Antigravity));

        assert_eq!(AgentIcon::from_agent("bash"), None);
        assert_eq!(AgentIcon::from_agent("zsh"), None);
        assert_eq!(AgentIcon::from_agent("codex"), None);
    }

    #[test]
    fn embedded_svgs_are_valid_and_scaled_for_hidpi() {
        for icon in [AgentIcon::Claude, AgentIcon::Antigravity] {
            let s = std::str::from_utf8(icon.svg_bytes()).expect("valid utf-8 svg");
            assert!(s.starts_with("<svg"), "expected <svg prefix");
            assert!(s.ends_with("</svg>"), "expected </svg> suffix");
            assert!(s.contains("width=\"64\""), "expected 64px width");
            assert!(s.contains("height=\"64\""), "expected 64px height");
            assert!(s.contains("viewBox=\"0 0 24 24\""), "expected 0..24 viewBox");
        }
    }

    #[test]
    fn image_returns_cached_svg_arc() {
        for icon in [AgentIcon::Claude, AgentIcon::Antigravity] {
            let a = icon.image();
            let b = icon.image();
            assert_eq!(a.format(), ImageFormat::Svg);
            assert!(!a.bytes().is_empty());
            assert!(Arc::ptr_eq(&a, &b));
        }
    }
}

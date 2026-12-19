use std::sync::{Arc, OnceLock};

use gpui::{AnyElement, FontWeight, Hsla, Image, ImageFormat, div, img, prelude::*, px, rgb};

use crate::carousel::CarouselNode;

static CLAUDE_SVG: &[u8] = include_bytes!("../assets/icons/claude.svg");
static ANTIGRAVITY_SVG: &[u8] = include_bytes!("../assets/icons/antigravity.svg");
static CHROME_SVG: &[u8] = include_bytes!("../assets/icons/chrome.svg");
static BACKDROP_JPG: &[u8] = include_bytes!("../assets/backdrop.jpg");

static CLAUDE_IMAGE: OnceLock<Arc<Image>> = OnceLock::new();
static ANTIGRAVITY_IMAGE: OnceLock<Arc<Image>> = OnceLock::new();
static CHROME_IMAGE: OnceLock<Arc<Image>> = OnceLock::new();
static BACKDROP_IMAGE: OnceLock<Arc<Image>> = OnceLock::new();

pub(crate) fn backdrop_image() -> Arc<Image> {
    Arc::clone(BACKDROP_IMAGE.get_or_init(|| {
        if let Some(home) = std::env::var_os("HOME") {
            let dir = std::path::PathBuf::from(home).join(".config/fovea");
            for (ext, fmt) in [
                ("png", ImageFormat::Png),
                ("jpg", ImageFormat::Jpeg),
                ("jpeg", ImageFormat::Jpeg),
                ("webp", ImageFormat::Webp),
            ] {
                let candidate = dir.join(format!("backdrop.{ext}"));
                if let Ok(bytes) = std::fs::read(&candidate)
                    && !bytes.is_empty()
                {
                    return Arc::new(Image::from_bytes(fmt, bytes));
                }
            }
        }
        Arc::new(Image::from_bytes(ImageFormat::Jpeg, BACKDROP_JPG.to_vec()))
    }))
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum AgentIcon {
    Claude,
    Antigravity,
    Chrome,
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
            Self::Chrome => CHROME_SVG,
        }
    }

    pub(crate) fn image(self) -> Arc<Image> {
        let slot = match self {
            Self::Claude => &CLAUDE_IMAGE,
            Self::Antigravity => &ANTIGRAVITY_IMAGE,
            Self::Chrome => &CHROME_IMAGE,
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
    let (_, kind_col) = node.kind_badge();
    let has_logo = node.is_chrome() || AgentIcon::from_agent(node.agent.as_ref()).is_some();
    let ring = Hsla::from(kind_col).alpha(if has_logo { 0.45 } else { 1.0 });
    render_node_badge_ringed(node, icon_px, ring)
}

/// The node's logo, or its kind as text, with `ring` as the border colour.
pub(crate) fn render_node_badge_ringed(node: &CarouselNode, icon_px: f32, ring: Hsla) -> AnyElement {
    let (kind_tag, kind_col) = node.kind_badge();
    let icon = if node.is_chrome() {
        Some(AgentIcon::Chrome)
    } else {
        AgentIcon::from_agent(node.agent.as_ref())
    };
    if let Some(icon) = icon {
        return div()
            .p(px(2.0))
            .rounded_sm()
            .bg(rgb(0x1c1d21))
            .border_1()
            .border_color(ring)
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
        .border_color(ring)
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

    #[test]
    fn embedded_backdrop_is_valid_jpeg_and_cached() {
        assert!(BACKDROP_JPG.len() > 10_000, "backdrop image appears truncated");
        assert!(
            BACKDROP_JPG.starts_with(&[0xFF, 0xD8, 0xFF]),
            "expected JPEG SOI marker"
        );
        let a = backdrop_image();
        let b = backdrop_image();
        assert!(!a.bytes().is_empty());
        assert!(Arc::ptr_eq(&a, &b));
    }
}

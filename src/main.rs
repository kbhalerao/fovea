mod actions;
mod app;
mod attention;
mod carousel;
mod chrome_bridge;
mod demo;
mod flow;
mod fonts;
mod herdr;
mod icons;
mod slash;
mod state;
mod vt;
mod widgets;

use gpui::{
    App, Bounds, Focusable, KeyBinding, QuitMode, WindowBackgroundAppearance, WindowBounds,
    WindowOptions, prelude::*, px, size,
};
use gpui_platform::application;

use crate::{actions::*, app::FoveaApp, state::BackgroundMode};

/// Reads `KEY=value` lines from `~/.config/fovea/env`. A variable already set in the shell wins.
fn load_env_file() {
    let Some(home) = std::env::var_os("HOME") else {
        return;
    };
    let Ok(text) = std::fs::read_to_string(std::path::Path::new(&home).join(".config/fovea/env")) else {
        return;
    };
    for (key, value) in parse_env(&text) {
        if std::env::var_os(&key).is_none() {
            // SAFETY: this runs first in `main`, before any other thread exists.
            unsafe { std::env::set_var(key, value) };
        }
    }
}

fn parse_env(text: &str) -> Vec<(String, String)> {
    text.lines()
        .map(str::trim)
        .filter(|l| !l.is_empty() && !l.starts_with('#'))
        .filter_map(|l| l.strip_prefix("export ").unwrap_or(l).split_once('='))
        .map(|(k, v)| (k.trim().to_string(), v.trim().trim_matches(['"', '\'']).to_string()))
        .filter(|(k, _)| !k.is_empty())
        .collect()
}

fn main() {
    load_env_file();
    application()
        .with_quit_mode(QuitMode::LastWindowClosed)
        .run(|cx: &mut App| {
            crate::fonts::register_bundled_fonts(cx);
            cx.bind_keys([
                KeyBinding::new("alt-n", DismissAndNext, Some("Fovea")),
                KeyBinding::new("alt-right", DismissAndNext, Some("Fovea")),
                KeyBinding::new("alt-p", RecallDismissed, Some("Fovea")),
                KeyBinding::new("alt-left", RecallDismissed, Some("Fovea")),
                KeyBinding::new("alt-o", ToggleOverview, Some("Fovea")),
                KeyBinding::new("alt-f", ToggleCurtain, Some("Fovea")),
                KeyBinding::new("alt-enter", ToggleCurtain, Some("Fovea")),
                KeyBinding::new("alt-c", ToggleShowTabs, Some("Fovea")),
                KeyBinding::new("alt-shift-x", CloseFocusedTab, Some("Fovea")),
                KeyBinding::new("alt-shift-n", NewTerminal, Some("Fovea")),
                KeyBinding::new("alt-shift-w", SimulateWaiting, Some("Fovea")),
                KeyBinding::new("alt-r", RefreshFleet, Some("Fovea")),
                KeyBinding::new("alt-escape", EscapeAction, Some("Fovea")),
                KeyBinding::new("alt-1", SelectRelated1, Some("Fovea")),
                KeyBinding::new("alt-2", SelectRelated2, Some("Fovea")),
                KeyBinding::new("alt-3", SelectRelated3, Some("Fovea")),
                KeyBinding::new("alt-4", SelectRelated4, Some("Fovea")),
                KeyBinding::new("alt-5", SelectRelated5, Some("Fovea")),
                KeyBinding::new("alt-6", SelectRelated6, Some("Fovea")),
                KeyBinding::new("alt-shift-1", SetDeepFocus, Some("Fovea")),
                KeyBinding::new("alt-shift-2", SetFlow, Some("Fovea")),
                KeyBinding::new("alt-shift-3", SetPollStack, Some("Fovea")),
                KeyBinding::new("alt--", ShrinkFovea, Some("Fovea")),
                KeyBinding::new("alt-=", ExpandFovea, Some("Fovea")),
                KeyBinding::new("alt-b", BringRelatedTab, Some("Fovea")),
                KeyBinding::new("alt-a", ToggleAutoBring, Some("Fovea")),
                KeyBinding::new("alt-t", ToggleTrm, Some("Fovea")),
                KeyBinding::new("alt-g", ToggleQuickFind, Some("Fovea")),
                KeyBinding::new("alt-i", TogglePinFocused, Some("Fovea")),
                KeyBinding::new("alt-shift-i", UnpinAll, Some("Fovea")),
                KeyBinding::new("alt-[", PrevPinned, Some("Fovea")),
                KeyBinding::new("alt-]", NextPinned, Some("Fovea")),
                KeyBinding::new("alt-d", ToggleDock, Some("Fovea")),
                KeyBinding::new("alt-,", ToggleSettings, Some("Fovea")),
            ]);

            let target_display = cx.primary_display().or_else(|| {
                let mut displays = cx.displays();
                displays.sort_by(|a, b| {
                    a.bounds()
                        .origin
                        .x
                        .partial_cmp(&b.bounds().origin.x)
                        .unwrap_or(std::cmp::Ordering::Equal)
                });
                displays.get(displays.len() / 2).cloned()
            });

            let (display_id, win_size) = if let Some(display) = target_display {
                let d_size = display.bounds().size;
                (
                    Some(display.id()),
                    size(d_size.width * 0.94, d_size.height * 0.92),
                )
            } else {
                (None, size(px(3456.0), px(1944.0)))
            };

            let initial_bg_mode = crate::state::load_persisted_state()
                .map(|s| s.background_mode)
                .unwrap_or(BackgroundMode::Image);

            let bounds = Bounds::centered(display_id, win_size, cx);
            cx.open_window(
                WindowOptions {
                    window_bounds: Some(WindowBounds::Windowed(bounds)),
                    display_id,
                    window_background: if initial_bg_mode == BackgroundMode::Transparent {
                        WindowBackgroundAppearance::Transparent
                    } else {
                        WindowBackgroundAppearance::Opaque
                    },
                    ..Default::default()
                },
                move |window, cx| {
                    let view = cx.new(|cx| FoveaApp::new(win_size, cx));
                    view.focus_handle(cx).focus(window, cx);
                    view
                },
            )
            .detach_and_log_err(cx);
            cx.activate(true);
        });
}

#[cfg(test)]
mod tests {
    #[test]
    fn env_file_takes_plain_quoted_and_exported_lines() {
        let got = super::parse_env("# note\n\nA=1\nexport B = \"two\"\nC='x=y'\n=bad\n");
        let want = [("A", "1"), ("B", "two"), ("C", "x=y")].map(|(k, v)| (k.to_string(), v.to_string()));
        assert_eq!(got, want);
    }
}

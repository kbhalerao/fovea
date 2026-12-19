use std::{borrow::Cow, sync::OnceLock};

use gpui::{App, Font, FontFallbacks, SharedString, TextRun, Window, font, px, rgb};

pub(crate) const CURATED_MONO_FONTS: [&str; 3] =
    ["JetBrains Mono", "IBM Plex Mono", "Ubuntu Sans Mono"];

const BUNDLED_FONT_BYTES: [&[u8]; 8] = [
    include_bytes!("../assets/fonts/JetBrainsMono-Regular.ttf"),
    include_bytes!("../assets/fonts/JetBrainsMono-Bold.ttf"),
    include_bytes!("../assets/fonts/JetBrainsMono-Italic.ttf"),
    include_bytes!("../assets/fonts/JetBrainsMono-BoldItalic.ttf"),
    include_bytes!("../assets/fonts/IBMPlexMono-Regular.ttf"),
    include_bytes!("../assets/fonts/IBMPlexMono-Bold.ttf"),
    include_bytes!("../assets/fonts/IBMPlexMono-Italic.ttf"),
    include_bytes!("../assets/fonts/IBMPlexMono-BoldItalic.ttf"),
];

pub(crate) fn register_bundled_fonts(cx: &mut App) {
    let fonts: Vec<Cow<'static, [u8]>> = BUNDLED_FONT_BYTES
        .iter()
        .map(|bytes| Cow::Borrowed(*bytes))
        .collect();
    if let Err(err) = cx.text_system().add_fonts(fonts) {
        eprintln!("fovea: failed to register bundled fonts: {err}");
    }
}

pub(crate) fn measure_mono_cell(window: &mut Window, base_font: &Font, font_size: f32) -> (f32, f32) {
    let sample_run = TextRun {
        len: 10,
        font: base_font.clone(),
        color: rgb(0xd4dae6).into(),
        background_color: None,
        underline: None,
        strikethrough: None,
    };
    let measured_w = (f32::from(
        window
            .text_system()
            .shape_line("mmmmmmmmmm".into(), px(font_size), &[sample_run], None)
            .width,
    ) / 10.0)
        .max(6.0);
    let font_id = window.text_system().resolve_font(base_font);
    let ascent = f32::from(window.text_system().ascent(font_id, px(font_size)));
    let descent = f32::from(window.text_system().descent(font_id, px(font_size)));
    let cell_h = (ascent + descent.abs()).ceil().max((font_size * 1.25).ceil());
    (measured_w, cell_h)
}

pub(crate) static INSTALLED_MONO_FONTS: OnceLock<Vec<String>> = OnceLock::new();

pub(crate) fn installed_mono_fonts(window: &Window) -> &'static [String] {
    INSTALLED_MONO_FONTS
        .get_or_init(|| {
            let available = window.text_system().all_font_names();
            let found: Vec<String> = CURATED_MONO_FONTS
                .iter()
                .filter(|cand| available.iter().any(|name| name == *cand))
                .map(|cand| (*cand).to_string())
                .collect();
            if found.is_empty() {
                vec!["JetBrains Mono".to_string()]
            } else {
                found
            }
        })
        .as_slice()
}

pub(crate) fn default_mono_font_family(window: &Window) -> SharedString {
    installed_mono_fonts(window)
        .first()
        .cloned()
        .unwrap_or_else(|| "JetBrains Mono".to_string())
        .into()
}

pub(crate) fn terminal_mono_font(family: SharedString) -> Font {
    let mut f = font(family.clone());
    let fallbacks: Vec<String> = ["DejaVu Sans Mono", "FreeMono", "DejaVu Sans", "Noto Color Emoji"]
        .into_iter()
        .filter(|fb| *fb != family.as_ref())
        .map(str::to_string)
        .collect();
    if !fallbacks.is_empty() {
        f.fallbacks = Some(FontFallbacks::from_fonts(fallbacks));
    }
    f
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn curated_fonts_list_contains_only_requested_three() {
        assert_eq!(
            CURATED_MONO_FONTS,
            ["JetBrains Mono", "IBM Plex Mono", "Ubuntu Sans Mono"]
        );
    }

    #[test]
    fn bundled_font_assets_are_valid_sfnt_binaries() {
        for bytes in BUNDLED_FONT_BYTES {
            assert!(bytes.len() > 10_000, "bundled font appears truncated");
            assert!(
                bytes.starts_with(&[0x00, 0x01, 0x00, 0x00]) || bytes.starts_with(b"OTTO"),
                "unexpected SFNT header in bundled font"
            );
        }
    }
}

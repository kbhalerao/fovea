use std::sync::OnceLock;

use gpui::{Font, FontFallbacks, SharedString, TextRun, Window, font, px, rgb};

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

pub(crate) const TERM_FONT_SIZE: f32 = 19.0;
pub(crate) static INSTALLED_MONO_FONTS: OnceLock<Vec<String>> = OnceLock::new();

pub(crate) fn installed_mono_fonts(window: &Window) -> &'static [String] {
    INSTALLED_MONO_FONTS
        .get_or_init(|| {
            const PREFERRED: [&str; 9] = [
                "JetBrains Mono",
                "Ubuntu Sans Mono",
                "Aptos Mono",
                "Noto Sans Mono",
                "Ubuntu Mono",
                "Liberation Mono",
                "DejaVu Sans Mono",
                "Courier New",
                "FreeMono",
            ];
            let available = window.text_system().all_font_names();
            let found: Vec<String> = PREFERRED
                .iter()
                .filter(|cand| available.iter().any(|name| name == *cand))
                .map(|cand| (*cand).to_string())
                .collect();
            if found.is_empty() {
                vec!["DejaVu Sans Mono".to_string()]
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
        .unwrap_or_else(|| "DejaVu Sans Mono".to_string())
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

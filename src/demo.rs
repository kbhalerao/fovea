//! Demo recording support. `FOVEA_REDACT=1` hides every name and every character of terminal
//! text, so a screen recording shows the real fleet without anything readable.

use std::sync::OnceLock;

pub(crate) fn redacting() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("FOVEA_REDACT").is_some_and(|v| !v.is_empty() && v != "0"))
}

/// Draws each letter and digit as a bar, so words keep their shape and colour but not their text.
/// Box drawing, punctuation and spaces stay, so the program's layout stays visible.
pub(crate) fn redact_cell(piece: &str) -> Option<&'static str> {
    piece.chars().any(char::is_alphanumeric).then_some("━")
}

/// The same for a line of UI text, such as a session's last message.
pub(crate) fn redact_text(text: &str) -> String {
    text.chars().map(|c| if c.is_alphanumeric() { '━' } else { c }).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn letters_become_bars_and_layout_stays() {
        assert_eq!(redact_cell("a"), Some("━"));
        assert_eq!(redact_cell("7"), Some("━"));
        assert_eq!(redact_cell("│"), None);
        assert_eq!(redact_cell(" "), None);
        assert_eq!(redact_cell(">"), None);
        assert_eq!(redact_text("PR #7 open."), "━━ #━ ━━━━.");
    }
}

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

pub(crate) const DEFAULT_UI_FONT_PX: f32 = 15.0;
pub(crate) const DEFAULT_TERM_FONT_PX: f32 = 19.0;
pub(crate) const DEFAULT_FULLSCREEN_MAX_COLS: u16 = 120;
pub(crate) const DEFAULT_BACKDROP_OPACITY: f32 = 0.72;

#[derive(Serialize, Deserialize, Debug, Clone, Copy, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub(crate) enum BackgroundMode {
    Minimal,
    Transparent,
    Image,
}

fn default_ui_font_px() -> f32 {
    DEFAULT_UI_FONT_PX
}

fn default_term_font_px() -> f32 {
    DEFAULT_TERM_FONT_PX
}

fn default_fullscreen_max_cols() -> u16 {
    DEFAULT_FULLSCREEN_MAX_COLS
}

fn default_background_mode() -> BackgroundMode {
    BackgroundMode::Image
}

fn default_backdrop_opacity() -> f32 {
    DEFAULT_BACKDROP_OPACITY
}

#[derive(Serialize, Deserialize, Debug, Clone, PartialEq)]
pub(crate) struct FoveaPersistedState {
    pub(crate) panel_w: f32,
    pub(crate) panel_h: f32,
    #[serde(default)]
    pub(crate) font_family: Option<String>,
    #[serde(default = "default_ui_font_px")]
    pub(crate) ui_font_px: f32,
    #[serde(default = "default_term_font_px")]
    pub(crate) term_font_px: f32,
    #[serde(default = "default_fullscreen_max_cols")]
    pub(crate) fullscreen_max_cols: u16,
    #[serde(default = "default_background_mode")]
    pub(crate) background_mode: BackgroundMode,
    #[serde(default = "default_backdrop_opacity")]
    pub(crate) backdrop_opacity: f32,
}

pub(crate) fn fovea_state_path() -> Option<PathBuf> {
    std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".config/fovea/state.json"))
}

pub(crate) fn legacy_horizon_state_path() -> Option<PathBuf> {
    std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".config/horizon/state.json"))
}

pub(crate) fn load_persisted_state_from(
    primary: &Path,
    legacy: &Path,
) -> Option<FoveaPersistedState> {
    if let Ok(bytes) = std::fs::read(primary)
        && let Ok(state) = serde_json::from_slice(&bytes)
    {
        return Some(state);
    }
    let bytes = std::fs::read(legacy).ok()?;
    serde_json::from_slice(&bytes).ok()
}

pub(crate) fn load_persisted_state() -> Option<FoveaPersistedState> {
    let primary = fovea_state_path()?;
    let legacy = legacy_horizon_state_path()?;
    load_persisted_state_from(&primary, &legacy)
}

pub(crate) fn save_persisted_state(state: &FoveaPersistedState) {
    let Some(path) = fovea_state_path() else {
        return;
    };
    if let Some(parent) = path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    // Write then rename, so a crash mid-write cannot leave a truncated state file.
    if let Ok(json) = serde_json::to_vec(state) {
        let tmp = path.with_extension("json.tmp");
        if std::fs::write(&tmp, json).is_ok() {
            let _ = std::fs::rename(&tmp, &path);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn unique_temp_dir(label: &str) -> PathBuf {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        std::env::temp_dir().join(format!(
            "fovea-state-test-{label}-{}-{nanos}",
            std::process::id()
        ))
    }

    #[test]
    fn persisted_state_json_roundtrip() {
        let orig = FoveaPersistedState {
            panel_w: 1280.0,
            panel_h: 791.0,
            font_family: Some("JetBrains Mono".to_string()),
            ui_font_px: 17.0,
            term_font_px: 21.0,
            fullscreen_max_cols: 140,
            background_mode: BackgroundMode::Transparent,
            backdrop_opacity: 0.55,
        };
        let bytes = serde_json::to_vec(&orig).unwrap();
        let decoded: FoveaPersistedState = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(decoded, orig);
    }

    #[test]
    fn legacy_persisted_json_populates_new_defaults() {
        let legacy_json = br#"{"panel_w":1100.0,"panel_h":700.0,"font_family":"Ubuntu Sans Mono","show_terrain":true}"#;
        let decoded: FoveaPersistedState = serde_json::from_slice(legacy_json).unwrap();
        assert_eq!(decoded.panel_w, 1100.0);
        assert_eq!(decoded.panel_h, 700.0);
        assert_eq!(decoded.font_family.as_deref(), Some("Ubuntu Sans Mono"));
        assert_eq!(decoded.ui_font_px, DEFAULT_UI_FONT_PX);
        assert_eq!(decoded.term_font_px, DEFAULT_TERM_FONT_PX);
        assert_eq!(decoded.fullscreen_max_cols, DEFAULT_FULLSCREEN_MAX_COLS);
        assert_eq!(decoded.background_mode, BackgroundMode::Image);
        assert_eq!(decoded.backdrop_opacity, DEFAULT_BACKDROP_OPACITY);
    }

    #[test]
    fn load_prefers_primary_then_falls_back_to_legacy() {
        let dir = unique_temp_dir("fallback");
        std::fs::create_dir_all(&dir).unwrap();
        let primary = dir.join("fovea-state.json");
        let legacy = dir.join("horizon-state.json");

        assert_eq!(load_persisted_state_from(&primary, &legacy), None);

        let legacy_state = FoveaPersistedState {
            panel_w: 960.0,
            panel_h: 593.0,
            font_family: None,
            ui_font_px: DEFAULT_UI_FONT_PX,
            term_font_px: DEFAULT_TERM_FONT_PX,
            fullscreen_max_cols: DEFAULT_FULLSCREEN_MAX_COLS,
            background_mode: BackgroundMode::Image,
            backdrop_opacity: DEFAULT_BACKDROP_OPACITY,
        };
        std::fs::write(&legacy, serde_json::to_vec(&legacy_state).unwrap()).unwrap();
        assert_eq!(
            load_persisted_state_from(&primary, &legacy),
            Some(legacy_state)
        );

        let primary_state = FoveaPersistedState {
            panel_w: 1400.0,
            panel_h: 865.0,
            font_family: Some("Ubuntu Sans Mono".to_string()),
            ui_font_px: 16.0,
            term_font_px: 20.0,
            fullscreen_max_cols: 120,
            background_mode: BackgroundMode::Minimal,
            backdrop_opacity: 0.86,
        };
        std::fs::write(&primary, serde_json::to_vec(&primary_state).unwrap()).unwrap();
        assert_eq!(
            load_persisted_state_from(&primary, &legacy),
            Some(primary_state)
        );

        let _ = std::fs::remove_dir_all(&dir);
    }
}

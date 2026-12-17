use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

#[derive(Serialize, Deserialize, Debug, Clone, PartialEq)]
pub(crate) struct FoveaPersistedState {
    pub(crate) panel_w: f32,
    pub(crate) panel_h: f32,
    #[serde(default)]
    pub(crate) font_family: Option<String>,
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

pub(crate) fn save_persisted_state(panel_w: f32, panel_h: f32, font_family: Option<&str>) {
    let Some(path) = fovea_state_path() else {
        return;
    };
    if let Some(parent) = path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    let state = FoveaPersistedState {
        panel_w,
        panel_h,
        font_family: font_family.map(str::to_string),
    };
    if let Ok(json) = serde_json::to_vec(&state) {
        let _ = std::fs::write(path, json);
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
        std::env::temp_dir().join(format!("fovea-state-test-{label}-{}-{nanos}", std::process::id()))
    }

    #[test]
    fn persisted_state_json_roundtrip() {
        let orig = FoveaPersistedState {
            panel_w: 1280.0,
            panel_h: 820.0,
            font_family: Some("JetBrains Mono".to_string()),
        };
        let bytes = serde_json::to_vec(&orig).unwrap();
        let decoded: FoveaPersistedState = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(decoded, orig);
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
            panel_h: 640.0,
            font_family: None,
        };
        std::fs::write(&legacy, serde_json::to_vec(&legacy_state).unwrap()).unwrap();
        assert_eq!(load_persisted_state_from(&primary, &legacy), Some(legacy_state));

        let primary_state = FoveaPersistedState {
            panel_w: 1400.0,
            panel_h: 900.0,
            font_family: Some("Ubuntu Sans Mono".to_string()),
        };
        std::fs::write(&primary, serde_json::to_vec(&primary_state).unwrap()).unwrap();
        assert_eq!(load_persisted_state_from(&primary, &legacy), Some(primary_state));

        let _ = std::fs::remove_dir_all(&dir);
    }
}

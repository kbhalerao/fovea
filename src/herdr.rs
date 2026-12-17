use std::{collections::HashMap, process::Command};

use serde::Deserialize;

#[derive(Deserialize, Clone, Debug, Default)]
pub(crate) struct HcLsOutput {
    #[serde(default)]
    pub(crate) terminals: Vec<HcTerminal>,
    #[serde(default)]
    pub(crate) machines: Vec<HcMachine>,
}

#[derive(Deserialize, Clone, Debug)]
pub(crate) struct HcMachine {
    pub(crate) name: String,
    #[serde(default)]
    pub(crate) state: String,
}

#[derive(Deserialize, Clone, Debug)]
pub(crate) struct HcTerminal {
    pub(crate) address: String,
    pub(crate) name: Option<String>,
    pub(crate) agent: Option<String>,
    pub(crate) cwd: Option<String>,
    pub(crate) parent: Option<String>,
    pub(crate) status: Option<String>,
    #[serde(default)]
    pub(crate) turn: u64,
    #[serde(rename = "where")]
    pub(crate) where_field: Option<String>,
    #[serde(default)]
    pub(crate) labels: HashMap<String, String>,
}

pub(crate) fn fetch_hc_ls() -> Result<HcLsOutput, String> {
    let out = Command::new("hc")
        .arg("ls")
        .output()
        .map_err(|e| format!("failed to run `hc ls`: {e}"))?;
    if !out.status.success() {
        let err = String::from_utf8_lossy(&out.stderr);
        return Err(format!("`hc ls` exited {}: {}", out.status, err.trim()));
    }
    serde_json::from_slice(&out.stdout).map_err(|e| format!("invalid `hc ls` JSON: {e}"))
}

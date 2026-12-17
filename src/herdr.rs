use std::{
    collections::HashMap,
    io::Read,
    process::{Command, Stdio},
    time::{Duration, Instant},
};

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

const HC_LS_TIMEOUT: Duration = Duration::from_secs(10);

pub(crate) fn fetch_hc_ls() -> Result<HcLsOutput, String> {
    let mut child = Command::new("hc")
        .arg("ls")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| format!("failed to run `hc ls`: {e}"))?;
    // Drain stdout on its own thread so a large listing cannot fill the pipe and stall the child.
    let mut stdout = child.stdout.take().ok_or("`hc ls` has no stdout")?;
    let reader = std::thread::spawn(move || {
        let mut buf = Vec::new();
        stdout.read_to_end(&mut buf).map(|_| buf)
    });
    let deadline = Instant::now() + HC_LS_TIMEOUT;
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) if Instant::now() >= deadline => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(format!("`hc ls` timed out after {}s", HC_LS_TIMEOUT.as_secs()));
            }
            Ok(None) => std::thread::sleep(Duration::from_millis(20)),
            Err(e) => return Err(format!("failed to wait for `hc ls`: {e}")),
        }
    };
    let stdout = reader
        .join()
        .map_err(|_| "`hc ls` reader panicked".to_string())?
        .map_err(|e| format!("failed to read `hc ls` output: {e}"))?;
    if !status.success() {
        let mut err = String::new();
        if let Some(mut stderr) = child.stderr.take() {
            let _ = stderr.read_to_string(&mut err);
        }
        return Err(format!("`hc ls` exited {status}: {}", err.trim()));
    }
    serde_json::from_slice(&stdout).map_err(|e| format!("invalid `hc ls` JSON: {e}"))
}

//! Flow score: steady input raises it, and it halves every five minutes without input.
//! The log beside it holds counts only, never text. It is for tuning the score.

use std::{
    io::Write,
    path::PathBuf,
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

use serde::Serialize;

/// Fades to half in this time without input.
const HALF_LIFE_SECS: f32 = 300.0;
/// Continuous input halves the distance to 1.0 in this time. The fade limits it to about 0.87.
const RISE_SECS: f32 = 45.0;
const CHARS_PER_SEC: f32 = 3.0;
/// The gate follows the score only when the two differ by this much, so cards near it don't blink.
const GATE_BAND: f32 = 0.05;
/// A card switch costs this share of the score, at most once per `SWITCH_COOLDOWN`.
/// Juggling sessions is flow too: the cost slows the score, it never collapses it.
const SWITCH_COST: f32 = 0.03;
const SWITCH_COOLDOWN: Duration = Duration::from_secs(60);

pub(crate) struct FlowScore {
    /// `0.0..1.0`.
    pub(crate) value: f32,
    /// The value queued cards are measured against in Flow mode.
    pub(crate) gate: f32,
    keys: u32,
    /// Typing time that the pastes since the last tick stand for.
    paste_secs: f32,
    last_tick: Instant,
    focus: Option<String>,
    last_switch_cost: Option<Instant>,
}

impl FlowScore {
    pub(crate) fn new() -> Self {
        Self {
            value: 0.0,
            gate: 0.0,
            keys: 0,
            paste_secs: 0.0,
            last_tick: Instant::now(),
            focus: None,
            last_switch_cost: None,
        }
    }

    pub(crate) fn key(&mut self) {
        self.keys += 1;
    }

    /// Dictation can arrive as a paste. The cap keeps a pasted log from counting as an hour.
    pub(crate) fn paste(&mut self, text: &str) {
        let secs = text.chars().count() as f32 / CHARS_PER_SEC;
        self.paste_secs = (self.paste_secs + secs).min(60.0);
    }

    /// Records the focused card. A move from one card to another costs `SWITCH_COST`.
    pub(crate) fn focus(&mut self, addr: Option<&str>) {
        if addr.is_none() || addr == self.focus.as_deref() {
            return;
        }
        let was_on_card = self.focus.is_some();
        self.focus = addr.map(str::to_owned);
        let now = Instant::now();
        if was_on_card
            && self
                .last_switch_cost
                .is_none_or(|t| now.duration_since(t) >= SWITCH_COOLDOWN)
        {
            self.value *= 1.0 - SWITCH_COST;
            self.last_switch_cost = Some(now);
        }
    }

    /// Returns whether the two-decimal score changed.
    pub(crate) fn tick(&mut self) -> bool {
        let elapsed = self.last_tick.elapsed();
        self.last_tick = Instant::now();
        self.advance(elapsed)
    }

    fn follow_gate(&mut self) {
        if (self.value - self.gate).abs() >= GATE_BAND {
            self.gate = self.value;
        }
    }

    fn advance(&mut self, elapsed: Duration) -> bool {
        let secs = elapsed.as_secs_f32();
        // Never more than the time that passed, so a held key counts as steady input at most.
        let input = (std::mem::take(&mut self.keys) as f32 / CHARS_PER_SEC).min(secs)
            + std::mem::take(&mut self.paste_secs);
        let before = (self.value * 100.0).round();
        self.value = (1.0 - (1.0 - self.value) * 0.5_f32.powf(input / RISE_SECS))
            * 0.5_f32.powf(secs / HALF_LIFE_SECS);
        self.follow_gate();
        (self.value * 100.0).round() != before
    }
}

/// One line of the log: a stretch of at most 30 s in one session.
#[derive(Serialize, Debug)]
pub(crate) struct FlowSample {
    /// Unix seconds at the end of the stretch.
    at: u64,
    secs: f32,
    /// `None` when no card is focused.
    session: Option<String>,
    /// Whether the Fovea window was active at the end of the stretch.
    active: bool,
    keys: u32,
    enters: u32,
    pastes: u32,
    pasted_chars: usize,
    /// Flow score at the end of the stretch.
    score: f32,
    #[serde(skip)]
    started: Instant,
}

impl FlowSample {
    pub(crate) fn new() -> Self {
        Self {
            at: 0,
            secs: 0.0,
            session: None,
            active: false,
            keys: 0,
            enters: 0,
            pastes: 0,
            pasted_chars: 0,
            score: 0.0,
            started: Instant::now(),
        }
    }

    pub(crate) fn key(&mut self, key: &str) {
        self.keys += 1;
        self.enters += u32::from(key == "enter");
    }

    pub(crate) fn paste(&mut self, text: &str) {
        self.pastes += 1;
        self.pasted_chars += text.chars().count();
    }

    /// Completes the sample and returns its log line.
    fn line(mut self, session: Option<String>, active: bool, score: f32) -> Option<String> {
        self.at = SystemTime::now().duration_since(UNIX_EPOCH).ok()?.as_secs();
        self.secs = (self.started.elapsed().as_secs_f32() * 10.0).round() / 10.0;
        self.session = session;
        self.active = active;
        self.score = (score * 100.0).round() / 100.0;
        serde_json::to_string(&self).ok().map(|l| l + "\n")
    }

    pub(crate) fn log(self, session: Option<String>, active: bool, score: f32) {
        let Some(line) = self.line(session, active, score) else {
            return;
        };
        let Some(home) = std::env::var_os("HOME") else {
            return;
        };
        let dir = PathBuf::from(home).join(".local/state/fovea");
        let _ = std::fs::create_dir_all(&dir);
        if let Ok(mut f) = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(dir.join("flow.jsonl"))
        {
            let _ = f.write_all(line.as_bytes());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const TICK: Duration = Duration::from_secs(5);

    /// Presses `keys` keys before each five-second tick.
    fn run(score: &mut FlowScore, minutes: u32, keys: u32) {
        for _ in 0..minutes * 12 {
            score.keys = keys;
            score.advance(TICK);
        }
    }

    #[test]
    fn score_halves_in_five_minutes_without_input() {
        let mut s = FlowScore::new();
        s.value = 0.8;
        run(&mut s, 5, 0);
        assert!((s.value - 0.4).abs() < 1e-3);
    }

    #[test]
    fn steady_typing_passes_the_overdue_tier_and_a_held_key_gains_nothing_more() {
        let mut typed = FlowScore::new();
        run(&mut typed, 1, 18);
        assert!(typed.value > 0.5 && typed.value < 0.7);
        run(&mut typed, 4, 18);
        assert!(typed.value > crate::attention::Tier::Overdue.urgency());
        assert!(typed.value < crate::attention::Tier::Blocked.urgency());
        let mut held = FlowScore::new();
        run(&mut held, 5, 165);
        assert!((held.value - typed.value).abs() < 1e-3);
    }

    #[test]
    fn gate_moves_only_past_the_band() {
        let mut s = FlowScore::new();
        s.value = 0.80;
        s.follow_gate();
        s.value = 0.77;
        s.follow_gate();
        s.value = 0.83;
        s.follow_gate();
        assert_eq!(s.gate, 0.80);
        s.value = 0.86;
        s.follow_gate();
        assert_eq!(s.gate, 0.86);
    }

    #[test]
    fn switching_cards_costs_a_little_once_a_minute() {
        let mut s = FlowScore::new();
        s.value = 0.8;
        s.focus(Some("t1"));
        assert_eq!(s.value, 0.8);
        for a in ["t2", "t3", "t1", "t2", "t3"] {
            s.focus(Some(a));
        }
        s.focus(None);
        assert!((s.value - 0.8 * 0.97).abs() < 1e-6);
    }

    #[test]
    fn one_big_paste_is_not_flow() {
        let mut s = FlowScore::new();
        s.paste(&"x".repeat(50_000));
        s.advance(TICK);
        assert!(s.value < 0.65);
    }

    #[test]
    fn line_holds_counts_and_no_text() {
        let mut s = FlowSample::new();
        s.key("q");
        s.key("enter");
        s.paste("sécret");
        let line = s.line(Some("t1".into()), true, 0.5).unwrap();
        let v: serde_json::Value = serde_json::from_str(&line).unwrap();
        assert_eq!((&v["keys"], &v["enters"]), (&2.into(), &1.into()));
        assert_eq!((&v["pastes"], &v["pasted_chars"]), (&1.into(), &6.into()));
        assert_eq!((&v["session"], &v["score"]), (&"t1".into(), &0.5.into()));
        assert!(!line.contains("cret") && line.ends_with('\n'));
    }
}

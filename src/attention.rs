//! Decision model: which sessions need the user, and in what order.
//!
//! `build_arcs` is the whole ordering contract of `docs/decision-model.md`. `judge_session`
//! reads the one-line message a session stopped with and decides whether it asks for something.

use std::{
    io::Write,
    process::{Command, Stdio},
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

use serde::Deserialize;
use serde_json::{Value, json};

use crate::{
    carousel::{CarouselNode, EffectiveStatus},
    herdr::run_hc,
};

/// A stopped session that the user has not touched for this long moves up behind `Blocked`.
const OVERDUE: Duration = Duration::from_secs(600);

/// The `decide` model endpoint. Unset: Fovea reads stop messages with `reads_as_ask` alone.
const DECIDE_URL_ENV: &str = "FOVEA_DECIDE_URL";
/// Best split of 139 logged stop messages (needs the user / finished), 2026-12-17.
const ASKS_THRESHOLD: f64 = 0.7;

/// Queue tiers, most urgent first.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Debug)]
pub(crate) enum Tier {
    Blocked,
    Overdue,
    Asks,
    Done,
}

impl Tier {
    pub(crate) fn label(self) -> &'static str {
        match self {
            Self::Blocked => "blocked",
            Self::Overdue => "waiting 10+ min",
            Self::Asks => "needs you",
            Self::Done => "done",
        }
    }

    /// Compared with `FoveaApp::tau`.
    pub(crate) fn urgency(self) -> f32 {
        match self {
            Self::Blocked => 0.95,
            Self::Overdue => 0.80,
            Self::Asks => 0.70,
            Self::Done => 0.40,
        }
    }
}

/// When the session last stopped or was last left, whichever is later.
fn touched_at(node: &CarouselNode, now: Instant) -> Instant {
    let stopped = node.stopped_at.unwrap_or(now);
    node.left_at.map_or(stopped, |left| left.max(stopped))
}

/// `None` keeps the card out of the queue.
fn tier(node: &CarouselNode, has_live_parent: bool, last_left: bool, now: Instant) -> Option<Tier> {
    let blocked = node.effective_status() == EffectiveStatus::Waiting;
    if !blocked && node.raw_status.as_deref() != Some("done") {
        return None;
    }
    if has_live_parent && !blocked && !node.asks {
        return None;
    }
    let overdue = now.saturating_duration_since(touched_at(node, now)) >= OVERDUE;
    let seen = node.left_at.is_some_and(|left| node.stopped_at.is_none_or(|s| left >= s));
    // The card left last always stays on the right, so Alt+P can return to it.
    if seen && (last_left || !overdue) {
        return None;
    }
    Some(if blocked {
        Tier::Blocked
    } else if overdue {
        Tier::Overdue
    } else if node.asks {
        Tier::Asks
    } else {
        Tier::Done
    })
}

fn related(a: &CarouselNode, b: &CarouselNode) -> bool {
    a.parent.as_deref() == Some(b.address.as_str())
        || b.parent.as_deref() == Some(a.address.as_str())
        || (a.cwd == b.cwd && a.machine == b.machine)
}

/// Every card outside the center, in one sequence: the queue (`ring[0]` is Alt+N), then the
/// trail from oldest to newest (`ring.last()` is Alt+P). One seat per card, so the two keys
/// cannot point at the same card while both arcs have one.
#[derive(Clone, Default, PartialEq, Debug)]
pub(crate) struct Arcs {
    pub(crate) ring: Vec<String>,
    pub(crate) queue_len: usize,
    /// Parallel to the first `queue_len` entries; `None` is a card held for Alt+N after Alt+P.
    pub(crate) tiers: Vec<Option<Tier>>,
}

/// `forward` holds the cards stepped back from with Alt+P (last = next for Alt+N) and the time
/// of the first step. Only a session that blocked after that time goes ahead of them.
pub(crate) fn build_arcs(
    nodes: &[CarouselNode],
    center: &[String],
    focused: Option<&str>,
    forward: &[String],
    back_at: Option<Instant>,
    now: Instant,
) -> Arcs {
    let focused = nodes.iter().find(|n| focused == Some(n.address.as_str()));
    let last_left = nodes
        .iter()
        .filter(|n| !center.contains(&n.address) && !forward.contains(&n.address))
        .filter_map(|n| n.left_at)
        .max();

    let mut queue: Vec<(Tier, &CarouselNode)> = Vec::new();
    let mut trail: Vec<&CarouselNode> = Vec::new();
    for node in nodes {
        if center.contains(&node.address) || forward.contains(&node.address) {
            continue;
        }
        let has_live_parent = node
            .parent
            .as_ref()
            .is_some_and(|p| nodes.iter().any(|n| n.address == *p));
        let is_last_left = node.left_at.is_some() && node.left_at == last_left;
        match tier(node, has_live_parent, is_last_left, now) {
            Some(t) => queue.push((t, node)),
            None => trail.push(node),
        }
    }
    queue.sort_by_key(|(t, n)| {
        (
            *t,
            !focused.is_some_and(|f| related(f, n)),
            touched_at(n, now),
            n.address.clone(),
        )
    });
    // Oldest first. Never-visited cards come before all visited ones: agents, shells, tabs.
    trail.sort_by_key(|n| {
        (
            n.left_at,
            n.is_chrome(),
            n.raw_status.is_none(),
            n.address.clone(),
        )
    });

    let preempts = |(t, n): &(Tier, &CarouselNode)| {
        *t == Tier::Blocked && back_at.is_some_and(|b| n.stopped_at.is_some_and(|s| s > b))
    };
    let (urgent, rest): (Vec<_>, Vec<_>) = queue.into_iter().partition(preempts);
    let held = forward
        .iter()
        .rev()
        .filter(|a| !center.contains(a) && nodes.iter().any(|n| n.address == **a));

    let mut arcs = Arcs::default();
    for (addr, t) in urgent
        .iter()
        .map(|(t, n)| (&n.address, Some(*t)))
        .chain(held.map(|a| (a, None)))
        .chain(rest.iter().map(|(t, n)| (&n.address, Some(*t))))
    {
        arcs.ring.push(addr.clone());
        arcs.tiers.push(t);
    }
    arcs.queue_len = arcs.ring.len();
    arcs.ring.extend(trail.iter().map(|n| n.address.clone()));
    arcs
}

#[derive(Debug)]
pub(crate) struct Judgement {
    pub(crate) msg: String,
    pub(crate) asks: bool,
    /// How long ago the session reported its status.
    pub(crate) age: Duration,
}

#[derive(Deserialize)]
struct HcGet {
    status: Option<HcStatus>,
    status_ms: Option<u64>,
}

#[derive(Deserialize)]
struct HcStatus {
    #[serde(default)]
    state: String,
    msg: Option<String>,
}

/// Blocking: one `hc get`, then one model call for a finished turn.
pub(crate) fn judge_session(addr: &str) -> Result<Judgement, String> {
    let out = run_hc(&["get", addr, "--json"])?;
    let got: HcGet =
        serde_json::from_slice(&out).map_err(|e| format!("invalid `hc get` JSON: {e}"))?;
    let (state, msg) = got
        .status
        .map(|s| (s.state, s.msg.unwrap_or_default()))
        .unwrap_or_default();
    let now_ms = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as u64);
    let age = Duration::from_millis(got.status_ms.map_or(0, |ms| now_ms.saturating_sub(ms)));
    let asks = state == "done"
        && !msg.trim().is_empty()
        && ask_model(&msg).map_or_else(|| reads_as_ask(&msg), |p| p >= ASKS_THRESHOLD);
    Ok(Judgement { msg, asks, age })
}

/// Used when the model does not answer.
fn reads_as_ask(msg: &str) -> bool {
    msg.starts_with("Waiting on you") || msg.trim_end().ends_with('?')
}

/// Probability that the message leaves something for the user to do.
fn ask_model(msg: &str) -> Option<f64> {
    let url = std::env::var(DECIDE_URL_ENV).ok().filter(|u| !u.is_empty())?;
    let body = json!({
        "model": "decide",
        "state": msg,
        "questions": {"next": {
            "type": "choice",
            "instructions": "What happens next?",
            "criteria": {
                "yes": "The person must answer, decide, approve, review, test or do something before the work moves on",
                "no": "Nothing: the work is complete, or the agent continues without the person",
            },
        }},
    });
    let mut child = Command::new("curl")
        .args(["-sf", "-m", "10", "-H", "Content-Type: application/json"])
        .args(["--data-binary", "@-", &url])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .ok()?;
    // Dropping stdin closes the pipe, so curl sees the end of the body.
    let sent = child.stdin.take()?.write_all(body.to_string().as_bytes());
    let out = child.wait_with_output().ok()?;
    sent.ok()?;
    serde_json::from_slice::<Value>(&out.stdout)
        .ok()?
        .pointer("/answers/next/probabilities/yes")?
        .as_f64()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::herdr::HcTerminal;
    use std::collections::HashMap;

    const MIN: Duration = Duration::from_secs(60);

    fn now() -> Instant {
        Instant::now() + MIN * 600
    }

    /// `stopped` is minutes before `now`.
    fn node(addr: &str, status: &str, stopped: u32, now: Instant) -> CarouselNode {
        let mut n = CarouselNode::from_terminal(
            HcTerminal {
                address: addr.into(),
                name: None,
                agent: Some("claude-code".into()),
                cwd: Some(format!("/{addr}")),
                parent: None,
                status: (!status.is_empty()).then(|| status.to_string()),
                turn: 0,
                where_field: None,
                labels: HashMap::new(),
            },
            0.0,
            1000.0,
        );
        n.stopped_at = Some(now - MIN * stopped);
        n
    }

    fn arcs(nodes: &[CarouselNode], focused: &str, now: Instant) -> (Vec<String>, Vec<String>) {
        let a = build_arcs(nodes, &[focused.to_string()], Some(focused), &[], None, now);
        (a.ring[..a.queue_len].to_vec(), a.ring[a.queue_len..].to_vec())
    }

    #[test]
    fn queue_runs_blocked_overdue_asks_done() {
        let now = now();
        let mut asks = node("asks", "done", 2, now);
        asks.asks = true;
        let nodes = [
            node("me", "working", 0, now),
            node("done", "done", 5, now),
            asks,
            node("old", "done", 11, now),
            node("perm", "blocked", 1, now),
            node("err", "error", 3, now),
            node("busy", "working", 30, now),
            node("shell", "", 30, now),
        ];
        let (queue, trail) = arcs(&nodes, "me", now);
        assert_eq!(queue, ["err", "perm", "old", "asks", "done"]);
        assert_eq!(trail, ["busy", "shell"]);
    }

    #[test]
    fn related_sessions_win_ties_but_not_tiers() {
        let now = now();
        let mut child = node("child", "blocked", 1, now);
        child.parent = Some("me".into());
        let mut near = node("near", "done", 1, now);
        near.cwd = "/me".into();
        let nodes = [
            node("me", "working", 0, now),
            node("far", "blocked", 9, now),
            child,
            near,
            node("old", "done", 60, now),
        ];
        assert_eq!(arcs(&nodes, "me", now).0, ["child", "far", "old", "near"]);
    }

    #[test]
    fn finished_child_is_left_to_a_live_parent() {
        let now = now();
        let mut child = node("child", "done", 60, now);
        child.parent = Some("boss".into());
        let mut nodes = vec![node("me", "working", 0, now), node("boss", "working", 0, now), child];
        assert!(arcs(&nodes, "me", now).0.is_empty());
        nodes[2].asks = true;
        assert_eq!(arcs(&nodes, "me", now).0, ["child"]);
        nodes[2].asks = false;
        nodes.remove(1);
        assert_eq!(arcs(&nodes, "me", now).0, ["child"]);
    }

    #[test]
    fn seen_session_returns_on_change_or_after_ten_minutes() {
        let now = now();
        let mut a = node("a", "blocked", 30, now);
        a.left_at = Some(now - MIN * 9);
        let mut b = node("b", "working", 30, now);
        b.left_at = Some(now - MIN);
        let mut nodes = [node("me", "working", 0, now), a, b];
        assert_eq!(arcs(&nodes, "me", now), (vec![], vec!["a".into(), "b".into()]));

        nodes[1].left_at = Some(now - MIN * 10);
        assert_eq!(arcs(&nodes, "me", now).0, ["a"]);

        nodes[1].left_at = Some(now - MIN * 9);
        nodes[1].stopped_at = Some(now - MIN * 2);
        assert_eq!(arcs(&nodes, "me", now).0, ["a"]);
    }

    #[test]
    fn card_left_last_stays_on_the_trail_however_long_ago() {
        let now = now();
        let mut a = node("a", "done", 90, now);
        a.left_at = Some(now - MIN * 60);
        let mut b = node("b", "done", 90, now);
        b.left_at = Some(now - MIN * 30);
        let nodes = [node("me", "working", 0, now), a, b];
        assert_eq!(arcs(&nodes, "me", now), (vec!["a".into()], vec!["b".into()]));
    }

    #[test]
    fn step_back_holds_the_way_forward_unless_newly_blocked() {
        let now = now();
        let back_at = Some(now - MIN * 5);
        let nodes = [
            node("me", "working", 0, now),
            node("one", "working", 0, now),
            node("two", "done", 60, now),
            node("before", "blocked", 8, now),
            node("after", "blocked", 1, now),
        ];
        let forward = ["two".to_string(), "one".to_string()];
        let a = build_arcs(&nodes, &["me".into()], Some("me"), &forward, back_at, now);
        assert_eq!(a.ring, ["after", "one", "two", "before"]);
        assert_eq!(a.queue_len, 4);
        assert_eq!(a.tiers[1], None);
    }

    #[test]
    fn text_rule_covers_a_silent_model() {
        assert!(reads_as_ask("Waiting on you: approve the PR"));
        assert!(reads_as_ask("Deploy now? "));
        assert!(!reads_as_ask("Merged and deployed"));
    }

    /// Needs `FOVEA_DECIDE_URL` and the network: `cargo test -- --ignored`.
    #[test]
    #[ignore]
    fn model_separates_an_ask_from_a_report() {
        assert!(ask_model("merge of the backend PR awaits your call").unwrap() >= ASKS_THRESHOLD);
        assert!(ask_model("All tests pass; merged and deployed.").unwrap() < ASKS_THRESHOLD);
    }
}

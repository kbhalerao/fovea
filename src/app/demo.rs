//! `FOVEA_DEMO=<seconds>` plays a scripted tour of the real fleet after that delay (default 10 s),
//! with a caption for each step. Use it with `FOVEA_REDACT=1` to record a video.

use std::time::Duration;

use gpui::{Context, SharedString};

use super::FoveaApp;
use crate::carousel::FocusMode;

#[derive(Clone, Copy)]
enum Step {
    Caption(&'static str),
    Wait(f32),
    Block,
    Next,
    Back,
    Pin,
    CyclePin,
    UnpinAll,
    FlowRise,
    Overview,
    Curtain,
    Find,
    End,
}

const SCRIPT: &[Step] = {
    use Step::*;
    &[
        Caption("Every herdr session on one ring"),
        Wait(4.0),
        Caption("A blocked session goes to the front of the queue"),
        Block,
        Wait(1.5),
        Next,
        Wait(3.0),
        Caption("Alt+P steps back along your trail"),
        Back,
        Wait(2.0),
        Caption("Alt+N returns"),
        Next,
        Wait(2.0),
        Caption("Pin up to four sessions side by side"),
        Pin,
        Wait(0.8),
        Next,
        Wait(0.8),
        Pin,
        Wait(1.5),
        CyclePin,
        Wait(1.2),
        CyclePin,
        Wait(1.5),
        UnpinAll,
        Wait(1.0),
        Caption("Steady typing raises the flow score, and cards that can wait dim"),
        FlowRise,
        Wait(2.0),
        Caption("Overview"),
        Overview,
        Wait(3.0),
        Overview,
        Wait(1.0),
        Caption("Full-screen curtain"),
        Curtain,
        Wait(2.5),
        Curtain,
        Wait(1.0),
        Caption("Alt+G finds a session by name"),
        Find,
        Wait(1.5),
        Caption("Fovea · built on herdr and GPUI"),
        Wait(3.5),
        End,
    ]
};

impl FoveaApp {
    pub(super) fn start_demo(&mut self, cx: &mut Context<Self>) {
        let Some(delay) = std::env::var("FOVEA_DEMO")
            .ok()
            .map(|v| v.parse::<f32>().unwrap_or(10.0))
        else {
            return;
        };
        cx.spawn(async move |this, cx| {
            let pause = |secs: f32| Duration::from_secs_f32(secs.max(0.0));
            cx.background_executor().timer(pause(delay)).await;
            for &step in SCRIPT {
                match step {
                    Step::Wait(s) => cx.background_executor().timer(pause(s)).await,
                    Step::FlowRise => {
                        // The real score needs minutes of typing; the demo shows the effect in 6 s.
                        for _ in 0..30 {
                            cx.background_executor().timer(pause(0.2)).await;
                            let ok = this.update(cx, |app, cx| {
                                let v = &mut app.flow_score.value;
                                *v += (0.88 - *v) * 0.15;
                                app.flow_score.gate = app.flow_score.value;
                                app.recompute_carousel_targets();
                                cx.notify();
                            });
                            if ok.is_err() {
                                return;
                            }
                        }
                    }
                    Step::Find => {
                        let Ok(query) = this.update(cx, |app, cx| {
                            app.quick_find_open = true;
                            app.quick_find_query.clear();
                            app.quick_find_selected = 0;
                            cx.notify();
                            app.nodes
                                .iter()
                                .rev()
                                .find(|n| !n.is_chrome() && app.focused_addr.as_deref() != Some(&n.address))
                                .map(|n| n.label.to_string())
                        }) else {
                            return;
                        };
                        for ch in query.unwrap_or_default().chars() {
                            cx.background_executor().timer(pause(0.12)).await;
                            let _ = this.update(cx, |app, cx| {
                                app.quick_find_query.push(ch);
                                cx.notify();
                            });
                        }
                        cx.background_executor().timer(pause(0.8)).await;
                        let _ = this.update(cx, |app, cx| {
                            let target = app.quick_find_matches().first().map(|n| n.address.clone());
                            app.quick_find_open = false;
                            if let Some(addr) = target {
                                app.focus_session(addr, cx);
                            }
                            cx.notify();
                        });
                    }
                    _ => {
                        let ok = this.update(cx, |app, cx| app.demo_step(step, cx));
                        if ok.is_err() {
                            return;
                        }
                    }
                }
            }
        })
        .detach();
    }

    fn demo_step(&mut self, step: Step, cx: &mut Context<Self>) {
        match step {
            Step::Caption(text) => self.demo_caption = Some(SharedString::from(text)),
            Step::Block => self.simulate_waiting(cx),
            Step::Next => self.dismiss_and_pull_next(cx),
            Step::Back => self.recall_dismissed(cx),
            Step::Pin => {
                if let Some(addr) = self.focused_addr.clone() {
                    self.toggle_pin(addr, cx);
                }
            }
            Step::CyclePin => self.cycle_pinned(1, cx),
            Step::UnpinAll => self.unpin_all(cx),
            Step::Overview => {
                self.overview_mode = !self.overview_mode;
                self.curtain_down = false;
                self.recompute_carousel_targets();
            }
            Step::Curtain => {
                self.curtain_down = !self.curtain_down;
                self.overview_mode = false;
            }
            Step::End => {
                self.demo_caption = None;
                self.set_focus_mode(FocusMode::Flow, cx);
            }
            Step::Wait(_) | Step::FlowRise | Step::Find => {}
        }
        cx.notify();
    }

    /// Gives each card a name made of its agent and address, and each project a number.
    pub(super) fn scrub_names(&mut self) {
        for node in self.nodes.iter_mut().filter(|n| !n.is_chrome()) {
            let ws = node.workspace.to_string();
            if !self.demo_projects.values().any(|v| *v == ws) {
                let next = format!("project {}", self.demo_projects.len() + 1);
                let mapped = self.demo_projects.entry(ws).or_insert(next).clone();
                node.workspace = mapped.into();
            }
            let agent = match node.agent.as_ref() {
                "" => "shell",
                a => a.strip_suffix("-code").unwrap_or(a),
            };
            let label = format!("{agent} {}", node.address.rsplit('/').next().unwrap_or(""));
            if node.label.as_ref() != label {
                node.label = label.into();
            }
        }
    }
}

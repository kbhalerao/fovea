use std::{
    collections::HashSet,
    io::Write,
    os::unix::fs::OpenOptionsExt,
    path::PathBuf,
    process::Command,
    time::{Duration, Instant},
};

use gpui::{MouseButton, 
    ClipboardEntry, ClipboardItem, Context, Image, KeyDownEvent, KeyUpEvent, MouseDownEvent,
    MouseMoveEvent, Pixels, Point, SharedString, Window,
};

use crate::{
    actions::*,
    carousel::{CarouselNode, EffectiveStatus},
    slash::{SlashCmd, filter_slash_commands, load_project_slash_commands},
    vt::{encode_pty_key_down, encode_pty_key_up},
};

use super::FoveaApp;

/// Saves a clipboard image where only this user can read it, and returns its path.
/// The image id is a content hash, so a repeated paste reuses one file.
fn save_pasted_image(image: &Image) -> std::io::Result<PathBuf> {
    let dir = std::env::var_os("XDG_RUNTIME_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(std::env::temp_dir);
    let path = dir.join(format!(
        "fovea-paste-{:016x}.{}",
        image.id,
        image.format.extension()
    ));
    std::fs::OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .mode(0o600)
        .open(&path)?
        .write_all(&image.bytes)?;
    Ok(path)
}

impl FoveaApp {
    pub(crate) fn resolve_at_target(&self, query: &str) -> Option<String> {
        let q = query.trim_start_matches('@').to_lowercase();
        if q.is_empty() {
            return None;
        }
        // Exact address or exact label first
        if let Some(n) = self.nodes.iter().find(|n| {
            !n.is_chrome()
                && (n.address.to_lowercase() == q || n.label.to_lowercase() == q)
        }) {
            return Some(n.address.clone());
        }
        // Prefix or substring match on label / address / workspace
        self.nodes
            .iter()
            .find(|n| {
                !n.is_chrome()
                    && (n.label.to_lowercase().contains(&q)
                        || n.address.to_lowercase().contains(&q)
                        || n.workspace.to_lowercase().contains(&q))
            })
            .map(|n| n.address.clone())
    }

    pub(crate) fn submit_input(&mut self, cx: &mut Context<Self>) {
        let raw = std::mem::take(&mut self.input_text);
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            cx.notify();
            return;
        }

        let (target_addr, payload) = if trimmed.starts_with('@')
            && let Some((head, rest)) = trimmed.split_once(char::is_whitespace)
            && !rest.trim().is_empty()
        {
            if let Some(resolved) = self.resolve_at_target(head) {
                (resolved, rest.trim().to_string())
            } else {
                self.send_feedback = Some((format!("No terminal matching {head}").into(), Instant::now()));
                cx.notify();
                return;
            }
        } else if let Some(addr) = self.focused_addr.clone().filter(|a| !a.starts_with("tab:")) {
            (addr, trimmed.to_string())
        } else {
            return;
        };

        self.send_feedback = Some((format!("Sending to {target_addr}…").into(), Instant::now()));
        cx.notify();

        cx.spawn(async move |this, cx| {
            let res = cx
                .background_executor()
                .spawn({
                    let target = target_addr.clone();
                    let msg = payload.clone();
                    async move {
                        let out = Command::new("hc")
                            .args(["send", &target, &msg])
                            .output();
                        match out {
                            Ok(o) if o.status.success() => Ok(format!("Sent to {target}")),
                            Ok(o) => Err(format!(
                                "hc send failed: {}",
                                String::from_utf8_lossy(&o.stderr).trim()
                            )),
                            Err(e) => Err(format!("hc send error: {e}")),
                        }
                    }
                })
                .await;

            let _ = this.update(cx, |app, cx| {
                let msg = match res {
                    Ok(ok) => ok,
                    Err(err) => err,
                };
                app.send_feedback = Some((msg.into(), Instant::now()));
                cx.notify();
            });
        })
        .detach();
    }

    pub(crate) fn vt_frame_for(&self, addr: &str) -> Option<&crate::vt::VtFrame> {
        self.vt_frame
            .as_deref()
            .filter(|f| f.addr == addr)
            .or_else(|| self.vt_frames.get(addr).map(|f| &**f))
    }

    pub(crate) fn pixel_to_cell_for(&self, addr: &str, pos: Point<Pixels>) -> Option<(usize, usize)> {
        let (bounds, cell_w, cell_h, start_row) = self
            .pane_vt_layouts
            .lock()
            .ok()
            .and_then(|g| g.get(addr).copied())
            .or_else(|| {
                (self.focused_addr.as_deref() == Some(addr))
                    .then(|| {
                        self.term_bounds
                            .lock()
                            .ok()
                            .and_then(|g| *g)
                            .map(|b| (b, self.term_cell_w, self.term_cell_h, 0))
                    })
                    .flatten()
            })?;
        let frame = self.vt_frame_for(addr)?;
        if frame.lines.is_empty() {
            return None;
        }
        let rel_x = (f32::from(pos.x - bounds.origin.x) - 10.0).max(0.0);
        let rel_y = (f32::from(pos.y - bounds.origin.y) - 8.0).max(0.0);
        let vis_row = (rel_y / cell_h.max(12.0)).floor() as usize;
        let row = (start_row + vis_row).min(frame.lines.len().saturating_sub(1));
        let max_col = frame.lines[row].plain_cells.len().saturating_sub(1);
        let col = (rel_x / cell_w.max(6.0))
            .floor()
            .clamp(0.0, max_col as f32) as usize;
        Some((row, col))
    }

    pub(crate) fn clear_selection(&mut self) {
        self.selection_addr = None;
        self.selection_anchor = None;
        self.selection_head = None;
        self.selecting_mouse = false;
    }

    pub(crate) fn selection_for(&self, addr: &str) -> Option<((usize, usize), (usize, usize))> {
        (self.selection_addr.as_deref() == Some(addr))
            .then(|| self.normalized_selection())
            .flatten()
    }

    pub(crate) fn normalized_selection(&self) -> Option<((usize, usize), (usize, usize))> {
        let a = self.selection_anchor?;
        let b = self.selection_head?;
        if a == b {
            return None;
        }
        if a.0 < b.0 || (a.0 == b.0 && a.1 <= b.1) {
            Some((a, b))
        } else {
            Some((b, a))
        }
    }

    pub(crate) fn selected_vt_text(&self) -> Option<String> {
        let (start, end) = self.normalized_selection()?;
        let addr = self
            .selection_addr
            .as_deref()
            .or(self.focused_addr.as_deref())?;
        let frame = self.vt_frame_for(addr)?;
        let mut out_lines = Vec::new();
        for r in start.0..=end.0.min(frame.lines.len().saturating_sub(1)) {
            let cells = &frame.lines[r].plain_cells;
            if cells.is_empty() {
                out_lines.push(String::new());
                continue;
            }
            let c0 = if r == start.0 {
                start.1.min(cells.len().saturating_sub(1))
            } else {
                0
            };
            let c1 = if r == end.0 {
                end.1.min(cells.len().saturating_sub(1))
            } else {
                cells.len().saturating_sub(1)
            };
            let mut line = String::new();
            for cell in &cells[c0..=c1] {
                line.push_str(cell);
            }
            out_lines.push(line.trim_end().to_string());
        }
        let joined = out_lines.join("\n");
        if joined.is_empty() {
            None
        } else {
            Some(joined)
        }
    }

    pub(crate) fn copy_selection(&mut self, cx: &mut Context<Self>) -> bool {
        let Some(text) = self.selected_vt_text() else {
            return false;
        };
        let char_len = text.chars().count();
        cx.write_to_clipboard(ClipboardItem::new_string(text));
        self.send_feedback = Some((format!("Copied {char_len} chars").into(), Instant::now()));
        cx.notify();
        true
    }

    pub(crate) fn deliver_paste_text(&mut self, text: &str, cx: &mut Context<Self>) {
        self.flow.paste(text);
        self.flow_score.paste(text);
        let (_, bracketed_paste, _, _) = self.live_terminal.modes();
        let payload = if bracketed_paste {
            format!("\x1b[200~{text}\x1b[201~").into_bytes()
        } else {
            text.as_bytes().to_vec()
        };
        self.send_pty_bytes(&payload, cx);
    }

    pub(crate) fn paste_clipboard_into(
        &mut self,
        target_addr: Option<String>,
        cx: &mut Context<Self>,
    ) {
        let Some(item) = cx.read_from_clipboard() else {
            return;
        };
        let image = item.entries().iter().find_map(|e| match e {
            ClipboardEntry::Image(img) => Some(img),
            _ => None,
        });
        let text = if let Some(text) = item.text() {
            text
        } else if let Some(image) = image {
            // A PTY carries only text, so paste the path of a saved copy. Agents attach it.
            let target = target_addr.as_deref().or(self.focused_addr.as_deref());
            let saved = if target.is_some_and(|a| a.contains('/')) {
                Err("Image paste works only in local terminals".to_string())
            } else {
                save_pasted_image(image).map_err(|e| format!("Image paste failed: {e}"))
            };
            match saved {
                Ok(path) => path.display().to_string(),
                Err(msg) => {
                    self.send_feedback = Some((msg.into(), Instant::now()));
                    cx.notify();
                    return;
                }
            }
        } else {
            return;
        };
        if let Some(addr) = target_addr
            && self.focused_addr.as_deref() != Some(addr.as_str())
        {
            self.focus_session(addr, cx);
        }
        let Some(cur) = self.focused_addr.clone() else {
            return;
        };
        if self.live_terminal.is_attached(&cur) {
            self.pending_paste = None;
            self.deliver_paste_text(&text, cx);
        } else {
            self.pending_paste = Some((cur, text));
            self.send_feedback = Some(("Pasting on PTY attach…".into(), Instant::now()));
            self.sync_live_screen_target();
            cx.notify();
        }
    }

    pub(crate) fn select_word_at(&mut self, addr: &str, row: usize, col: usize) {
        let range = {
            let Some(frame) = self.vt_frame_for(addr) else {
                return;
            };
            let Some(vt_row) = frame.lines.get(row) else {
                return;
            };
            if vt_row.plain_cells.is_empty() {
                return;
            }
            let idx = col.min(vt_row.plain_cells.len() - 1);
            let is_word = |s: &str| {
                s.chars()
                    .next()
                    .is_some_and(|c| c.is_alphanumeric() || matches!(c, '_' | '-' | '.' | '/' | ':' | '@'))
            };
            if !is_word(&vt_row.plain_cells[idx]) {
                (idx, idx)
            } else {
                let mut start = idx;
                while start > 0 && is_word(&vt_row.plain_cells[start - 1]) {
                    start -= 1;
                }
                let mut end = idx;
                while end + 1 < vt_row.plain_cells.len() && is_word(&vt_row.plain_cells[end + 1]) {
                    end += 1;
                }
                (start, end)
            }
        };
        self.selection_addr = Some(addr.to_string());
        self.selection_anchor = Some((row, range.0));
        self.selection_head = Some((row, range.1));
    }

    pub(crate) fn handle_vt_mouse_down(
        &mut self,
        addr: &str,
        ev: &MouseDownEvent,
        cx: &mut Context<Self>,
    ) {
        let Some((r, c)) = self.pixel_to_cell_for(addr, ev.position) else {
            return;
        };
        // Ctrl+click opens a link, as in other terminals.
        if ev.modifiers.control {
            let link = self.vt_frame_for(addr).and_then(|f| {
                let row = &f.lines.get(r)?.plain_cells;
                let next = f.lines.get(r + 1).map(|l| l.plain_cells.as_slice());
                crate::vt::link_at(row, next, c, &self.live_terminal.osc_links())
            });
            if let Some(url) = link {
                let opened = std::process::Command::new("xdg-open")
                    .arg(&url)
                    .stdout(std::process::Stdio::null())
                    .stderr(std::process::Stdio::null())
                    .spawn()
                    .map(|mut child| std::thread::spawn(move || child.wait()))
                    .is_ok();
                let note = if opened { "Opened" } else { "Could not open" };
                self.send_feedback = Some((format!("{note} {url}").into(), Instant::now()));
                cx.notify();
                return;
            }
        }
        // A program that tracks the mouse gets the click; Shift+drag keeps Fovea's selection.
        if !ev.modifiers.shift && self.live_terminal.send_mouse(addr, 0, c, r, true) {
            self.clear_selection();
            self.mouse_forward_cell = Some((r, c));
            cx.notify();
            return;
        }
        let now = Instant::now();
        let clicks = match self.last_click {
            Some((prev_t, pr, pc, count))
                if now.duration_since(prev_t) < Duration::from_millis(380)
                    && pr == r
                    && pc == c =>
            {
                (count % 3) + 1
            }
            _ => 1,
        };
        self.last_click = Some((now, r, c, clicks));
        self.selection_addr = Some(addr.to_string());
        if clicks == 2 {
            self.select_word_at(addr, r, c);
            self.selecting_mouse = false;
        } else if clicks == 3 {
            if let Some(frame) = self.vt_frame_for(addr)
                && let Some(row_data) = frame.lines.get(r)
            {
                let end_c = row_data.plain_cells.len().saturating_sub(1);
                self.selection_anchor = Some((r, 0));
                self.selection_head = Some((r, end_c));
            }
            self.selecting_mouse = false;
        } else {
            self.selection_anchor = Some((r, c));
            self.selection_head = Some((r, c));
            self.selecting_mouse = true;
        }
        cx.notify();
    }

    pub(crate) fn handle_vt_mouse_move(
        &mut self,
        addr: &str,
        ev: &MouseMoveEvent,
        cx: &mut Context<Self>,
    ) {
        if let Some(last) = self.mouse_forward_cell {
            cx.stop_propagation();
            if ev.pressed_button != Some(MouseButton::Left) {
                // The button came up outside the terminal: finish the click there.
                self.mouse_forward_cell = None;
                self.live_terminal.send_mouse(addr, 0, last.1, last.0, false);
                return;
            }
            if let Some((r, c)) = self.pixel_to_cell_for(addr, ev.position)
                && last != (r, c)
                && self.live_terminal.send_mouse(addr, 32, c, r, true)
            {
                self.mouse_forward_cell = Some((r, c));
            }
            return;
        }
        if !self.selecting_mouse || self.selection_addr.as_deref() != Some(addr) {
            return;
        }
        cx.stop_propagation();
        if let Some((r, c)) = self.pixel_to_cell_for(addr, ev.position)
            && self.selection_head != Some((r, c))
        {
            self.selection_head = Some((r, c));
            cx.notify();
        }
    }

    pub(crate) fn handle_vt_mouse_up(
        &mut self,
        addr: &str,
        focus_if_empty_click: bool,
        cx: &mut Context<Self>,
    ) {
        if let Some((r, c)) = self.mouse_forward_cell.take() {
            self.live_terminal.send_mouse(addr, 0, c, r, false);
            return;
        }
        if self.selecting_mouse {
            self.selecting_mouse = false;
            if self.selection_anchor == self.selection_head {
                self.clear_selection();
                if focus_if_empty_click && self.focused_addr.as_deref() != Some(addr) {
                    self.focus_session(addr.to_string(), cx);
                    return;
                }
            }
            cx.notify();
        }
    }

    pub(crate) fn handle_vt_right_click(
        &mut self,
        paste_target: Option<String>,
        cx: &mut Context<Self>,
    ) {
        if self.selected_vt_text().is_some() {
            if self.copy_selection(cx) {
                self.clear_selection();
            }
        } else {
            self.paste_clipboard_into(paste_target, cx);
        }
    }

    pub(crate) fn claim_terminal_focus(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        window.focus(&self.focus_handle, cx);
        if self.settings_open {
            self.settings_open = false;
            cx.notify();
        }
    }

    pub(crate) fn refresh_project_slash_cmds_for(&mut self, addr: &str) {
        let Some(cwd) = self
            .nodes
            .iter()
            .find(|n| n.address == addr && !n.is_chrome())
            .map(|n| n.cwd.to_string())
        else {
            return;
        };
        if cwd != self.project_slash_cmds.0 {
            let loaded = load_project_slash_commands(&cwd);
            self.project_slash_cmds = (cwd, loaded);
        }
    }

    pub(crate) fn merged_slash_commands(&self) -> Vec<SlashCmd> {
        let mut seen: HashSet<String> = HashSet::new();
        let mut merged = Vec::with_capacity(self.project_slash_cmds.1.len() + self.global_slash_cmds.len());
        for cmd in self
            .project_slash_cmds
            .1
            .iter()
            .chain(self.global_slash_cmds.iter())
        {
            if seen.insert(cmd.name.to_string()) {
                merged.push(cmd.clone());
            }
        }
        merged
    }

    pub(crate) fn active_trm_at_completions(
        &self,
    ) -> Option<(String, Vec<(String, SharedString, SharedString, EffectiveStatus)>)> {
        if !self.trm_open {
            return None;
        }
        let trimmed = self.input_text.trim_start();
        if !trimmed.starts_with('@') || trimmed.chars().any(char::is_whitespace) {
            return None;
        }
        let q = trimmed.trim_start_matches('@').to_lowercase();
        let mut matches: Vec<(String, SharedString, SharedString, EffectiveStatus)> = self
            .nodes
            .iter()
            .filter(|n| !n.is_chrome())
            .filter(|n| {
                q.is_empty()
                    || n.label.to_lowercase().contains(&q)
                    || n.address.to_lowercase().contains(&q)
                    || n.workspace.to_lowercase().contains(&q)
            })
            .map(|n| {
                (
                    n.address.clone(),
                    n.label.clone(),
                    n.workspace.clone(),
                    n.effective_status(),
                )
            })
            .collect();
        matches.truncate(8);
        if matches.is_empty() {
            None
        } else {
            Some((trimmed.to_string(), matches))
        }
    }

    pub(crate) fn active_trm_slash_completions(&self) -> Option<(String, Vec<SlashCmd>)> {
        if !self.trm_open {
            return None;
        }
        if self.input_text.ends_with(char::is_whitespace) {
            return None;
        }
        let last_tok = self.input_text.split_whitespace().last()?;
        if !last_tok.starts_with('/') {
            return None;
        }
        let after = last_tok.trim_start_matches('/');
        if !after
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | ':' | '.'))
        {
            return None;
        }
        let merged = self.merged_slash_commands();
        let matches = filter_slash_commands(&merged, last_tok, 8);
        if matches.is_empty() {
            None
        } else {
            Some((last_tok.to_string(), matches))
        }
    }

    pub(crate) fn apply_trm_at_completion(&mut self, label: &str, addr: &str, cx: &mut Context<Self>) {
        let token = if !label.is_empty() && !label.chars().any(char::is_whitespace) {
            label
        } else {
            addr
        };
        self.input_text = format!("@{token} ");
        self.slash_selected = 0;
        cx.notify();
    }

    pub(crate) fn apply_trm_slash_completion(&mut self, typed: &str, chosen: &str, cx: &mut Context<Self>) {
        if let Some(prefix_stripped) = self.input_text.strip_suffix(typed) {
            self.input_text = format!("{prefix_stripped}{chosen} ");
        } else {
            self.input_text.push_str(chosen);
            self.input_text.push(' ');
        }
        self.slash_selected = 0;
        cx.notify();
    }

    pub(crate) fn on_toggle_trm(&mut self, _: &ToggleTrm, _window: &mut Window, cx: &mut Context<Self>) {
        self.trm_open = !self.trm_open;
        if self.trm_open {
            self.quick_find_open = false;
        }
        self.slash_selected = 0;
        cx.notify();
    }

    pub(crate) fn on_toggle_quick_find(
        &mut self,
        _: &ToggleQuickFind,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.quick_find_open = !self.quick_find_open;
        if self.quick_find_open {
            self.quick_find_query.clear();
            self.quick_find_selected = 0;
            self.trm_open = false;
        }
        cx.notify();
    }

    pub(crate) fn fuzzy_subseq_score(haystack: &str, needle: &str) -> Option<i32> {
        if needle.is_empty() {
            return Some(0);
        }
        if haystack == needle {
            return Some(200);
        }
        if haystack.starts_with(needle) {
            return Some(120);
        }
        if haystack.contains(needle) {
            return Some(80);
        }
        let mut needle_chars = needle.chars().peekable();
        let mut consecutive = 0_i32;
        let mut bonus = 0_i32;
        for ch in haystack.chars() {
            if needle_chars.peek() == Some(&ch) {
                needle_chars.next();
                consecutive += 1;
                bonus += consecutive * 3;
                if needle_chars.peek().is_none() {
                    return Some(30 + bonus);
                }
            } else {
                consecutive = 0;
            }
        }
        None
    }

    pub(crate) fn quick_find_matches(&self) -> Vec<CarouselNode> {
        let query = self.quick_find_query.trim().to_ascii_lowercase();
        let status_rank = |st: EffectiveStatus| -> u8 {
            match st {
                EffectiveStatus::Waiting => 0,
                EffectiveStatus::Working => 1,
                EffectiveStatus::Done => 2,
            }
        };
        if query.is_empty() {
            let mut all = self.nodes.clone();
            all.sort_by(|a, b| {
                a.is_chrome()
                    .cmp(&b.is_chrome())
                    .then_with(|| {
                        status_rank(a.effective_status())
                            .cmp(&status_rank(b.effective_status()))
                    })
                    .then_with(|| {
                        a.label
                            .to_ascii_lowercase()
                            .cmp(&b.label.to_ascii_lowercase())
                    })
            });
            return all;
        }

        let tokens: Vec<&str> = query.split_whitespace().collect();
        let mut scored: Vec<(i32, CarouselNode)> = self
            .nodes
            .iter()
            .filter_map(|n| {
                let label_lc = n.label.to_ascii_lowercase();
                let addr_lc = n.address.to_ascii_lowercase();
                let ws_lc = n.workspace.to_ascii_lowercase();
                let kind_lc = n.kind_badge().0.to_ascii_lowercase();
                let st = n.effective_status();
                let status_lc = st.label().to_ascii_lowercase();

                let mut total = 0_i32;
                for tok in &tokens {
                    let best = [
                        Self::fuzzy_subseq_score(&label_lc, tok).map(|s| s + 20),
                        Self::fuzzy_subseq_score(&addr_lc, tok).map(|s| s + 15),
                        Self::fuzzy_subseq_score(&ws_lc, tok).map(|s| s + 8),
                        Self::fuzzy_subseq_score(&kind_lc, tok).map(|s| s + 4),
                        Self::fuzzy_subseq_score(&status_lc, tok),
                    ]
                    .into_iter()
                    .flatten()
                    .max()?;
                    total += best;
                }
                let prio = match st {
                    EffectiveStatus::Waiting => 12,
                    EffectiveStatus::Working => 5,
                    EffectiveStatus::Done => 0,
                };
                Some((total + prio, n.clone()))
            })
            .collect();

        scored.sort_by(|a, b| {
            b.0.cmp(&a.0)
                .then_with(|| {
                    status_rank(a.1.effective_status())
                        .cmp(&status_rank(b.1.effective_status()))
                })
                .then_with(|| {
                    a.1.label
                        .to_ascii_lowercase()
                        .cmp(&b.1.label.to_ascii_lowercase())
                })
        });
        scored.into_iter().map(|(_, n)| n).collect()
    }

    pub(crate) fn send_pty_bytes(&mut self, bytes: &[u8], cx: &mut Context<Self>) {
        self.clear_selection();
        self.live_terminal.reset_scrollback();
        if !self.live_terminal.send_bytes(bytes) {
            self.send_feedback = Some(("Connecting live PTY…".into(), Instant::now()));
            self.sync_live_screen_target();
            cx.notify();
        }
    }

    pub(crate) fn on_key_down(&mut self, ev: &KeyDownEvent, _window: &mut Window, cx: &mut Context<Self>) {
        let mods = &ev.keystroke.modifiers;
        let key = ev.keystroke.key.as_str();

        if self.settings_open {
            if key == "escape" && !mods.alt && !mods.control && !mods.platform {
                self.settings_open = false;
                cx.stop_propagation();
                cx.notify();
            }
            return;
        }

        if self.quick_find_open {
            if mods.alt || mods.platform || mods.function {
                return;
            }
            if mods.control && key == "p" {
                // Let the ToggleQuickFind keybinding close the palette cleanly.
                return;
            }
            let matches = self.quick_find_matches();
            if mods.control {
                match key {
                    "n" if !matches.is_empty() => {
                        self.quick_find_selected = (self.quick_find_selected + 1) % matches.len();
                        cx.notify();
                    }
                    "k" if !matches.is_empty() => {
                        self.quick_find_selected =
                            (self.quick_find_selected + matches.len() - 1) % matches.len();
                        cx.notify();
                    }
                    "u" => {
                        self.quick_find_query.clear();
                        self.quick_find_selected = 0;
                        cx.notify();
                    }
                    "v" => {
                        if let Some(item) = cx.read_from_clipboard()
                            && let Some(text) = item.text()
                        {
                            self.quick_find_query.push_str(&text.replace('\n', " "));
                            self.quick_find_selected = 0;
                            cx.notify();
                        }
                    }
                    _ => {}
                }
                cx.stop_propagation();
                return;
            }

            match key {
                "down" if !matches.is_empty() => {
                    self.quick_find_selected = (self.quick_find_selected + 1) % matches.len();
                    cx.notify();
                }
                "up" if !matches.is_empty() => {
                    self.quick_find_selected =
                        (self.quick_find_selected + matches.len() - 1) % matches.len();
                    cx.notify();
                }
                "enter" | "tab" => {
                    self.quick_find_open = false;
                    self.quick_find_query.clear();
                    let sel = self.quick_find_selected.min(matches.len().saturating_sub(1));
                    self.quick_find_selected = 0;
                    if let Some(node) = matches.get(sel) {
                        self.focus_session(node.address.clone(), cx);
                    } else {
                        cx.notify();
                    }
                }
                "escape" => {
                    self.quick_find_open = false;
                    self.quick_find_query.clear();
                    self.quick_find_selected = 0;
                    cx.notify();
                }
                "backspace" => {
                    self.quick_find_query.pop();
                    self.quick_find_selected = 0;
                    cx.notify();
                }
                "space" => {
                    self.quick_find_query.push(' ');
                    self.quick_find_selected = 0;
                    cx.notify();
                }
                _ => {
                    if let Some(ch) = &ev.keystroke.key_char
                        && ch.chars().all(|c| !c.is_control())
                    {
                        self.quick_find_query.push_str(ch);
                        self.quick_find_selected = 0;
                        cx.notify();
                    }
                }
            }
            cx.stop_propagation();
            return;
        }

        if self.overview_mode {
            return;
        }
        let is_fn_key = matches!(
            key,
            "f1" | "f2"
                | "f3"
                | "f4"
                | "f5"
                | "f6"
                | "f7"
                | "f8"
                | "f9"
                | "f10"
                | "f11"
                | "f12"
        );
        if mods.alt || mods.platform || (mods.function && !is_fn_key) {
            return;
        }
        let focused_is_herdr = self
            .focused_addr
            .as_deref()
            .is_some_and(|a| !a.starts_with("tab:"));
        if !focused_is_herdr {
            return;
        }

        if self.trm_open {
            if mods.control {
                match key {
                    "v" => {
                        if let Some(item) = cx.read_from_clipboard()
                            && let Some(text) = item.text()
                        {
                            self.input_text.push_str(&text.replace('\n', " "));
                            self.slash_selected = 0;
                            cx.notify();
                        }
                    }
                    "u" => {
                        self.input_text.clear();
                        self.slash_selected = 0;
                        cx.notify();
                    }
                    _ => {}
                }
                cx.stop_propagation();
                return;
            }

            if let Some((_, at_matches)) = self.active_trm_at_completions() {
                match key {
                    "down" => {
                        self.slash_selected = (self.slash_selected + 1) % at_matches.len();
                        cx.stop_propagation();
                        cx.notify();
                        return;
                    }
                    "up" => {
                        self.slash_selected =
                            (self.slash_selected + at_matches.len() - 1) % at_matches.len();
                        cx.stop_propagation();
                        cx.notify();
                        return;
                    }
                    "tab" => {
                        let sel = self.slash_selected.min(at_matches.len() - 1);
                        let (addr, label, _, _) = &at_matches[sel];
                        self.apply_trm_at_completion(label.as_ref(), addr, cx);
                        cx.stop_propagation();
                        return;
                    }
                    _ => {}
                }
            } else if let Some((typed, slash_matches)) = self.active_trm_slash_completions() {
                match key {
                    "down" => {
                        self.slash_selected = (self.slash_selected + 1) % slash_matches.len();
                        cx.stop_propagation();
                        cx.notify();
                        return;
                    }
                    "up" => {
                        self.slash_selected =
                            (self.slash_selected + slash_matches.len() - 1) % slash_matches.len();
                        cx.stop_propagation();
                        cx.notify();
                        return;
                    }
                    "tab" => {
                        let sel = self.slash_selected.min(slash_matches.len() - 1);
                        let chosen = slash_matches[sel].name.to_string();
                        self.apply_trm_slash_completion(&typed, &chosen, cx);
                        cx.stop_propagation();
                        return;
                    }
                    _ => {}
                }
            }

            match key {
                "enter" => {
                    if !self.input_text.trim().is_empty() {
                        self.submit_input(cx);
                    }
                    self.trm_open = false;
                    self.slash_selected = 0;
                    cx.notify();
                }
                "backspace" => {
                    self.input_text.pop();
                    self.slash_selected = 0;
                    cx.notify();
                }
                "escape" => {
                    if !self.input_text.is_empty() {
                        self.input_text.clear();
                    } else {
                        self.trm_open = false;
                    }
                    self.slash_selected = 0;
                    cx.notify();
                }
                "space" => {
                    self.input_text.push(' ');
                    self.slash_selected = 0;
                    cx.notify();
                }
                _ => {
                    if let Some(ch) = &ev.keystroke.key_char
                        && ch.chars().all(|c| !c.is_control())
                    {
                        self.input_text.push_str(ch);
                        self.slash_selected = 0;
                        cx.notify();
                    }
                }
            }
            cx.stop_propagation();
            return;
        }

        if (mods.control && key.eq_ignore_ascii_case("c")) || (mods.control && key == "insert") {
            if mods.shift || key == "insert" || self.selected_vt_text().is_some() {
                if self.copy_selection(cx) {
                    self.clear_selection();
                }
                cx.stop_propagation();
                return;
            }
        }

        if (mods.control && key.eq_ignore_ascii_case("v")) || (mods.shift && key == "insert") {
            self.paste_clipboard_into(None, cx);
            cx.stop_propagation();
            return;
        }

        let (kitty_flags, _, app_cursor, modify_other_keys) = self.live_terminal.modes();
        if let Some(bytes) = encode_pty_key_down(ev, kitty_flags, app_cursor, modify_other_keys) {
            self.flow.key(key);
            self.flow_score.key();
            self.send_pty_bytes(&bytes, cx);
            cx.stop_propagation();
        }
    }

    pub(crate) fn on_key_up(&mut self, ev: &KeyUpEvent, _window: &mut Window, cx: &mut Context<Self>) {
        if self.overview_mode || self.trm_open || self.quick_find_open {
            return;
        }
        let mods = &ev.keystroke.modifiers;
        let is_fn_key = matches!(
            ev.keystroke.key.as_str(),
            "f1" | "f2"
                | "f3"
                | "f4"
                | "f5"
                | "f6"
                | "f7"
                | "f8"
                | "f9"
                | "f10"
                | "f11"
                | "f12"
        );
        if mods.alt || mods.platform || (mods.function && !is_fn_key) {
            return;
        }
        if !self
            .focused_addr
            .as_deref()
            .is_some_and(|a| !a.starts_with("tab:"))
        {
            return;
        }
        let (kitty_flags, _, _, _) = self.live_terminal.modes();
        if let Some(bytes) = encode_pty_key_up(ev, kitty_flags) {
            self.send_pty_bytes(&bytes, cx);
            cx.stop_propagation();
        }
    }

    pub(crate) fn on_escape(&mut self, _: &EscapeAction, _window: &mut Window, cx: &mut Context<Self>) {
        if self.settings_open {
            self.settings_open = false;
            cx.notify();
        } else if self.quick_find_open {
            self.quick_find_open = false;
            self.quick_find_query.clear();
            self.quick_find_selected = 0;
            cx.notify();
        } else if self.overview_mode {
            self.overview_mode = false;
            cx.notify();
        } else if self.curtain_down {
            self.curtain_down = false;
            cx.notify();
        } else {
            self.focused_addr = None;
            self.sync_live_screen_target();
            self.recompute_carousel_targets();
            cx.notify();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::FoveaApp;

    #[test]
    fn fuzzy_subseq_score_ranks_exact_prefix_substring_and_subsequence() {
        let exact = FoveaApp::fuzzy_subseq_score("fovea", "fovea").unwrap();
        let prefix = FoveaApp::fuzzy_subseq_score("fovea-cockpit", "fovea").unwrap();
        let substr = FoveaApp::fuzzy_subseq_score("my-fovea-app", "fovea").unwrap();
        let subseq = FoveaApp::fuzzy_subseq_score("f_o_v_e_a", "fovea").unwrap();

        assert!(exact > prefix);
        assert!(prefix > substr);
        assert!(substr > subseq);
        assert_eq!(FoveaApp::fuzzy_subseq_score("horizon", "fovea"), None);
    }
}

use std::{
    collections::{HashMap, HashSet, VecDeque},
    io::{BufRead, BufReader, BufWriter, Read, Write},
    sync::mpsc,
    num::NonZeroU16,
    process::{ChildStdin, ChildStdout, Command, Stdio},
    sync::{
        Arc, Condvar, Mutex,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant},
};

use gpui::{
    App, Bounds, Font, FontStyle, FontWeight, Hsla, KeyDownEvent, KeyUpEvent, Pixels,
    SharedString, TextAlign, TextRun, UnderlineStyle, Window, fill, point, px, rgb, size,
};

pub(crate) fn fit_vt_cell_layout(
    bounds_w: f32,
    cols: usize,
    preferred_px: f32,
    min_px: f32,
    mono_family: SharedString,
    window: &mut Window,
) -> (f32, f32, f32, Font) {
    let base_font = crate::fonts::terminal_mono_font(mono_family);
    let (mut cell_w, mut cell_h) = crate::fonts::measure_mono_cell(window, &base_font, preferred_px);
    let mut font_size = preferred_px;
    let usable_w = (bounds_w - 20.0).max(80.0);
    let needed_w = cols.max(40) as f32 * cell_w;
    if needed_w > usable_w && preferred_px > min_px {
        let scaled = (preferred_px * (usable_w / needed_w)).clamp(min_px, preferred_px);
        if (scaled - preferred_px).abs() > 0.25 {
            font_size = scaled;
            let (nw, nh) = crate::fonts::measure_mono_cell(window, &base_font, font_size);
            cell_w = nw;
            cell_h = nh;
        }
    }
    (font_size, cell_w, cell_h, base_font)
}

pub(crate) fn vt_start_row(
    bounds: Bounds<Pixels>,
    frame: &VtFrame,
    cell_h: f32,
    bottom_anchor: bool,
) -> usize {
    if !bottom_anchor {
        return 0;
    }
    let origin_y = f32::from(bounds.origin.y) + 8.0;
    let max_bottom = f32::from(bounds.bottom());
    let visible_rows = (((max_bottom - origin_y - 6.0).max(cell_h)) / cell_h.max(1.0))
        .floor()
        .max(1.0) as usize;
    let last_nonempty = frame
        .lines
        .iter()
        .rposition(|row| row.plain_cells.iter().any(|c| !c.trim().is_empty()))
        .unwrap_or(0);
    let last_active = last_nonempty
        .max(frame.cursor.0 as usize)
        .min(frame.lines.len().saturating_sub(1));
    (last_active + 1).saturating_sub(visible_rows)
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn paint_vt_frame(
    bounds: Bounds<Pixels>,
    frame_opt: Option<&VtFrame>,
    fallback_msg: &SharedString,
    font_size: f32,
    cell_w: f32,
    cell_h: f32,
    base_font: &Font,
    selection: Option<((usize, usize), (usize, usize))>,
    bottom_anchor: bool,
    window: &mut Window,
    cx: &mut App,
) {
    window.paint_quad(fill(bounds, rgb(0x13161b)));
    let origin_x = f32::from(bounds.origin.x) + 10.0;
    let origin_y = f32::from(bounds.origin.y) + 8.0;
    let max_bottom = f32::from(bounds.bottom());

    let Some(frame) = frame_opt else {
        let run = TextRun {
            len: fallback_msg.len(),
            font: base_font.clone(),
            color: rgb(0x7f849c).into(),
            background_color: None,
            underline: None,
            strikethrough: None,
        };
        let shaped = window
            .text_system()
            .shape_line(fallback_msg.clone(), px(font_size), &[run], None);
        let _ = shaped.paint(
            point(px(origin_x), px(origin_y)),
            px(cell_h),
            TextAlign::Left,
            None,
            window,
            cx,
        );
        return;
    };

    let start_row = vt_start_row(bounds, frame, cell_h, bottom_anchor);

    let sel_bg = Hsla::from(rgb(0x3e4451)).alpha(0.78);
    for (r_idx, vt_row) in frame.lines.iter().enumerate().skip(start_row) {
        let vis_row = r_idx - start_row;
        let row_y = origin_y + vis_row as f32 * cell_h;
        if row_y > max_bottom - 2.0 {
            break;
        }
        let row_origin = point(px(origin_x), px(row_y));

        if !vt_row.text.is_empty() && !vt_row.spans.is_empty() {
            let runs: Vec<TextRun> = vt_row
                .spans
                .iter()
                .map(|sp| {
                    let mut f = base_font.clone();
                    if sp.bold {
                        f.weight = FontWeight::BOLD;
                    }
                    if sp.italic {
                        f.style = FontStyle::Italic;
                    }
                    TextRun {
                        len: sp.byte_len,
                        font: f,
                        color: sp.fg,
                        background_color: sp.bg,
                        underline: sp.underline.then_some(UnderlineStyle {
                            thickness: px(1.0),
                            color: Some(sp.fg),
                            wavy: false,
                        }),
                        strikethrough: None,
                    }
                })
                .collect();
            let shaped = window.text_system().shape_line(
                vt_row.text.clone(),
                px(font_size),
                &runs,
                Some(px(cell_w)),
            );
            let _ = shaped.paint_background(
                row_origin,
                px(cell_h),
                TextAlign::Left,
                None,
                window,
                cx,
            );

            if let Some((s_start, s_end)) = selection
                && r_idx >= s_start.0
                && r_idx <= s_end.0
            {
                let c0 = if r_idx == s_start.0 { s_start.1 } else { 0 };
                let c1 = if r_idx == s_end.0 {
                    s_end.1 + 1
                } else {
                    vt_row.plain_cells.len().max(1)
                };
                if c1 > c0 {
                    window.paint_quad(fill(
                        Bounds::new(
                            point(px(origin_x + c0 as f32 * cell_w), px(row_y)),
                            size(px((c1 - c0) as f32 * cell_w), px(cell_h)),
                        ),
                        sel_bg,
                    ));
                }
            }

            let _ = shaped.paint(
                row_origin,
                px(cell_h),
                TextAlign::Left,
                None,
                window,
                cx,
            );
        }
    }

    if frame.cursor_visible && frame.scrollback_offset == 0 {
        let (cr, cc) = frame.cursor;
        if (cr as usize) >= start_row {
            let vis_cr = (cr as usize) - start_row;
            let cx_px = origin_x + cc as f32 * cell_w;
            let cy_px = origin_y + vis_cr as f32 * cell_h;
            if cy_px + cell_h <= max_bottom + 2.0 {
                window.paint_quad(fill(
                    Bounds::new(
                        point(px(cx_px), px(cy_px + 2.0)),
                        size(px(2.5), px(cell_h - 4.0)),
                    ),
                    Hsla::from(rgb(0x61afef)).alpha(0.95),
                ));
            }
        }
    }
}

pub(crate) const FRAME_DATA: u8 = 0;
pub(crate) const FRAME_CREDIT: u8 = 1;
pub(crate) const FRAME_CLOSE: u8 = 2;
pub(crate) const FRAME_RESIZE: u8 = 3;
pub(crate) const FRAME_FOCUS: u8 = 4;

#[derive(Clone)]
pub(crate) struct VtSpan {
    pub(crate) byte_len: usize,
    pub(crate) fg: Hsla,
    pub(crate) bg: Option<Hsla>,
    pub(crate) bold: bool,
    pub(crate) italic: bool,
    pub(crate) underline: bool,
}

#[derive(Clone)]
pub(crate) struct VtRow {
    pub(crate) text: SharedString,
    pub(crate) spans: Vec<VtSpan>,
    pub(crate) plain_cells: Vec<String>,
}

#[derive(Clone)]
pub(crate) struct VtFrame {
    pub(crate) addr: String,
    pub(crate) lines: Vec<VtRow>,
    pub(crate) cursor: (u16, u16),
    pub(crate) cursor_visible: bool,
    pub(crate) scrollback_offset: usize,
    pub(crate) prompt_tail_text: SharedString,
    pub(crate) rev: u64,
}

pub(crate) fn ansi_idx_to_rgb(idx: u8) -> u32 {
    const PALETTE_16: [u32; 16] = [
        0x21252b, // 0 black
        0xe06c75, // 1 red
        0x98c379, // 2 green
        0xe5c07b, // 3 yellow
        0x61afef, // 4 blue
        0xc678dd, // 5 magenta
        0x56b6c2, // 6 cyan
        0xabb2bf, // 7 white
        0x5c6370, // 8 bright black
        0xe06c75, // 9 bright red
        0x98c379, // 10 bright green
        0xe5c07b, // 11 bright yellow
        0x61afef, // 12 bright blue
        0xc678dd, // 13 bright magenta
        0x56b6c2, // 14 bright cyan
        0xffffff, // 15 bright white
    ];
    if idx < 16 {
        return PALETTE_16[idx as usize];
    }
    if idx < 232 {
        let c = idx - 16;
        let r_i = c / 36;
        let g_i = (c % 36) / 6;
        let b_i = c % 6;
        let map = |v: u8| if v == 0 { 0u32 } else { (55 + v as u32 * 40).min(255) };
        return (map(r_i) << 16) | (map(g_i) << 8) | map(b_i);
    }
    let v = (8 + (idx - 232) as u32 * 10).min(255);
    (v << 16) | (v << 8) | v
}

pub(crate) fn vt_color_to_hsla(c: vt100::Color, is_fg: bool) -> Hsla {
    match c {
        vt100::Color::Default => {
            if is_fg {
                rgb(0xd4dae6).into()
            } else {
                rgb(0x13161b).into()
            }
        }
        vt100::Color::Idx(i) => rgb(ansi_idx_to_rgb(i)).into(),
        vt100::Color::Rgb(r, g, b) => {
            rgb(((r as u32) << 16) | ((g as u32) << 8) | (b as u32)).into()
        }
    }
}

pub(crate) fn push_vt_span(
    spans: &mut Vec<VtSpan>,
    byte_len: usize,
    fg: Hsla,
    bg: Option<Hsla>,
    bold: bool,
    italic: bool,
    underline: bool,
) {
    if byte_len == 0 {
        return;
    }
    if let Some(last) = spans.last_mut()
        && last.fg == fg
        && last.bg == bg
        && last.bold == bold
        && last.italic == italic
        && last.underline == underline
    {
        last.byte_len += byte_len;
    } else {
        spans.push(VtSpan {
            byte_len,
            fg,
            bg,
            bold,
            italic,
            underline,
        });
    }
}

pub(crate) fn snapshot_vt_screen(addr: &str, parser: &vt100::Parser, rev: u64) -> VtFrame {
    let screen = parser.screen();
    let (rows_nz, cols_nz) = screen.size();
    let rows = rows_nz.get();
    let cols = cols_nz.get();
    let mut lines = Vec::with_capacity(rows as usize);
    let mut tail_rows: Vec<String> = Vec::with_capacity(rows as usize);
    let default_fg: Hsla = rgb(0xd4dae6).into();

    for r in 0..rows {
        let mut row_text = String::with_capacity(cols as usize);
        let mut spans: Vec<VtSpan> = Vec::new();
        let mut plain_cells: Vec<String> = Vec::with_capacity(cols as usize);
        let mut row_plain = String::with_capacity(cols as usize);

        for c in 0..cols {
            let Some(cell) = screen.cell(r, c) else {
                plain_cells.push(" ".to_string());
                row_text.push(' ');
                row_plain.push(' ');
                push_vt_span(&mut spans, 1, default_fg, None, false, false, false);
                continue;
            };
            if cell.is_wide_continuation() {
                plain_cells.push(String::new());
                // Keep column advance aligned with the 2-column glyph in `row_text`.
                row_text.push(' ');
                let prev_bg = spans.last().and_then(|sp| sp.bg);
                push_vt_span(&mut spans, 1, default_fg, prev_bg, false, false, false);
                continue;
            }
            let raw_contents = cell.contents();
            let piece: &str = if raw_contents.is_empty() {
                " "
            } else {
                &raw_contents
            };
            let clean_piece: String;
            let piece_str = if piece.contains(['\n', '\r', '\0']) {
                clean_piece = piece.replace(['\n', '\r', '\0'], " ");
                clean_piece.as_str()
            } else {
                piece
            };
            let piece_str = if crate::demo::redacting() {
                crate::demo::redact_cell(piece_str).unwrap_or(piece_str)
            } else {
                piece_str
            };
            plain_cells.push(piece_str.to_string());
            row_plain.push_str(piece_str);

            let inv = cell.inverse();
            let mut fg = if inv {
                vt_color_to_hsla(cell.bgcolor(), false)
            } else {
                vt_color_to_hsla(cell.fgcolor(), true)
            };
            let bg = if inv {
                Some(vt_color_to_hsla(cell.fgcolor(), true))
            } else if !matches!(cell.bgcolor(), vt100::Color::Default) {
                Some(vt_color_to_hsla(cell.bgcolor(), false))
            } else {
                None
            };
            if cell.dim() {
                fg = fg.alpha(0.62);
            }
            let bold = cell.bold();
            let italic = cell.italic();
            let underline = cell.underline();
            let byte_len = piece_str.len();
            row_text.push_str(piece_str);

            push_vt_span(&mut spans, byte_len, fg, bg, bold, italic, underline);
        }
        tail_rows.push(row_plain.trim_end().to_string());
        lines.push(VtRow {
            text: row_text.into(),
            spans,
            plain_cells,
        });
    }

    let tail_start = tail_rows.len().saturating_sub(24);
    let prompt_tail_text: SharedString = tail_rows[tail_start..].join("\n").into();

    VtFrame {
        addr: addr.to_string(),
        lines,
        cursor: screen.cursor_position(),
        cursor_visible: !screen.hide_cursor(),
        scrollback_offset: screen.scrollback(),
        prompt_tail_text,
        rev,
    }
}

#[derive(Clone, Default)]
pub(crate) struct TermInputModes {
    pub(crate) kitty_stack: Vec<u32>,
    pub(crate) bracketed_paste: bool,
    pub(crate) app_cursor: bool,
    /// The active xterm mouse tracking mode: 0 (off), 1000, 1002 or 1003.
    pub(crate) mouse_tracking: u16,
    pub(crate) mouse_sgr: bool,
    pub(crate) modify_other_keys: u8,
    pub(crate) sync_output: bool,
    pub(crate) sync_started: Option<Instant>,
    pub(crate) esc_buf: Vec<u8>,
    /// The OSC sequence being read, after `ESC ]`.
    osc_buf: Option<Vec<u8>>,
    /// The open OSC 8 hyperlink: its target and the text printed so far.
    open_link: Option<(String, Vec<u8>)>,
    /// Recent OSC 8 hyperlinks as (visible text, target), oldest first.
    pub(crate) links: VecDeque<(String, String)>,
}

impl TermInputModes {
    pub(crate) fn kitty_flags(&self) -> u32 {
        self.kitty_stack.last().copied().unwrap_or(0)
    }

    pub(crate) fn reset(&mut self) {
        self.kitty_stack.clear();
        self.bracketed_paste = false;
        self.app_cursor = false;
        self.mouse_tracking = 0;
        self.mouse_sgr = false;
        self.modify_other_keys = 0;
        self.sync_output = false;
        self.sync_started = None;
        self.esc_buf.clear();
        self.osc_buf = None;
        self.open_link = None;
        self.links.clear();
    }

    /// Handles one OSC sequence body. Only OSC 8 (hyperlinks) matters here.
    fn apply_osc(&mut self, body: &[u8]) {
        let Some(rest) = body.strip_prefix(b"8;") else {
            return;
        };
        // `8;params;uri`: the params hold no ';'-free uri part, so split once.
        let uri = rest.splitn(2, |&b| b == b';').nth(1).unwrap_or_default();
        let uri = String::from_utf8_lossy(uri).into_owned();
        if let Some((target, text)) = self.open_link.take() {
            let text = String::from_utf8_lossy(&text).trim().to_string();
            if !text.is_empty() {
                if self.links.len() >= 256 {
                    self.links.pop_front();
                }
                self.links.push_back((text, target));
            }
        }
        if !uri.is_empty() {
            self.open_link = Some((uri, Vec::new()));
        }
    }

    pub(crate) fn feed(&mut self, bytes: &[u8]) {
        for &b in bytes {
            if let Some(osc) = self.osc_buf.as_mut() {
                // An OSC ends with BEL or ST (`ESC \`).
                if b == 0x07 || (b == b'\\' && osc.last() == Some(&0x1b)) {
                    let mut body = self.osc_buf.take().unwrap_or_default();
                    if body.last() == Some(&0x1b) {
                        body.pop();
                    }
                    self.apply_osc(&body);
                } else if osc.len() < 4096 {
                    osc.push(b);
                } else {
                    self.osc_buf = None;
                }
                continue;
            }
            if self.esc_buf.is_empty() {
                if b == 0x1b {
                    self.esc_buf.push(0x1b);
                } else if b >= 0x20
                    && let Some((_, text)) = self.open_link.as_mut()
                    && text.len() < 512
                {
                    text.push(b);
                }
                continue;
            }
            if self.esc_buf.len() == 1 {
                if b == b'[' {
                    self.esc_buf.push(b'[');
                } else if b == b']' {
                    self.esc_buf.clear();
                    self.osc_buf = Some(Vec::new());
                } else {
                    self.esc_buf.clear();
                    if b == 0x1b {
                        self.esc_buf.push(0x1b);
                    }
                }
                continue;
            }
            if b == 0x1b {
                self.esc_buf.clear();
                self.esc_buf.push(0x1b);
            } else if (0x40..=0x7e).contains(&b) {
                self.esc_buf.push(b);
                let seq = self.esc_buf[2..].to_vec();
                self.esc_buf.clear();
                self.apply_csi(&seq);
            } else if self.esc_buf.len() < 48 && (0x20..=0x3f).contains(&b) {
                self.esc_buf.push(b);
            } else {
                self.esc_buf.clear();
            }
        }
    }

    pub(crate) fn apply_csi(&mut self, seq: &[u8]) {
        if seq == b"!p" {
            self.reset();
            return;
        }

        let Some(&last) = seq.last() else {
            return;
        };
        let body = &seq[..seq.len() - 1];
        if (last == b'h' || last == b'l') && let Some(dec_params) = body.strip_prefix(b"?") {
            let enable = last == b'h';
            if let Ok(params_str) = std::str::from_utf8(dec_params) {
                for p in params_str.split(';') {
                    match p {
                        "2026" => {
                            self.sync_output = enable;
                            self.sync_started = enable.then(Instant::now);
                        }
                        "2004" => self.bracketed_paste = enable,
                        "1" => self.app_cursor = enable,
                        "1000" | "1002" | "1003" => {
                            let mode: u16 = p.parse().unwrap_or(0);
                            if enable {
                                self.mouse_tracking = mode;
                            } else if self.mouse_tracking == mode {
                                self.mouse_tracking = 0;
                            }
                        }
                        "1006" => self.mouse_sgr = enable,
                        _ => {}
                    }
                }
            }
            return;
        }

        if last == b'm' && let Some(rest) = body.strip_prefix(b">4;") {
            if let Ok(s) = std::str::from_utf8(rest)
                && let Ok(val) = s.parse::<u8>()
            {
                self.modify_other_keys = val;
            }
            return;
        }
        if last == b'u' {
            if let Some(rest) = body.strip_prefix(b">") {
                let flags = std::str::from_utf8(rest)
                    .ok()
                    .and_then(|s| s.split(';').next())
                    .and_then(|s| if s.is_empty() { Some(0) } else { s.parse::<u32>().ok() })
                    .unwrap_or(0);
                if self.kitty_stack.len() >= 32 {
                    self.kitty_stack.remove(0);
                }
                self.kitty_stack.push(flags);
            } else if let Some(rest) = body.strip_prefix(b"<") {
                let n = std::str::from_utf8(rest)
                    .ok()
                    .and_then(|s| if s.is_empty() { Some(1) } else { s.parse::<usize>().ok() })
                    .unwrap_or(1);
                let keep = self.kitty_stack.len().saturating_sub(n);
                self.kitty_stack.truncate(keep);
            } else if let Some(rest) = body.strip_prefix(b"=")
                && let Ok(s) = std::str::from_utf8(rest)
            {
                let mut parts = s.split(';');
                let flags = parts
                    .next()
                    .and_then(|p| if p.is_empty() { Some(0) } else { p.parse::<u32>().ok() })
                    .unwrap_or(0);
                let mode = parts
                    .next()
                    .and_then(|p| p.parse::<u8>().ok())
                    .unwrap_or(1);
                match mode {
                    1 => {
                        if let Some(top) = self.kitty_stack.last_mut() {
                            *top = flags;
                        } else {
                            self.kitty_stack.push(flags);
                        }
                    }
                    2 => {
                        if let Some(top) = self.kitty_stack.last_mut() {
                            *top |= flags;
                        } else {
                            self.kitty_stack.push(flags);
                        }
                    }
                    3 => {
                        if let Some(top) = self.kitty_stack.last_mut() {
                            *top &= !flags;
                        }
                    }
                    _ => {}
                }
            }
        }
    }
}

/// Outbound frames for the `hc connect` stdin. A dedicated writer thread owns the pipe,
/// so a stalled `hc` cannot block the UI thread or the reader thread.
pub(crate) type FrameTx = mpsc::Sender<Vec<u8>>;

pub(crate) fn encode_frame(channel: u32, kind: u8, payload: &[u8]) -> Vec<u8> {
    let mut buf = Vec::with_capacity(9 + payload.len());
    buf.extend_from_slice(&channel.to_le_bytes());
    buf.push(kind);
    buf.extend_from_slice(&(payload.len() as u32).to_le_bytes());
    buf.extend_from_slice(payload);
    buf
}

pub(crate) fn write_frame(w: &FrameTx, channel: u32, kind: u8, payload: &[u8]) -> bool {
    w.send(encode_frame(channel, kind, payload)).is_ok()
}

fn run_frame_writer(mut w: BufWriter<ChildStdin>, rx: mpsc::Receiver<Vec<u8>>) {
    while let Ok(buf) = rx.recv() {
        if w.write_all(&buf).is_err() {
            return;
        }
        while let Ok(more) = rx.try_recv() {
            if w.write_all(&more).is_err() {
                return;
            }
        }
        if w.flush().is_err() {
            return;
        }
    }
}

pub(crate) fn read_frame(r: &mut BufReader<ChildStdout>) -> std::io::Result<(u32, u8, Vec<u8>)> {
    let mut hdr = [0u8; 9];
    r.read_exact(&mut hdr)?;
    let channel = u32::from_le_bytes([hdr[0], hdr[1], hdr[2], hdr[3]]);
    let kind = hdr[4];
    let len = u32::from_le_bytes([hdr[5], hdr[6], hdr[7], hdr[8]]) as usize;
    if len > 16 * 1024 * 1024 {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            "frame payload too large",
        ));
    }
    let mut payload = vec![0u8; len];
    r.read_exact(&mut payload)?;
    Ok((channel, kind, payload))
}

pub(crate) struct ObserverSlot {
    pub(crate) addr: String,
    pub(crate) parser: vt100::Parser,
}

pub(crate) struct PtyState {
    pub(crate) desired_addr: Option<String>,
    pub(crate) desired_cols: u16,
    pub(crate) desired_rows: u16,
    pub(crate) active_channel: Option<u32>,
    pub(crate) active_addr: Option<String>,
    pub(crate) active_cols: u16,
    pub(crate) active_rows: u16,
    pub(crate) pending_attach_id: Option<(u64, String, u16, u16)>,
    pub(crate) desired_observers: Vec<String>,
    pub(crate) observers: HashMap<u32, ObserverSlot>,
    pub(crate) pending_observer_reqs: HashMap<u64, String>,
    pub(crate) next_rpc_id: u64,
    pub(crate) modes: TermInputModes,
    pub(crate) parser: vt100::Parser,
    pub(crate) rev: u64,
    /// Primary output parsed but not yet published (held back by `?2026` sync).
    pub(crate) primary_dirty: bool,
}

pub(crate) struct LiveTerminalShared {
    pub(crate) writer: Mutex<Option<FrameTx>>,
    pub(crate) state: Mutex<PtyState>,
    pub(crate) latest_frames: Mutex<(u64, HashMap<String, Arc<VtFrame>>)>,
    pub(crate) latest_cv: Condvar,
    pub(crate) wake_cv: Condvar,
    pub(crate) sync_cv: Condvar,
    pub(crate) stop: AtomicBool,
}

#[derive(Clone)]
pub(crate) struct LiveTerminalHandle(pub(crate) Arc<LiveTerminalShared>);

impl LiveTerminalHandle {
    pub(crate) fn publish_frame_locked(&self, rev_counter: &mut u64, addr: &str, parser: &vt100::Parser) {
        *rev_counter = rev_counter.wrapping_add(1);
        let rev = *rev_counter;
        let frame = snapshot_vt_screen(addr, parser, rev);
        if let Ok(mut latest) = self.0.latest_frames.lock() {
            latest.0 = rev;
            latest.1.insert(addr.to_string(), Arc::new(frame));
            self.0.latest_cv.notify_one();
        }
    }

    pub(crate) fn publish_locked(&self, s: &mut PtyState, addr: &str) {
        self.publish_frame_locked(&mut s.rev, addr, &s.parser);
    }

    pub(crate) fn send_attach_req(
        w: &FrameTx,
        s: &mut PtyState,
        addr: String,
        cols: u16,
        rows: u16,
    ) {
        let id = s.next_rpc_id;
        s.next_rpc_id += 1;
        s.pending_attach_id = Some((id, addr.clone(), cols, rows));
        if let Ok(req) = serde_json::to_vec(&serde_json::json!({
            "jsonrpc": "2.0",
            "id": id,
            "method": "terminal.attach",
            "params": {
                "terminal": addr,
                "cols": cols,
                "rows": rows,
                "history": 400,
                "observe": false,
                "resize_notifications": true,
                "resumed": true
            }
        })) {
            let _ = write_frame(w, 0, FRAME_DATA, &req);
        }
    }

    pub(crate) fn send_observer_attach_req(
        w: &FrameTx,
        s: &mut PtyState,
        addr: String,
    ) {
        let id = s.next_rpc_id;
        s.next_rpc_id += 1;
        s.pending_observer_reqs.insert(id, addr.clone());
        if let Ok(req) = serde_json::to_vec(&serde_json::json!({
            "jsonrpc": "2.0",
            "id": id,
            "method": "terminal.attach",
            "params": {
                "terminal": addr,
                "cols": 120,
                "rows": 36,
                "history": 200,
                "observe": true,
                "resize_notifications": true
            }
        })) {
            let _ = write_frame(w, 0, FRAME_DATA, &req);
        }
    }

    pub(crate) fn set_target(&self, addr: Option<String>, cols: u16, rows: u16) {
        let filtered = addr.filter(|a| !a.starts_with("tab:"));
        let cols = cols.clamp(30, 260);
        let rows = rows.clamp(10, 100);
        let Ok(mut w_guard) = self.0.writer.lock() else {
            return;
        };
        let Ok(mut s_guard) = self.0.state.lock() else {
            return;
        };
        s_guard.desired_cols = cols;
        s_guard.desired_rows = rows;
        if s_guard.desired_addr == filtered {
            return;
        }
        s_guard.desired_addr = filtered.clone();
        let old_ch = s_guard.active_channel.take();
        s_guard.active_addr = None;
        s_guard.pending_attach_id = None;
        s_guard.modes.reset();

        // If the newly focused terminal was open as an observer, close that observer channel first.
        let dup_obs: Vec<u32> = s_guard
            .observers
            .iter()
            .filter(|(_, slot)| filtered.as_deref() == Some(slot.addr.as_str()))
            .map(|(&ch, _)| ch)
            .collect();
        for ch in &dup_obs {
            s_guard.observers.remove(ch);
        }
        if let Some(target) = filtered.as_deref() {
            s_guard.pending_observer_reqs.retain(|_, a| a != target);
        }

        if let Some(w) = w_guard.as_mut() {
            for ch in dup_obs {
                let _ = write_frame(w, ch, FRAME_CLOSE, &[]);
            }
            if let Some(ch) = old_ch {
                let _ = write_frame(w, ch, FRAME_CLOSE, &[]);
            }
            if let Some(new_addr) = filtered {
                Self::send_attach_req(w, &mut s_guard, new_addr, cols, rows);
            }
        }
        self.0.wake_cv.notify_one();
    }

    pub(crate) fn set_observers(&self, addrs: Vec<String>) {
        let Ok(mut w_guard) = self.0.writer.lock() else {
            return;
        };
        let Ok(mut s_guard) = self.0.state.lock() else {
            return;
        };
        let mut clean: Vec<String> = Vec::new();
        for a in addrs {
            if a.starts_with("tab:") || s_guard.desired_addr.as_deref() == Some(a.as_str()) {
                continue;
            }
            if !clean.contains(&a) {
                clean.push(a);
                if clean.len() >= 8 {
                    break;
                }
            }
        }
        if s_guard.desired_observers == clean {
            return;
        }
        s_guard.desired_observers = clean;

        let to_close: Vec<u32> = s_guard
            .observers
            .iter()
            .filter(|(_, slot)| !s_guard.desired_observers.contains(&slot.addr))
            .map(|(&ch, _)| ch)
            .collect();
        for ch in &to_close {
            s_guard.observers.remove(ch);
        }
        let desired_snapshot = s_guard.desired_observers.clone();
        let primary_snapshot = s_guard.desired_addr.clone();
        s_guard
            .pending_observer_reqs
            .retain(|_, a| desired_snapshot.contains(a));

        if let Ok(mut latest) = self.0.latest_frames.lock() {
            latest
                .1
                .retain(|k, _| primary_snapshot.as_deref() == Some(k.as_str()) || desired_snapshot.contains(k));
        }

        if let Some(w) = w_guard.as_mut() {
            for ch in to_close {
                let _ = write_frame(w, ch, FRAME_CLOSE, &[]);
            }
            let needed: Vec<String> = desired_snapshot
                .into_iter()
                .filter(|a| {
                    !s_guard.observers.values().any(|slot| slot.addr == *a)
                        && !s_guard.pending_observer_reqs.values().any(|p| p == a)
                })
                .collect();
            for addr in needed {
                Self::send_observer_attach_req(w, &mut s_guard, addr);
            }
        }
    }

    pub(crate) fn resize(&self, cols: u16, rows: u16) {
        let cols = cols.clamp(30, 260);
        let rows = rows.clamp(10, 100);
        let Ok(mut w_guard) = self.0.writer.lock() else {
            return;
        };
        let Ok(mut s_guard) = self.0.state.lock() else {
            return;
        };
        s_guard.desired_cols = cols;
        s_guard.desired_rows = rows;
        let Some(ch) = s_guard.active_channel else {
            return;
        };
        if s_guard.active_cols == cols && s_guard.active_rows == rows {
            return;
        }
        s_guard.active_cols = cols;
        s_guard.active_rows = rows;
        if let (Some(rows_nz), Some(cols_nz)) = (NonZeroU16::new(rows), NonZeroU16::new(cols)) {
            s_guard.parser.set_size(rows_nz, cols_nz);
        }
        if let Some(w) = w_guard.as_mut() {
            let mut payload = [0u8; 4];
            payload[0..2].copy_from_slice(&cols.to_le_bytes());
            payload[2..4].copy_from_slice(&rows.to_le_bytes());
            let _ = write_frame(w, ch, FRAME_RESIZE, &payload);
        }
        if let Some(addr) = s_guard.active_addr.clone() {
            self.publish_locked(&mut s_guard, &addr);
        }
    }

    pub(crate) fn scroll_delta(&self, delta_lines: i32) {
        let Ok(mut w_guard) = self.0.writer.lock() else {
            return;
        };
        let Ok(mut s_guard) = self.0.state.lock() else {
            return;
        };
        let Some(ch) = s_guard.active_channel else {
            return;
        };
        if s_guard.parser.screen().alternate_screen() {
            let bytes: &[u8] = if s_guard.modes.mouse_tracking != 0 && s_guard.modes.mouse_sgr {
                if delta_lines > 0 { b"\x1b[<64;1;1M" } else { b"\x1b[<65;1;1M" }
            } else if delta_lines > 0 {
                b"\x1b[A\x1b[A"
            } else {
                b"\x1b[B\x1b[B"
            };
            if let Some(w) = w_guard.as_mut() {
                let _ = write_frame(w, ch, FRAME_DATA, bytes);
            }
            return;
        }
        let cur = s_guard.parser.screen().scrollback() as i32;
        let next = (cur + delta_lines).max(0) as usize;
        if next != cur as usize {
            s_guard.parser.screen_mut().set_scrollback(next);
            if let Some(addr) = s_guard.active_addr.clone() {
                self.publish_locked(&mut s_guard, &addr);
            }
        }
    }

    pub(crate) fn reset_scrollback(&self) {
        let Ok(mut s_guard) = self.0.state.lock() else {
            return;
        };
        if s_guard.parser.screen().scrollback() > 0 {
            s_guard.parser.screen_mut().set_scrollback(0);
            if let Some(addr) = s_guard.active_addr.clone() {
                self.publish_locked(&mut s_guard, &addr);
            }
        }
    }

    pub(crate) fn send_bytes(&self, bytes: &[u8]) -> bool {
        if bytes.is_empty() {
            return true;
        }
        let ch = match self.0.state.lock() {
            Ok(s) => s.active_channel,
            Err(_) => return false,
        };
        let Some(channel) = ch else {
            return false;
        };
        let Ok(mut w_guard) = self.0.writer.lock() else {
            return false;
        };
        if let Some(w) = w_guard.as_mut() {
            write_frame(w, channel, FRAME_DATA, bytes)
        } else {
            false
        }
    }

    pub(crate) fn modes(&self) -> (u32, bool, bool, u8) {
        if let Ok(s) = self.0.state.lock() {
            (
                s.modes.kitty_flags(),
                s.modes.bracketed_paste,
                s.modes.app_cursor,
                s.modes.modify_other_keys,
            )
        } else {
            (0, false, false, 0)
        }
    }

    /// Sends one SGR mouse event to the attached program when it asked for mouse reports.
    /// `button` is 0 for left, 32 for a left drag; `col` and `row` count from 0.
    /// Returns false, and sends nothing, when the program does not track the mouse.
    pub(crate) fn send_mouse(&self, addr: &str, button: u8, col: usize, row: usize, press: bool) -> bool {
        let Ok(w_guard) = self.0.writer.lock() else {
            return false;
        };
        let Ok(s_guard) = self.0.state.lock() else {
            return false;
        };
        let Some(ch) = s_guard.active_channel else {
            return false;
        };
        let modes = &s_guard.modes;
        let drag = button & 32 != 0;
        if s_guard.active_addr.as_deref() != Some(addr)
            || !modes.mouse_sgr
            || modes.mouse_tracking == 0
            || (drag && modes.mouse_tracking < 1002)
        {
            return false;
        }
        let end = if press { 'M' } else { 'm' };
        let seq = format!("\x1b[<{button};{};{}{end}", col + 1, row + 1);
        w_guard.as_ref().is_some_and(|w| write_frame(w, ch, FRAME_DATA, seq.as_bytes()))
    }

    /// Recent OSC 8 hyperlinks of the attached terminal, as (visible text, target).
    pub(crate) fn osc_links(&self) -> VecDeque<(String, String)> {
        self.0.state.lock().map(|s| s.modes.links.clone()).unwrap_or_default()
    }

    pub(crate) fn is_attached(&self, addr: &str) -> bool {
        self.0
            .state
            .lock()
            .is_ok_and(|s| s.active_channel.is_some() && s.active_addr.as_deref() == Some(addr))
    }

    pub(crate) fn stop(&self) {
        self.0.stop.store(true, Ordering::Relaxed);
        if let Ok(mut w) = self.0.writer.lock() {
            *w = None;
        }
        self.0.wake_cv.notify_all();
        self.0.latest_cv.notify_all();
        self.0.sync_cv.notify_all();
    }
}

const HELLO_TIMEOUT: Duration = Duration::from_secs(5);
const SYNC_OUTPUT_TIMEOUT: Duration = Duration::from_millis(60);

/// Publishes the primary screen if it is dirty and no `?2026` sync holds it back, or if the
/// sync has run past `SYNC_OUTPUT_TIMEOUT`. Returns the time left when the sync still holds it.
fn publish_primary_if_due(handle: &LiveTerminalHandle, s: &mut PtyState) -> Option<Duration> {
    if !s.primary_dirty {
        return None;
    }
    if s.modes.sync_output {
        let waited = s
            .modes
            .sync_started
            .map_or(SYNC_OUTPUT_TIMEOUT, |t| t.elapsed());
        if waited < SYNC_OUTPUT_TIMEOUT {
            return Some(SYNC_OUTPUT_TIMEOUT - waited);
        }
        s.modes.sync_output = false;
        s.modes.sync_started = None;
    }
    if let Some(addr) = s.active_addr.clone() {
        handle.publish_locked(s, &addr);
    }
    s.primary_dirty = false;
    None
}

/// Publishes a screen held back by a `?2026` sync that never closes, for example when the
/// program stalls or dies mid-update. The reader thread publishes only when bytes arrive.
fn run_sync_flush(handle: LiveTerminalHandle) {
    let Ok(mut s) = handle.0.state.lock() else {
        return;
    };
    while !handle.0.stop.load(Ordering::Relaxed) {
        let next = match publish_primary_if_due(&handle, &mut s) {
            Some(wait) => handle.0.sync_cv.wait_timeout(s, wait).ok().map(|(g, _)| g),
            None => handle.0.sync_cv.wait(s).ok(),
        };
        let Some(g) = next else {
            return;
        };
        s = g;
    }
}

/// Waits before the next `hc connect` attempt. A focus change wakes it early.
fn reconnect_backoff(handle: &LiveTerminalHandle) {
    if handle.0.stop.load(Ordering::Relaxed) {
        return;
    }
    if let Ok(s) = handle.0.state.lock() {
        let _ = handle.0.wake_cv.wait_timeout(s, Duration::from_millis(300));
    }
}

fn new_live_terminal_shared() -> Arc<LiveTerminalShared> {
    Arc::new(LiveTerminalShared {
        writer: Mutex::new(None),
        state: Mutex::new(PtyState {
            desired_addr: None,
            desired_cols: 120,
            desired_rows: 36,
            active_channel: None,
            active_addr: None,
            active_cols: 120,
            active_rows: 36,
            pending_attach_id: None,
            desired_observers: Vec::new(),
            observers: HashMap::new(),
            pending_observer_reqs: HashMap::new(),
            next_rpc_id: 2,
            modes: TermInputModes::default(),
            parser: vt100::Parser::new(
                NonZeroU16::new(36).unwrap(),
                NonZeroU16::new(120).unwrap(),
                2000,
            ),
            rev: 0,
            primary_dirty: false,
        }),
        latest_frames: Mutex::new((0, HashMap::new())),
        latest_cv: Condvar::new(),
        wake_cv: Condvar::new(),
        sync_cv: Condvar::new(),
        stop: AtomicBool::new(false),
    })
}

pub(crate) fn start_live_terminal() -> LiveTerminalHandle {
    let shared = new_live_terminal_shared();

    let handle = LiveTerminalHandle(Arc::clone(&shared));
    let flush_handle = handle.clone();
    let _ = std::thread::Builder::new()
        .name("fovea-hc-vt-sync".to_string())
        .spawn(move || run_sync_flush(flush_handle));
    let thread_handle = handle.clone();
    let _ = std::thread::Builder::new()
        .name("fovea-hc-vt".to_string())
        .spawn(move || {
            while !thread_handle.0.stop.load(Ordering::Relaxed) {
                let mut child = match Command::new("hc")
                    .arg("connect")
                    .stdin(Stdio::piped())
                    .stdout(Stdio::piped())
                    .stderr(Stdio::null())
                    .spawn()
                {
                    Ok(c) => c,
                    Err(_) => {
                        reconnect_backoff(&thread_handle);
                        continue;
                    }
                };
                let fail = |child: &mut std::process::Child| {
                    let _ = child.kill();
                    let _ = child.wait();
                    reconnect_backoff(&thread_handle);
                };

                let (Some(stdin), Some(stdout)) = (child.stdin.take(), child.stdout.take()) else {
                    fail(&mut child);
                    continue;
                };

                let mut writer = BufWriter::new(stdin);
                if writer
                    .write_all(
                        b"{\"jsonrpc\":\"2.0\",\"id\":1,\"method\":\"hello\",\"params\":{\"framed\":true}}\n",
                    )
                    .is_err()
                    || writer.flush().is_err()
                {
                    fail(&mut child);
                    continue;
                }

                // Read the hello reply on a helper thread so a silent `hc connect` cannot hang
                // this thread. Killing the child on timeout ends the helper's read.
                let (hello_tx, hello_rx) = mpsc::channel();
                let _ = std::thread::Builder::new()
                    .name("fovea-hc-hello".to_string())
                    .spawn(move || {
                        let mut reader = BufReader::new(stdout);
                        let mut reply = String::new();
                        let ok = reader.read_line(&mut reply).ok().unwrap_or(0) > 0;
                        let _ = hello_tx.send(ok.then_some(reader));
                    });
                let mut reader = match hello_rx.recv_timeout(HELLO_TIMEOUT) {
                    Ok(Some(r)) => r,
                    _ => {
                        fail(&mut child);
                        continue;
                    }
                };

                let (tx, rx) = mpsc::channel::<Vec<u8>>();
                let _ = std::thread::Builder::new()
                    .name("fovea-hc-vt-writer".to_string())
                    .spawn(move || run_frame_writer(writer, rx));

                {
                    if let Ok(mut w_guard) = thread_handle.0.writer.lock()
                        && let Ok(mut s_guard) = thread_handle.0.state.lock()
                    {
                        s_guard.active_channel = None;
                        s_guard.active_addr = None;
                        s_guard.pending_attach_id = None;
                        s_guard.observers.clear();
                        s_guard.pending_observer_reqs.clear();
                        s_guard.next_rpc_id = 2;
                        s_guard.modes.reset();
                        if let Some(addr) = s_guard.desired_addr.clone() {
                            let cols = s_guard.desired_cols;
                            let rows = s_guard.desired_rows;
                            LiveTerminalHandle::send_attach_req(
                                &tx,
                                &mut s_guard,
                                addr,
                                cols,
                                rows,
                            );
                        }
                        let obs_list = s_guard.desired_observers.clone();
                        for obs_addr in obs_list {
                            if s_guard.desired_addr.as_deref() != Some(obs_addr.as_str()) {
                                LiveTerminalHandle::send_observer_attach_req(
                                    &tx,
                                    &mut s_guard,
                                    obs_addr,
                                );
                            }
                        }
                        *w_guard = Some(tx);
                    }
                }

                let mut dirty_observers: HashSet<u32> = HashSet::new();

                while !thread_handle.0.stop.load(Ordering::Relaxed) {
                    let Ok((ch, kind, payload)) = read_frame(&mut reader) else {
                        break;
                    };

                    if ch == 0 && kind == FRAME_DATA {
                        let Ok(val) = serde_json::from_slice::<serde_json::Value>(&payload) else {
                            continue;
                        };
                        let Some(id) = val.get("id").and_then(|v| v.as_u64()) else {
                            continue;
                        };
                        let Ok(mut w_guard) = thread_handle.0.writer.lock() else {
                            break;
                        };
                        let Ok(mut s_guard) = thread_handle.0.state.lock() else {
                            break;
                        };

                        if let Some((pid, addr, cols, rows)) = s_guard.pending_attach_id.clone()
                            && pid == id
                        {
                            s_guard.pending_attach_id = None;
                            if let Some(chan) = val.pointer("/result/channel").and_then(|v| v.as_u64())
                            {
                                let chan_u32 = chan as u32;
                                if s_guard.desired_addr.as_deref() == Some(addr.as_str()) {
                                    let actual_cols = val
                                        .pointer("/result/terminal/cols")
                                        .and_then(|v| v.as_u64())
                                        .map(|v| (v as u16).clamp(20, 300))
                                        .unwrap_or(cols);
                                    let actual_rows = val
                                        .pointer("/result/terminal/rows")
                                        .and_then(|v| v.as_u64())
                                        .map(|v| (v as u16).clamp(10, 120))
                                        .unwrap_or(rows);
                                    s_guard.active_channel = Some(chan_u32);
                                    s_guard.active_addr = Some(addr.clone());
                                    s_guard.active_cols = actual_cols;
                                    s_guard.active_rows = actual_rows;
                                    s_guard.modes.reset();
                                    s_guard.parser = vt100::Parser::new(
                                        NonZeroU16::new(actual_rows).unwrap(),
                                        NonZeroU16::new(actual_cols).unwrap(),
                                        2000,
                                    );
                                    if let Some(w) = w_guard.as_mut() {
                                        let _ = write_frame(w, chan_u32, FRAME_FOCUS, &[1u8]);
                                    }
                                    thread_handle.publish_locked(&mut s_guard, &addr);
                                    s_guard.primary_dirty = false;
                                } else if let Some(w) = w_guard.as_mut() {
                                    let _ = write_frame(w, chan_u32, FRAME_CLOSE, &[]);
                                }
                            }
                        } else if let Some(obs_addr) = s_guard.pending_observer_reqs.remove(&id)
                            && let Some(chan) = val.pointer("/result/channel").and_then(|v| v.as_u64())
                        {
                            let chan_u32 = chan as u32;
                            if s_guard.desired_observers.contains(&obs_addr)
                                && s_guard.desired_addr.as_deref() != Some(obs_addr.as_str())
                            {
                                let actual_cols = val
                                    .pointer("/result/terminal/cols")
                                    .and_then(|v| v.as_u64())
                                    .map(|v| (v as u16).clamp(20, 300))
                                    .unwrap_or(120);
                                let actual_rows = val
                                    .pointer("/result/terminal/rows")
                                    .and_then(|v| v.as_u64())
                                    .map(|v| (v as u16).clamp(10, 120))
                                    .unwrap_or(36);
                                let parser = vt100::Parser::new(
                                    NonZeroU16::new(actual_rows).unwrap(),
                                    NonZeroU16::new(actual_cols).unwrap(),
                                    2000,
                                );
                                thread_handle.publish_frame_locked(&mut s_guard.rev, &obs_addr, &parser);
                                s_guard.observers.insert(
                                    chan_u32,
                                    ObserverSlot {
                                        addr: obs_addr,
                                        parser,
                                    },
                                );
                            } else if let Some(w) = w_guard.as_mut() {
                                let _ = write_frame(w, chan_u32, FRAME_CLOSE, &[]);
                            }
                        }
                    } else if ch != 0 {
                        let Ok(mut w_guard) = thread_handle.0.writer.lock() else {
                            break;
                        };
                        let Ok(mut s_guard) = thread_handle.0.state.lock() else {
                            break;
                        };
                        if s_guard.active_channel == Some(ch) {
                            match kind {
                                FRAME_DATA => {
                                    if !payload.is_empty() {
                                        if let Some(w) = w_guard.as_mut() {
                                            let credit = (payload.len() as u32).to_le_bytes();
                                            let _ = write_frame(w, ch, FRAME_CREDIT, &credit);
                                        }
                                        s_guard.modes.feed(&payload);
                                        s_guard.parser.process(&payload);
                                        s_guard.primary_dirty = true;
                                    }
                                }
                                FRAME_RESIZE => {
                                    if payload.len() >= 4 {
                                        let new_cols =
                                            u16::from_le_bytes([payload[0], payload[1]]).clamp(20, 300);
                                        let new_rows =
                                            u16::from_le_bytes([payload[2], payload[3]]).clamp(10, 120);
                                        s_guard.active_cols = new_cols;
                                        s_guard.active_rows = new_rows;
                                        if let (Some(rows_nz), Some(cols_nz)) =
                                            (NonZeroU16::new(new_rows), NonZeroU16::new(new_cols))
                                        {
                                            s_guard.parser.set_size(rows_nz, cols_nz);
                                        }
                                        s_guard.primary_dirty = true;
                                    }
                                }
                                FRAME_CLOSE => {
                                    s_guard.active_channel = None;
                                    s_guard.active_addr = None;
                                    s_guard.primary_dirty = false;
                                }
                                _ => {}
                            }
                        } else if s_guard.observers.contains_key(&ch) {
                            match kind {
                                FRAME_DATA => {
                                    if !payload.is_empty() {
                                        if let Some(w) = w_guard.as_mut() {
                                            let credit = (payload.len() as u32).to_le_bytes();
                                            let _ = write_frame(w, ch, FRAME_CREDIT, &credit);
                                        }
                                        if let Some(slot) = s_guard.observers.get_mut(&ch) {
                                            slot.parser.process(&payload);
                                            dirty_observers.insert(ch);
                                        }
                                    }
                                }
                                FRAME_RESIZE => {
                                    if payload.len() >= 4 {
                                        let new_cols =
                                            u16::from_le_bytes([payload[0], payload[1]]).clamp(20, 300);
                                        let new_rows =
                                            u16::from_le_bytes([payload[2], payload[3]]).clamp(10, 120);
                                        if let Some(slot) = s_guard.observers.get_mut(&ch) {
                                            if let (Some(rows_nz), Some(cols_nz)) =
                                                (NonZeroU16::new(new_rows), NonZeroU16::new(new_cols))
                                            {
                                                slot.parser.set_size(rows_nz, cols_nz);
                                            }
                                            dirty_observers.insert(ch);
                                        }
                                    }
                                }
                                FRAME_CLOSE => {
                                    s_guard.observers.remove(&ch);
                                    dirty_observers.remove(&ch);
                                }
                                _ => {}
                            }
                        }
                    }

                    // Coalesce burst frames and wait for DEC Synchronized Output (`?2026l`) before publishing
                    if reader.buffer().len() < 9 {
                        let Ok(mut s_guard) = thread_handle.0.state.lock() else {
                            break;
                        };
                        if publish_primary_if_due(&thread_handle, &mut s_guard).is_some() {
                            // The sync flush thread publishes if `?2026l` never arrives.
                            thread_handle.0.sync_cv.notify_one();
                        }
                        if !dirty_observers.is_empty() {
                            let mut rev = s_guard.rev;
                            for obs_ch in dirty_observers.drain() {
                                if let Some(slot) = s_guard.observers.get(&obs_ch) {
                                    thread_handle.publish_frame_locked(
                                        &mut rev,
                                        &slot.addr,
                                        &slot.parser,
                                    );
                                }
                            }
                            s_guard.rev = rev;
                        }
                    }
                }

                if let Ok(mut w_guard) = thread_handle.0.writer.lock() {
                    *w_guard = None;
                }
                if let Ok(mut s_guard) = thread_handle.0.state.lock() {
                    s_guard.active_channel = None;
                    s_guard.active_addr = None;
                    s_guard.pending_attach_id = None;
                    s_guard.observers.clear();
                    s_guard.pending_observer_reqs.clear();
                }
                let _ = child.kill();
                let _ = child.wait();

                if !thread_handle.0.stop.load(Ordering::Relaxed)
                    && let Ok(s) = thread_handle.0.state.lock()
                {
                    let _ = thread_handle
                        .0
                        .wake_cv
                        .wait_timeout(s, Duration::from_millis(250));
                }
            }
        });

    handle
}

/// The link under cell `col` of a terminal row: a URL in the text there, continued on
/// `next_row` when it runs to the row's end, else an OSC 8 target whose text covers the cell.
pub(crate) fn link_at(
    row: &[String],
    next_row: Option<&[String]>,
    col: usize,
    links: &VecDeque<(String, String)>,
) -> Option<String> {
    let chars = |cells: &[String]| -> Vec<char> {
        cells.iter().map(|c| c.chars().next().unwrap_or(' ')).collect()
    };
    let line = chars(row);
    if col >= line.len() {
        return None;
    }
    let breaks = |c: char| c.is_whitespace() || "\"'<>()[]{}`│|".contains(c);
    if !breaks(line[col]) {
        let start = (0..col).rev().find(|&i| breaks(line[i])).map_or(0, |i| i + 1);
        let end = (col..line.len()).find(|&i| breaks(line[i])).unwrap_or(line.len());
        let mut token: String = line[start..end].iter().collect();
        if end == line.len()
            && let Some(next) = next_row
        {
            token.extend(chars(next).into_iter().take_while(|&c| !breaks(c)));
        }
        if let Some(at) = token.find("https://").or_else(|| token.find("http://")) {
            let url = token[at..].trim_end_matches(['.', ',', ';', ':', '!', '?']);
            return Some(url.to_string());
        }
    }
    let text: String = line.iter().collect();
    links.iter().rev().find_map(|(label, target)| {
        let width = label.chars().count();
        text.match_indices(label.as_str()).find_map(|(byte, _)| {
            let first = text[..byte].chars().count();
            (first..first + width).contains(&col).then(|| target.clone())
        })
    })
}

pub(crate) fn encode_pty_key_down(
    ev: &KeyDownEvent,
    kitty_flags: u32,
    app_cursor: bool,
    modify_other_keys: u8,
) -> Option<Vec<u8>> {
    let mods = &ev.keystroke.modifiers;
    let key = ev.keystroke.key.as_str();
    let report_events = (kitty_flags & 0x02) != 0;
    let report_all = (kitty_flags & 0x08) != 0;
    let xterm_mod: u8 = 1
        + if mods.shift { 1 } else { 0 }
        + if mods.alt { 2 } else { 0 }
        + if mods.control { 4 } else { 0 };

    if mods.control {
        if key.len() == 1 {
            let b = key.as_bytes()[0];
            if b.is_ascii_lowercase() {
                return Some(vec![b - b'a' + 1]);
            }
        }
        let byte = match key {
            "backspace" => Some(0x17),
            "[" => Some(0x1b),
            "\\" => Some(0x1c),
            "]" => Some(0x1d),
            "6" | "^" => Some(0x1e),
            "-" | "_" => Some(0x1f),
            "space" => Some(0x00),
            _ => None,
        };
        if let Some(b) = byte {
            return Some(vec![b]);
        }
        if key.chars().count() == 1 {
            return None;
        }
        // Ctrl with a navigation or function key: the modifier goes into the CSI sequence below.
    }

    match key {
        "space" => {
            if report_events {
                let et = if ev.is_held { 2 } else { 1 };
                Some(format!("\x1b[32;{xterm_mod}:{et}u").into_bytes())
            } else if report_all {
                Some(b"\x1b[32u".to_vec())
            } else {
                Some(b" ".to_vec())
            }
        }
        "enter" => {
            if mods.shift {
                if (kitty_flags & 0x01) != 0 || modify_other_keys >= 2 {
                    Some(b"\x1b[13;2u".to_vec())
                } else {
                    Some(b"\n".to_vec())
                }
            } else {
                Some(b"\r".to_vec())
            }
        }
        "tab" => {
            if mods.shift {
                Some(b"\x1b[Z".to_vec())
            } else {
                Some(b"\t".to_vec())
            }
        }
        "backspace" => Some(b"\x7f".to_vec()),
        "escape" => Some(b"\x1b".to_vec()),
        "up" | "down" | "right" | "left" => {
            let code = match key {
                "up" => 'A',
                "down" => 'B',
                "right" => 'C',
                _ => 'D',
            };
            if xterm_mod > 1 {
                Some(format!("\x1b[1;{xterm_mod}{code}").into_bytes())
            } else if app_cursor {
                Some(format!("\x1bO{code}").into_bytes())
            } else {
                Some(format!("\x1b[{code}").into_bytes())
            }
        }
        "home" | "end" => {
            let code = if key == "home" { 'H' } else { 'F' };
            if xterm_mod > 1 {
                Some(format!("\x1b[1;{xterm_mod}{code}").into_bytes())
            } else {
                Some(format!("\x1b[{code}").into_bytes())
            }
        }
        "insert" | "delete" | "pageup" | "pagedown" | "f1" | "f2" | "f3" | "f4" | "f5"
        | "f6" | "f7" | "f8" | "f9" | "f10" | "f11" | "f12" => {
            let kitty_event = report_events.then_some(if ev.is_held { 2 } else { 1 });
            encode_special_key(key, xterm_mod, kitty_event)
        }
        _ => {
            if let Some(ch) = ev
                .keystroke
                .key_char
                .as_deref()
                .filter(|ch| !ch.is_empty() && ch.chars().all(|c| !c.is_control()))
            {
                Some(ch.as_bytes().to_vec())
            } else {
                let mut chars = key.chars();
                if let (Some(c), None) = (chars.next(), chars.next())
                    && !c.is_control()
                {
                    Some(key.as_bytes().to_vec())
                } else {
                    None
                }
            }
        }
    }
}

fn encode_special_key(key: &str, xterm_mod: u8, kitty_event: Option<u8>) -> Option<Vec<u8>> {
    match key {
        "f1" | "f2" | "f3" | "f4" => {
            let code = match key {
                "f1" => 'P',
                "f2" => 'Q',
                "f3" => 'R',
                _ => 'S',
            };
            if let Some(et) = kitty_event {
                Some(format!("\x1b[1;{xterm_mod}:{et}{code}").into_bytes())
            } else if xterm_mod > 1 {
                Some(format!("\x1b[1;{xterm_mod}{code}").into_bytes())
            } else {
                Some(format!("\x1bO{code}").into_bytes())
            }
        }
        "insert" | "delete" | "pageup" | "pagedown" | "f5" | "f6" | "f7" | "f8" | "f9"
        | "f10" | "f11" | "f12" => {
            let num = match key {
                "insert" => 2,
                "delete" => 3,
                "pageup" => 5,
                "pagedown" => 6,
                "f5" => 15,
                "f6" => 17,
                "f7" => 18,
                "f8" => 19,
                "f9" => 20,
                "f10" => 21,
                "f11" => 23,
                _ => 24,
            };
            if let Some(et) = kitty_event {
                Some(format!("\x1b[{num};{xterm_mod}:{et}~").into_bytes())
            } else if xterm_mod > 1 {
                Some(format!("\x1b[{num};{xterm_mod}~").into_bytes())
            } else {
                Some(format!("\x1b[{num}~").into_bytes())
            }
        }
        _ => None,
    }
}

pub(crate) fn encode_pty_key_up(ev: &KeyUpEvent, kitty_flags: u32) -> Option<Vec<u8>> {
    if (kitty_flags & 0x02) == 0 {
        return None;
    }
    let mods = &ev.keystroke.modifiers;
    let xterm_mod: u8 = 1
        + if mods.shift { 1 } else { 0 }
        + if mods.alt { 2 } else { 0 }
        + if mods.control { 4 } else { 0 };

    match ev.keystroke.key.as_str() {
        "space" => Some(format!("\x1b[32;{xterm_mod}:3u").into_bytes()),
        "enter" => Some(format!("\x1b[13;{xterm_mod}:3u").into_bytes()),
        "escape" => Some(format!("\x1b[27;{xterm_mod}:3u").into_bytes()),
        "tab" => Some(format!("\x1b[9;{xterm_mod}:3u").into_bytes()),
        "backspace" => Some(format!("\x1b[127;{xterm_mod}:3u").into_bytes()),
        key => {
            if let Some(seq) = encode_special_key(key, xterm_mod, Some(3)) {
                return Some(seq);
            }
            if (kitty_flags & 0x08) != 0
                && let Some(ch) = ev.keystroke.key_char.as_deref()
            {
                let mut chars = ch.chars();
                if let (Some(c), None) = (chars.next(), chars.next())
                    && !c.is_control()
                {
                    return Some(format!("\x1b[{};{xterm_mod}:3u", c as u32).into_bytes());
                }
            }
            None
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn primary_publish_waits_for_sync_then_times_out() {
        let handle = LiveTerminalHandle(new_live_terminal_shared());
        let mut s = handle.0.state.lock().unwrap();
        s.active_addr = Some("t1".to_string());
        s.primary_dirty = true;
        s.modes.feed(b"\x1b[?2026h");
        assert!(publish_primary_if_due(&handle, &mut s).is_some());
        assert!(s.primary_dirty);

        s.modes.sync_started = Some(Instant::now() - SYNC_OUTPUT_TIMEOUT);
        assert!(publish_primary_if_due(&handle, &mut s).is_none());
        assert!(!s.primary_dirty);
        assert!(!s.modes.sync_output);
        assert!(handle.0.latest_frames.lock().unwrap().1.contains_key("t1"));
    }

    #[test]
    fn link_at_finds_urls_and_osc8_targets() {
        let cells = |s: &str| s.chars().map(|c| c.to_string()).collect::<Vec<_>>();
        let none = VecDeque::new();
        let row = cells("  see https://claude.ai/x/1. ok");
        assert_eq!(link_at(&row, None, 12, &none).as_deref(), Some("https://claude.ai/x/1"));
        assert_eq!(link_at(&row, None, 1, &none), None);
        let row = cells("open https://claude.ai/arti");
        let next = cells("fact/42 now");
        assert_eq!(
            link_at(&row, Some(&next), 8, &none).as_deref(),
            Some("https://claude.ai/artifact/42")
        );
        let links = VecDeque::from([("my doc".to_string(), "https://claude.ai/d/7".to_string())]);
        let row = cells("Published my doc today");
        assert_eq!(link_at(&row, None, 11, &links).as_deref(), Some("https://claude.ai/d/7"));
        assert_eq!(link_at(&row, None, 2, &links), None);
    }

    #[test]
    fn term_input_modes_record_osc8_links() {
        let mut modes = TermInputModes::default();
        modes.feed(b"see \x1b]8;;https://claude.ai/a/1\x1b\\\x1b[1mmy doc\x1b[0m\x1b]8;;\x1b\\ and ");
        modes.feed(b"\x1b]8;id=x;https://x.test/p?a=b\x07x.test\x1b]8;;\x07.");
        let links: Vec<_> = modes.links.iter().cloned().collect();
        assert_eq!(
            links,
            vec![
                ("my doc".to_string(), "https://claude.ai/a/1".to_string()),
                ("x.test".to_string(), "https://x.test/p?a=b".to_string()),
            ]
        );
    }

    #[test]
    fn term_input_modes_track_mouse_reporting() {
        let mut modes = TermInputModes::default();
        // Claude Code's fullscreen startup order.
        modes.feed(b"\x1b[?1000h\x1b[?1002h\x1b[?1003h\x1b[?1006h");
        assert_eq!((modes.mouse_tracking, modes.mouse_sgr), (1003, true));
        modes.feed(b"\x1b[?1000l");
        assert_eq!(modes.mouse_tracking, 1003);
        modes.feed(b"\x1b[?1003l\x1b[?1006l");
        assert_eq!((modes.mouse_tracking, modes.mouse_sgr), (0, false));
    }

    #[test]
    fn term_input_modes_tracks_sync_output_and_kitty_stack() {
        let mut modes = TermInputModes::default();
        assert!(!modes.sync_output);
        assert_eq!(modes.kitty_flags(), 0);

        modes.feed(b"\x1b[?2026h\x1b[>5u");
        assert!(modes.sync_output);
        assert!(modes.sync_started.is_some());
        assert_eq!(modes.kitty_flags(), 5);

        modes.feed(b"\x1b[>1u");
        assert_eq!(modes.kitty_flags(), 1);

        modes.feed(b"\x1b[<u\x1b[?2026l");
        assert_eq!(modes.kitty_flags(), 5);
        assert!(!modes.sync_output);
        assert!(modes.sync_started.is_none());
    }

    #[test]
    fn ansi_idx_to_rgb_maps_palette_cube_and_grayscale() {
        assert_eq!(ansi_idx_to_rgb(1), 0xe06c75);
        assert_eq!(ansi_idx_to_rgb(15), 0xffffff);
        assert_eq!(ansi_idx_to_rgb(16), 0x000000);
        assert_eq!(ansi_idx_to_rgb(231), 0xffffff);
        assert_eq!(ansi_idx_to_rgb(232), 0x080808);
    }

    #[test]
    fn snapshot_vt_screen_captures_text_colors_and_cursor() {
        let mut parser = vt100::Parser::new(
            NonZeroU16::new(4).unwrap(),
            NonZeroU16::new(20).unwrap(),
            0,
        );
        parser.process(b"\x1b[32mOK\x1b[0m hi");
        let frame = snapshot_vt_screen("t1", &parser, 7);
        assert_eq!(frame.addr, "t1");
        assert_eq!(frame.rev, 7);
        assert_eq!(frame.cursor, (0, 5));
        assert!(frame.lines[0].text.starts_with("OK hi"));
        assert_eq!(frame.lines[0].spans[0].fg, Hsla::from(rgb(0x98c379)));
    }

    #[test]
    fn function_key_pty_encoding_handles_legacy_and_kitty_events() {
        assert_eq!(encode_special_key("f1", 1, None), Some(b"\x1bOP".to_vec()));
        assert_eq!(encode_special_key("f5", 1, None), Some(b"\x1b[15~".to_vec()));
        assert_eq!(encode_special_key("f6", 1, None), Some(b"\x1b[17~".to_vec()));
        assert_eq!(encode_special_key("insert", 1, None), Some(b"\x1b[2~".to_vec()));
        assert_eq!(encode_special_key("f5", 1, Some(1)), Some(b"\x1b[15;1:1~".to_vec()));
        assert_eq!(encode_special_key("f5", 1, Some(2)), Some(b"\x1b[15;1:2~".to_vec()));
        assert_eq!(encode_special_key("f5", 1, Some(3)), Some(b"\x1b[15;1:3~".to_vec()));

        let f5_down = KeyDownEvent {
            keystroke: gpui::Keystroke::parse("f5").unwrap(),
            is_held: false,
            prefer_character_input: false,
        };
        assert_eq!(
            encode_pty_key_down(&f5_down, 0, false, 0),
            Some(b"\x1b[15~".to_vec())
        );
        assert_eq!(
            encode_pty_key_down(&f5_down, 0x02, false, 0),
            Some(b"\x1b[15;1:1~".to_vec())
        );

        for (spec, flags, want) in [
            ("ctrl-end", 0, &b"\x1b[1;5F"[..]),
            ("ctrl-end", 0x05, b"\x1b[1;5F"),
            ("ctrl-home", 0, b"\x1b[1;5H"),
            ("ctrl-up", 0, b"\x1b[1;5A"),
            ("ctrl-pageup", 0, b"\x1b[5;5~"),
            ("ctrl-a", 0, b"\x01"),
        ] {
            let ev = KeyDownEvent {
                keystroke: gpui::Keystroke::parse(spec).unwrap(),
                is_held: false,
                prefer_character_input: false,
            };
            assert_eq!(encode_pty_key_down(&ev, flags, false, 0), Some(want.to_vec()), "{spec}");
        }
        let ctrl_1 = KeyDownEvent {
            keystroke: gpui::Keystroke::parse("ctrl-1").unwrap(),
            is_held: false,
            prefer_character_input: false,
        };
        assert_eq!(encode_pty_key_down(&ctrl_1, 0, false, 0), None);

        let f5_up = KeyUpEvent {
            keystroke: gpui::Keystroke::parse("f5").unwrap(),
        };
        assert_eq!(encode_pty_key_up(&f5_up, 0), None);
        assert_eq!(
            encode_pty_key_up(&f5_up, 0x02),
            Some(b"\x1b[15;1:3~".to_vec())
        );
    }
}

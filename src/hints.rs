use crate::actions::{available_actions, execute_action, ActionContext, PickAction};
use crate::patterns::{find_leap_targets, find_viewport_hints, HintMatch, TokenKind};
use crate::rex::RexClient;
use crate::screen::ScreenGrid;
use crossterm::cursor::{Hide, MoveTo, Show};
use crossterm::event::{self, Event, KeyCode, KeyEvent, KeyModifiers};
use crossterm::style::{Attribute, Color, SetAttribute, SetForegroundColor};
use crossterm::terminal::{
    self, disable_raw_mode, enable_raw_mode, EnterAlternateScreen, LeaveAlternateScreen,
};
use crossterm::QueueableCommand;
use std::io::{self, Write};
use unicode_width::UnicodeWidthChar;

const HINT_ACCENT: Color = Color::DarkRed;

const ALPHABET: &[char] = &[
    'a', 's', 'd', 'f', 'g', 'h', 'j', 'k', 'l', 'q', 'w', 'e', 'r', 'u', 'i', 'o', 'p', 'z', 'x',
    'c', 'v', 'b', 'n', 'm',
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HintMode {
    Viewport,
    Leap,
}

/// Generates `count` prefix-free hint labels from `ALPHABET`.
pub fn generate_labels(count: usize) -> Vec<String> {
    if count == 0 {
        return Vec::new();
    }
    let n = ALPHABET.len();
    if count <= n {
        return ALPHABET.iter().take(count).map(|c| c.to_string()).collect();
    }
    // Reserve `k` letters as 2-char prefixes so `n - k` single-char hints + `k * n` 2-char hints >= count.
    let mut k = 1usize;
    while (n - k) + k * n < count && k < n {
        k += 1;
    }
    let singles = n - k;
    let mut labels = Vec::with_capacity(count);
    for &c in &ALPHABET[..singles] {
        labels.push(c.to_string());
    }
    'outer: for &p in &ALPHABET[singles..] {
        for &s in ALPHABET {
            if labels.len() >= count {
                break 'outer;
            }
            let mut label = String::with_capacity(2);
            label.push(p);
            label.push(s);
            labels.push(label);
        }
    }
    labels
}

struct PaneView {
    block_id: String,
    rect: [f64; 4],
    cwd: Option<String>,
    grid: ScreenGrid,
    is_source: bool,
}

#[derive(Clone, Copy)]
struct PaneViewport {
    seam_x: Option<u16>,
    seam_y: Option<u16>,
    x0: u16,
    y0: u16,
    w: u16,
    h: u16,
    row_offset: u16,
}

struct LabeledMatch {
    label: String,
    pane_idx: usize,
    m: HintMatch,
}

enum Phase {
    WaitLeapChar1 { no_match: Option<String> },
    WaitLeapChar2 { c1: char },
    SelectHint { typed: String },
    SelectAction { picked_idx: usize },
}

pub struct HintsConfig {
    pub mode: HintMode,
    pub client: Option<String>,
    pub cwd: Option<String>,
    pub viewer: Option<String>,
    pub editor: String,
    pub zoomed: bool,
}

fn load_panes(rex: &RexClient, cfg: &HintsConfig) -> Result<Vec<PaneView>, String> {
    if !cfg.zoomed {
        let win_panes = rex.active_window_terminal_panes()?;
        let mut out = Vec::with_capacity(win_panes.len());
        for wp in win_panes {
            let is_source = wp.block_id == rex.block;
            let (pane_rows, pane_cols) = rex.block_size(&wp.block_id).unwrap_or((40, 120));
            let Ok(vt) = rex.block_format(&wp.block_id, "vt", false, 262_144, false) else {
                continue;
            };
            let cwd = if is_source {
                cfg.cwd.clone().or_else(|| rex.block_cwd(&wp.block_id))
            } else {
                rex.block_cwd(&wp.block_id)
            };
            out.push(PaneView {
                block_id: wp.block_id,
                rect: wp.rect,
                cwd,
                grid: ScreenGrid::from_vt(&vt, pane_rows, pane_cols),
                is_source,
            });
        }
        if !out.is_empty() {
            return Ok(out);
        }
    }

    let (pane_rows, pane_cols) = rex.block_size(&rex.block).unwrap_or((40, 120));
    let vt = rex.block_format(&rex.block, "vt", false, 262_144, false)?;
    Ok(vec![PaneView {
        block_id: rex.block.clone(),
        rect: [0.0, 0.0, 1.0, 1.0],
        cwd: cfg.cwd.clone(),
        grid: ScreenGrid::from_vt(&vt, pane_rows, pane_cols),
        is_source: true,
    }])
}

fn backdrop_rows(term_rows: u16) -> u16 {
    // Reserve a divider and HUD footer, or only the footer on tiny panes.
    let footer_rows = if term_rows >= 4 { 2 } else { 1 };
    term_rows.saturating_sub(footer_rows)
}

fn compute_viewports(panes: &[PaneView], term_cols: u16, avail_rows: u16) -> Vec<PaneViewport> {
    let multi = panes.len() > 1;
    panes
        .iter()
        .map(|p| {
            let rx0 = (p.rect[0] * term_cols as f64).round() as u16;
            let ry0 = (p.rect[1] * avail_rows as f64).round() as u16;
            let rx1 = ((p.rect[0] + p.rect[2]) * term_cols as f64)
                .round()
                .min(term_cols as f64) as u16;
            let ry1 = ((p.rect[1] + p.rect[3]) * avail_rows as f64)
                .round()
                .min(avail_rows as f64) as u16;
            let seam_x = if multi && rx0 > 0 && rx0 < rx1 {
                Some(rx0)
            } else {
                None
            };
            let seam_y = if multi && ry0 > 0 && ry0 < ry1 {
                Some(ry0)
            } else {
                None
            };
            let x0 = if seam_x.is_some() { rx0 + 1 } else { rx0 };
            let y0 = if seam_y.is_some() { ry0 + 1 } else { ry0 };
            let w = rx1.saturating_sub(x0);
            let h = ry1.saturating_sub(y0);
            let row_offset = p.grid.fit_row_offset(h.max(1));
            PaneViewport {
                seam_x,
                seam_y,
                x0,
                y0,
                w,
                h,
                row_offset,
            }
        })
        .collect()
}

pub fn run_hints(rex: &RexClient, cfg: HintsConfig) -> Result<(), String> {
    let panes = load_panes(rex, &cfg)?;

    enable_raw_mode().map_err(|e| e.to_string())?;
    let result = run_tui_loop(&panes, &cfg);

    let mut stdout = io::stdout();
    let _ = stdout
        .queue(Show)
        .and_then(|s| s.queue(LeaveAlternateScreen));
    let _ = stdout.flush();
    let _ = disable_raw_mode();

    match result {
        Ok(Some((action, pane_idx, picked))) => {
            let target_pane = &panes[pane_idx];
            let act_ctx = ActionContext {
                rex,
                target_block: &target_pane.block_id,
                client: cfg.client.as_deref(),
                cwd: target_pane.cwd.as_deref().or(cfg.cwd.as_deref()),
                viewer: cfg.viewer.as_deref(),
                editor: &cfg.editor,
                zoomed: cfg.zoomed,
            };
            let skip_refocus = execute_action(
                action,
                &picked.text,
                picked.kind,
                picked.row,
                picked.col,
                &act_ctx,
            )?;
            if !skip_refocus {
                let _ = rex.focus_block(&rex.block);
                if cfg.zoomed {
                    let _ = rex.zoom_block(&rex.block);
                }
            }
            Ok(())
        }
        Ok(None) => {
            let _ = rex.focus_block(&rex.block);
            if cfg.zoomed {
                let _ = rex.zoom_block(&rex.block);
            }
            Ok(())
        }
        Err(e) => {
            let _ = rex.focus_block(&rex.block);
            Err(e)
        }
    }
}

fn build_labeled(
    panes: &[PaneView],
    viewports: &[PaneViewport],
    mode: HintMode,
    leap_pair: Option<(char, char)>,
) -> Vec<LabeledMatch> {
    let mut raw: Vec<(usize, HintMatch)> = Vec::new();
    for (idx, (pane, vp)) in panes.iter().zip(viewports).enumerate() {
        if vp.w == 0 || vp.h == 0 {
            continue;
        }
        let matches = match mode {
            HintMode::Viewport => find_viewport_hints(&pane.grid, vp.row_offset, vp.h),
            HintMode::Leap => match leap_pair {
                Some((c1, c2)) => find_leap_targets(&pane.grid, c1, c2, vp.row_offset, vp.h),
                None => Vec::new(),
            },
        };
        for m in matches {
            if m.col < vp.w {
                raw.push((idx, m));
            }
        }
    }
    // Focused pane gets shortest home-row labels first, then other panes bottom-to-top.
    raw.sort_by(|(ia, a), (ib, b)| {
        let sa = !panes[*ia].is_source;
        let sb = !panes[*ib].is_source;
        sa.cmp(&sb)
            .then_with(|| b.row.cmp(&a.row))
            .then_with(|| a.col.cmp(&b.col))
    });
    let labels = generate_labels(raw.len());
    raw.into_iter()
        .zip(labels)
        .map(|((pane_idx, m), label)| LabeledMatch { label, pane_idx, m })
        .collect()
}

fn run_tui_loop(
    panes: &[PaneView],
    cfg: &HintsConfig,
) -> Result<Option<(PickAction, usize, HintMatch)>, String> {
    let mut leap_pair: Option<(char, char)> = None;
    let mut phase = match cfg.mode {
        HintMode::Viewport => Phase::SelectHint {
            typed: String::new(),
        },
        HintMode::Leap => Phase::WaitLeapChar1 { no_match: None },
    };

    let (mut term_cols, mut term_rows) =
        terminal::size().unwrap_or((panes[0].grid.cols, panes[0].grid.rows));
    let mut viewports = compute_viewports(panes, term_cols, backdrop_rows(term_rows));
    let mut items = build_labeled(panes, &viewports, cfg.mode, leap_pair);
    // Write the first frame with the alternate-screen switch, at the current
    // size. A later resize just redraws the already populated overlay.
    let mut frame = Vec::new();
    frame.queue(EnterAlternateScreen).ok();
    let mut first_frame = true;

    loop {
        render_frame(
            &mut frame, panes, &viewports, &items, &phase, cfg.mode, term_cols, term_rows,
        );
        if first_frame {
            frame.queue(Hide).ok();
            first_frame = false;
        }
        {
            let mut stdout = io::stdout().lock();
            stdout.write_all(&frame).map_err(|e| e.to_string())?;
            stdout.flush().map_err(|e| e.to_string())?;
        }
        frame.clear();

        let ev = event::read().map_err(|e| e.to_string())?;
        match ev {
            Event::Resize(c, r) => {
                term_cols = c;
                term_rows = r;
                viewports = compute_viewports(panes, term_cols, backdrop_rows(term_rows));
                items = build_labeled(panes, &viewports, cfg.mode, leap_pair);
            }
            Event::Key(KeyEvent {
                code, modifiers, ..
            }) => {
                if code == KeyCode::Esc
                    || (code == KeyCode::Char('c') && modifiers.contains(KeyModifiers::CONTROL))
                {
                    return Ok(None);
                }

                match &mut phase {
                    Phase::WaitLeapChar1 { .. } => {
                        if let KeyCode::Char(ch) = code {
                            phase = Phase::WaitLeapChar2 { c1: ch };
                        }
                    }
                    Phase::WaitLeapChar2 { c1 } => {
                        let first = *c1;
                        match code {
                            KeyCode::Backspace => {
                                phase = Phase::WaitLeapChar1 { no_match: None };
                            }
                            KeyCode::Char(c2) => {
                                leap_pair = Some((first, c2));
                                items = build_labeled(panes, &viewports, HintMode::Leap, leap_pair);
                                if items.is_empty() {
                                    leap_pair = None;
                                    phase = Phase::WaitLeapChar1 {
                                        no_match: Some(format!("{first}{c2}")),
                                    };
                                } else if items.len() == 1 {
                                    phase = Phase::SelectAction { picked_idx: 0 };
                                } else {
                                    phase = Phase::SelectHint {
                                        typed: String::new(),
                                    };
                                }
                            }
                            _ => {}
                        }
                    }
                    Phase::SelectHint { typed } => match code {
                        KeyCode::Backspace => {
                            if typed.is_empty() && cfg.mode == HintMode::Leap {
                                let prev_c1 = leap_pair.map(|(a, _)| a);
                                leap_pair = None;
                                items.clear();
                                phase = match prev_c1 {
                                    Some(c1) => Phase::WaitLeapChar2 { c1 },
                                    None => Phase::WaitLeapChar1 { no_match: None },
                                };
                            } else {
                                typed.pop();
                            }
                        }
                        KeyCode::Char(ch) => {
                            let lower = ch.to_ascii_lowercase();
                            if !ALPHABET.contains(&lower) {
                                continue;
                            }
                            typed.push(lower);
                            if let Some(idx) = items.iter().position(|it| it.label == *typed) {
                                // Direct modifier shortcuts: Shift = paste, Ctrl = open
                                if modifiers.contains(KeyModifiers::CONTROL) {
                                    return Ok(Some((
                                        PickAction::Open,
                                        items[idx].pane_idx,
                                        items[idx].m.clone(),
                                    )));
                                }
                                if ch.is_ascii_uppercase()
                                    || modifiers.contains(KeyModifiers::SHIFT)
                                {
                                    return Ok(Some((
                                        PickAction::Paste,
                                        items[idx].pane_idx,
                                        items[idx].m.clone(),
                                    )));
                                }
                                phase = Phase::SelectAction { picked_idx: idx };
                            } else if !items.iter().any(|it| it.label.starts_with(typed.as_str())) {
                                typed.pop();
                            }
                        }
                        _ => {}
                    },
                    Phase::SelectAction { picked_idx } => {
                        let picked = &items[*picked_idx];
                        let allowed = available_actions(picked.m.kind);
                        let default_act = match cfg.mode {
                            HintMode::Viewport => PickAction::Copy,
                            HintMode::Leap => PickAction::CopyModeJump,
                        };
                        match code {
                            KeyCode::Backspace => {
                                phase = Phase::SelectHint {
                                    typed: String::new(),
                                };
                            }
                            KeyCode::Enter => {
                                return Ok(Some((default_act, picked.pane_idx, picked.m.clone())));
                            }
                            KeyCode::Char(ch) => {
                                let k = ch.to_ascii_lowercase();
                                if let Some(&act) = allowed.iter().find(|a| a.key() == k) {
                                    return Ok(Some((act, picked.pane_idx, picked.m.clone())));
                                }
                            }
                            _ => {}
                        }
                    }
                }
            }
            _ => {}
        }
    }
}

fn leap_token_style(kind: TokenKind) -> (Option<Color>, bool) {
    match kind {
        TokenKind::Url => (Some(Color::DarkBlue), true),
        TokenKind::Path => (Some(Color::DarkGreen), false),
        TokenKind::GitSha | TokenKind::Uuid | TokenKind::Ip => (Some(Color::DarkMagenta), false),
        TokenKind::Docker | TokenKind::K8s => (Some(Color::DarkCyan), false),
        TokenKind::Word | TokenKind::Quote | TokenKind::SQuote | TokenKind::Line => (None, false),
    }
}

fn clip_to_columns(text: &str, max_cols: usize) -> (&str, usize) {
    let mut cols = 0;
    for (i, ch) in text.char_indices() {
        let width = ch.width().unwrap_or(0);
        if cols + width > max_cols {
            return (&text[..i], cols);
        }
        cols += width;
    }
    (text, cols)
}

fn write_spaces(out: &mut Vec<u8>, count: u16) {
    out.resize(out.len() + usize::from(count), b' ');
}

fn write_backdrop(
    out: &mut Vec<u8>,
    panes: &[PaneView],
    viewports: &[PaneViewport],
    cols: u16,
    rows: u16,
) {
    let mut panes: Vec<_> = panes.iter().zip(viewports).collect();
    panes.sort_unstable_by_key(|(_, vp)| vp.seam_x.unwrap_or(vp.x0));

    out.queue(SetAttribute(Attribute::Reset)).ok();
    out.queue(SetAttribute(Attribute::Dim)).ok();
    for row in 0..rows {
        out.queue(MoveTo(0, row)).ok();
        let mut end = 0;
        for (pane, vp) in &panes {
            if row < vp.seam_y.unwrap_or(vp.y0) || row >= vp.y0 + vp.h {
                continue;
            }
            let start = vp.seam_x.unwrap_or(vp.x0);
            if start < end {
                out.queue(MoveTo(start, row)).ok();
            } else {
                write_spaces(out, start - end);
            }
            if vp.seam_y == Some(row) {
                for _ in start..vp.x0 + vp.w {
                    out.extend_from_slice("─".as_bytes());
                }
            } else {
                if vp.seam_x.is_some() {
                    out.extend_from_slice("│".as_bytes());
                }
                let src = usize::from(vp.row_offset + (row - vp.y0));
                let line = pane.grid.visual_rows.get(src).map_or("", String::as_str);
                let (text, used) = clip_to_columns(line, usize::from(vp.w));
                out.extend_from_slice(text.as_bytes());
                write_spaces(out, vp.w - used as u16);
            }
            end = vp.x0 + vp.w;
        }
        write_spaces(out, cols.saturating_sub(end));
    }
    out.queue(SetAttribute(Attribute::Reset)).ok();
}

#[allow(clippy::too_many_arguments)]
fn render_frame(
    out: &mut Vec<u8>,
    panes: &[PaneView],
    viewports: &[PaneViewport],
    items: &[LabeledMatch],
    phase: &Phase,
    mode: HintMode,
    term_cols: u16,
    term_rows: u16,
) {
    // Replace the backdrop (including gaps) in place instead of blanking the overlay.
    write_backdrop(out, panes, viewports, term_cols, backdrop_rows(term_rows));

    // 2. Draw match highlights and reversed hint badges.
    match phase {
        Phase::WaitLeapChar1 { .. } | Phase::WaitLeapChar2 { .. } => {}
        Phase::SelectHint { typed } => {
            // Pass 1: highlight all matching token spans before placing badges,
            // so multiple leap matches inside the same token never overwrite earlier badges.
            for it in items {
                if !typed.is_empty() && !it.label.starts_with(typed.as_str()) {
                    continue;
                }
                let pane = &panes[it.pane_idx];
                let vp = &viewports[it.pane_idx];
                out.queue(SetAttribute(Attribute::Reset)).ok();
                match mode {
                    HintMode::Viewport => {
                        out.queue(SetForegroundColor(HINT_ACCENT)).ok();
                        out.queue(SetAttribute(Attribute::Bold)).ok();
                    }
                    HintMode::Leap => {
                        let (fg, underline) = leap_token_style(it.m.kind);
                        if let Some(color) = fg {
                            out.queue(SetForegroundColor(color)).ok();
                        }
                        if underline {
                            out.queue(SetAttribute(Attribute::Underlined)).ok();
                        }
                    }
                }
                for &(r, c, len) in &it.m.spans {
                    if r < vp.row_offset || r >= vp.row_offset + vp.h || c >= vp.w {
                        continue;
                    }
                    let dr = vp.y0 + (r - vp.row_offset);
                    let max_len = (vp.w - c).min(len);
                    if let Some(row_txt) = pane.grid.visual_rows.get(r as usize) {
                        let slice: String = row_txt
                            .chars()
                            .skip(c as usize)
                            .take(max_len as usize)
                            .collect();
                        out.queue(MoveTo(vp.x0 + c, dr)).ok();
                        let _ = write!(out, "{slice}");
                    }
                }
                out.queue(SetAttribute(Attribute::Reset)).ok();
            }

            // Pass 2: draw all hint badges on top.
            // Hint badge: ANSI 1 (Red/Coral) + Bold + Reverse so text uses theme bg.
            for it in items {
                if !typed.is_empty() && !it.label.starts_with(typed.as_str()) {
                    continue;
                }
                let vp = &viewports[it.pane_idx];
                if it.m.row >= vp.row_offset && it.m.row < vp.row_offset + vp.h && it.m.col < vp.w {
                    let dr = vp.y0 + (it.m.row - vp.row_offset);
                    let remaining: String = it.label[typed.len()..]
                        .chars()
                        .take((vp.w - it.m.col) as usize)
                        .collect();
                    out.queue(MoveTo(vp.x0 + it.m.col, dr)).ok();
                    out.queue(SetForegroundColor(HINT_ACCENT)).ok();
                    out.queue(SetAttribute(Attribute::Bold)).ok();
                    out.queue(SetAttribute(Attribute::Reverse)).ok();
                    let _ = write!(out, "{remaining}");
                    out.queue(SetAttribute(Attribute::Reset)).ok();
                }
            }
        }
        Phase::SelectAction { picked_idx } => {
            let picked = &items[*picked_idx];
            let pane = &panes[picked.pane_idx];
            let vp = &viewports[picked.pane_idx];
            // Selected token: Bold + Underlined ANSI 3 (Yellow/Gold)
            out.queue(SetAttribute(Attribute::Reset)).ok();
            out.queue(SetForegroundColor(Color::DarkYellow)).ok();
            out.queue(SetAttribute(Attribute::Bold)).ok();
            out.queue(SetAttribute(Attribute::Underlined)).ok();
            for &(r, c, len) in &picked.m.spans {
                if r < vp.row_offset || r >= vp.row_offset + vp.h || c >= vp.w {
                    continue;
                }
                let max_len = (vp.w - c).min(len);
                if let Some(row_txt) = pane.grid.visual_rows.get(r as usize) {
                    let slice: String = row_txt
                        .chars()
                        .skip(c as usize)
                        .take(max_len as usize)
                        .collect();
                    out.queue(MoveTo(vp.x0 + c, vp.y0 + (r - vp.row_offset)))
                        .ok();
                    let _ = write!(out, "{slice}");
                }
            }
            out.queue(SetAttribute(Attribute::Reset)).ok();

            // Leap starting-char anchor: Bold + Reverse ANSI 1 (Red/Coral) on top of token
            if mode == HintMode::Leap
                && picked.m.row >= vp.row_offset
                && picked.m.row < vp.row_offset + vp.h
                && picked.m.col < vp.w
            {
                if let Some(row_txt) = pane.grid.visual_rows.get(picked.m.row as usize) {
                    if let Some(ch) = row_txt.chars().nth(picked.m.col as usize) {
                        out.queue(MoveTo(
                            vp.x0 + picked.m.col,
                            vp.y0 + (picked.m.row - vp.row_offset),
                        ))
                        .ok();
                        out.queue(SetForegroundColor(Color::DarkRed)).ok();
                        out.queue(SetAttribute(Attribute::Bold)).ok();
                        out.queue(SetAttribute(Attribute::Reverse)).ok();
                        let _ = write!(out, "{ch}");
                        out.queue(SetAttribute(Attribute::Reset)).ok();
                    }
                }
            }
        }
    }

    // 3. Hairline HUD footer (100% theme-native ANSI, no hardcoded RGB).
    if term_rows >= 4 {
        let rule_row = term_rows.saturating_sub(2);
        out.queue(MoveTo(0, rule_row)).ok();
        out.queue(SetAttribute(Attribute::Dim)).ok();
        let _ = write!(out, "{}", "─".repeat(term_cols as usize));
        out.queue(SetAttribute(Attribute::Reset)).ok();
    }

    let bar_row = term_rows.saturating_sub(1);
    out.queue(MoveTo(0, bar_row)).ok();
    let max_cols = term_cols as usize;
    let mut used = 0usize;

    let write_seg = |out: &mut Vec<u8>, used: &mut usize, text: &str| {
        if *used >= max_cols {
            return;
        }
        let (clipped, cols) = clip_to_columns(text, max_cols - *used);
        *used += cols;
        out.extend_from_slice(clipped.as_bytes());
    };

    let write_pill = |out: &mut Vec<u8>, used: &mut usize, label: &str| {
        out.queue(SetForegroundColor(Color::DarkRed)).ok();
        out.queue(SetAttribute(Attribute::Bold)).ok();
        out.queue(SetAttribute(Attribute::Reverse)).ok();
        write_seg(out, used, label);
        out.queue(SetAttribute(Attribute::Reset)).ok();
    };

    let write_key = |out: &mut Vec<u8>, used: &mut usize, key: &str, desc: &str| {
        out.queue(SetForegroundColor(Color::DarkYellow)).ok();
        out.queue(SetAttribute(Attribute::Bold)).ok();
        write_seg(out, used, key);
        out.queue(SetAttribute(Attribute::Reset)).ok();
        write_seg(out, used, " ");
        write_seg(out, used, desc);
    };

    let write_sep = |out: &mut Vec<u8>, used: &mut usize| {
        out.queue(SetAttribute(Attribute::Dim)).ok();
        write_seg(out, used, " · ");
        out.queue(SetAttribute(Attribute::Reset)).ok();
    };

    write_seg(out, &mut used, " ");
    match phase {
        Phase::WaitLeapChar1 {
            no_match: Some(pair),
        } => {
            write_pill(out, &mut used, " LEAP ");
            write_seg(out, &mut used, " ");
            out.queue(SetForegroundColor(Color::DarkRed)).ok();
            write_seg(out, &mut used, &format!("no match \"{pair}\""));
            out.queue(SetAttribute(Attribute::Reset)).ok();
            write_sep(out, &mut used);
            write_key(out, &mut used, "2 chars", "(smartcase)");
        }
        Phase::WaitLeapChar1 { no_match: None } => {
            write_pill(out, &mut used, " LEAP ");
            write_seg(out, &mut used, " ");
            write_key(out, &mut used, "2 chars", "(smartcase)");
        }
        Phase::WaitLeapChar2 { c1 } => {
            write_pill(out, &mut used, " LEAP ");
            write_seg(out, &mut used, " ");
            write_key(out, &mut used, &format!("{c1}_"), "2nd char");
            write_sep(out, &mut used);
            write_key(out, &mut used, "⌫", "undo");
        }
        Phase::SelectHint { typed } => {
            let tag = if mode == HintMode::Leap {
                " LEAP "
            } else {
                " HINTS "
            };
            write_pill(out, &mut used, tag);
            write_seg(out, &mut used, " ");
            if typed.is_empty() {
                out.queue(SetAttribute(Attribute::Dim)).ok();
                write_seg(out, &mut used, &format!("({}) ", items.len()));
                out.queue(SetAttribute(Attribute::Reset)).ok();
                write_key(out, &mut used, "hint", "select");
                write_sep(out, &mut used);
                write_key(out, &mut used, "⇧hint", "paste");
                write_sep(out, &mut used);
                write_key(out, &mut used, "^hint", "open");
            } else {
                write_key(out, &mut used, &format!("{typed}_"), "prefix");
                write_sep(out, &mut used);
                write_key(out, &mut used, "⌫", "undo");
            }
        }
        Phase::SelectAction { picked_idx } => {
            let picked = &items[*picked_idx].m;
            let default_act = match mode {
                HintMode::Viewport => PickAction::Copy,
                HintMode::Leap => PickAction::CopyModeJump,
            };
            write_pill(out, &mut used, " ACTION ");
            out.queue(SetAttribute(Attribute::Dim)).ok();
            write_seg(out, &mut used, &format!(" [{}] ", picked.kind.label()));
            out.queue(SetAttribute(Attribute::Reset)).ok();
            let acts = available_actions(picked.kind);
            for (i, act) in acts.into_iter().enumerate() {
                if i > 0 {
                    write_sep(out, &mut used);
                }
                let k = if act == default_act {
                    format!("{}/⏎", act.key())
                } else {
                    act.key().to_string()
                };
                write_key(out, &mut used, &k, act.name());
            }
        }
    }

    // Right-align "Esc cancel " when there is room.
    let esc_hint = "Esc cancel ";
    let esc_len = esc_hint.chars().count();
    if used + esc_len + 2 <= max_cols {
        write_spaces(out, (max_cols - used - esc_len) as u16);
        used = max_cols - esc_len;
        out.queue(SetAttribute(Attribute::Dim)).ok();
        write_seg(out, &mut used, esc_hint);
    }

    out.queue(SetAttribute(Attribute::Reset)).ok();
    write_spaces(out, (max_cols - used) as u16);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn redraw_overwrites_stale_hints_and_hud_without_clearing_screen() {
        let (rows, cols) = (6, 72);
        let panes = [PaneView {
            block_id: String::new(),
            rect: [0.25, 0.0, 0.5, 1.0],
            cwd: None,
            grid: ScreenGrid::from_vt("https://example.com\r\n界", 4, 36),
            is_source: true,
        }];
        let viewports = compute_viewports(&panes, cols, rows - 2);
        let mode = HintMode::Viewport;
        let mut items = build_labeled(&panes, &viewports, mode, None);
        assert_eq!(items.len(), 1);
        items[0].label = "as".into();
        let frame = |typed: &str| {
            let phase = Phase::SelectHint {
                typed: typed.into(),
            };
            let mut out = Vec::new();
            render_frame(
                &mut out, &panes, &viewports, &items, &phase, mode, cols, rows,
            );
            assert!(!out.windows(4).any(|seq| seq == b"\x1b[2J"));
            out
        };

        let mut terminal = vt100::Parser::new(rows, cols, 0);
        terminal.process(b"stale gap\x1b[2;57Hstale gap");
        terminal.process(&frame(""));
        let first = terminal.screen().contents();
        assert!(first.contains("astps://example.com"), "{first:?}");
        terminal.process(&frame("a"));

        let mut fresh = vt100::Parser::new(rows, cols, 0);
        fresh.process(&frame("a"));
        assert_eq!(
            terminal.screen().contents_formatted(),
            fresh.screen().contents_formatted()
        );
        assert!(terminal.screen().contents().contains("sttps://example.com"));
        assert!(terminal.screen().contents().contains('界'));
        assert!(terminal.screen().contents().contains("prefix"));
        assert!(!terminal.screen().contents().contains("stale gap"));
        assert!(!terminal.screen().contents().contains("open"));
    }

    #[test]
    fn viewport_tokens_and_badges_share_one_accent() {
        let (rows, cols) = (6, 72);
        let panes = [PaneView {
            block_id: String::new(),
            rect: [0.0, 0.0, 1.0, 1.0],
            cwd: None,
            grid: ScreenGrid::from_vt("URL https://example.com\r\nFile ./src/main.rs", 4, cols),
            is_source: true,
        }];
        let mode = HintMode::Viewport;
        let viewports = compute_viewports(&panes, cols, rows - 2);
        let items = build_labeled(&panes, &viewports, mode, None);
        assert_eq!(items.len(), 2);
        let mut frame = Vec::new();
        render_frame(
            &mut frame,
            &panes,
            &viewports,
            &items,
            &Phase::SelectHint {
                typed: String::new(),
            },
            mode,
            cols,
            rows,
        );
        let mut terminal = vt100::Parser::new(rows, cols, 0);
        terminal.process(&frame);
        for item in &items {
            let badge = terminal.screen().cell(item.m.row, item.m.col).unwrap();
            let token = terminal
                .screen()
                .cell(item.m.row, item.m.col + item.label.len() as u16)
                .unwrap();
            assert_eq!(badge.fgcolor(), vt100::Color::Idx(1));
            assert!(badge.inverse());
            assert_eq!(token.fgcolor(), badge.fgcolor());
            assert!(token.bold());
            assert!(!token.inverse());
            assert!(!token.underline());
        }
        let context = terminal.screen().cell(0, 0).unwrap();
        assert_eq!(context.fgcolor(), vt100::Color::Default);
        assert!(!context.bold());
    }

    #[test]
    fn backdrop_clips_wide_cells_and_keeps_split_seams() {
        let pane = |rect, text| PaneView {
            block_id: String::new(),
            rect,
            cwd: None,
            grid: ScreenGrid::from_vt(text, 4, 12),
            is_source: false,
        };
        let panes = [
            pane([0.5, 0.5, 0.5, 0.5], "bottom"),
            pane([0.5, 0.0, 0.5, 0.5], "top"),
            pane([0.0, 0.0, 0.5, 1.0], "12345界\r\nleft"),
        ];
        let viewports = compute_viewports(&panes, 12, 4);
        let mut frame = Vec::new();
        write_backdrop(&mut frame, &panes, &viewports, 12, 4);
        let mut terminal = vt100::Parser::new(4, 12, 0);
        terminal.process(&frame);
        let contents = terminal.screen().contents();
        let lines: Vec<_> = contents.lines().collect();
        assert_eq!(lines[0], "12345 │top  ");
        assert_eq!(lines[1], "left  │     ");
        assert_eq!(lines[2], "      ──────");
        assert_eq!(lines[3], "      │botto");
    }

    #[test]
    fn labels_are_prefix_free() {
        let labels = generate_labels(60);
        assert_eq!(labels.len(), 60);
        for (i, a) in labels.iter().enumerate() {
            for (j, b) in labels.iter().enumerate() {
                if i != j {
                    assert!(!b.starts_with(a.as_str()), "{a} is a prefix of {b}");
                }
            }
        }
    }
}

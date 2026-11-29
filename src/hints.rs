use crate::actions::{available_actions, execute_action, ActionContext, PickAction};
use crate::patterns::{find_leap_targets, find_viewport_hints, HintMatch, TokenKind};
use crate::rex::RexClient;
use crate::screen::ScreenGrid;
use crossterm::cursor::{Hide, MoveTo, Show};
use crossterm::event::{self, Event, KeyCode, KeyEvent, KeyModifiers};
use crossterm::style::{Attribute, Color, ResetColor, SetAttribute, SetForegroundColor};
use crossterm::terminal::{
    self, disable_raw_mode, enable_raw_mode, Clear, ClearType, EnterAlternateScreen,
    LeaveAlternateScreen,
};
use crossterm::QueueableCommand;
use std::io::{self, Write};
use std::time::{Duration, Instant};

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

struct LabeledMatch {
    label: String,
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
    pub cwd: Option<String>,
    pub viewer: Option<String>,
    pub editor: String,
    pub zoomed: bool,
}

pub fn run_hints(rex: &RexClient, cfg: HintsConfig) -> Result<(), String> {
    let (pane_rows, pane_cols) = rex.block_size(&rex.block).unwrap_or((40, 120));
    let vt = rex.block_format(&rex.block, "vt", false, 262_144, false)?;
    let grid = ScreenGrid::from_vt(&vt, pane_rows, pane_cols);

    let mut stdout = io::stdout();
    enable_raw_mode().map_err(|e| e.to_string())?;
    let _ = stdout
        .queue(EnterAlternateScreen)
        .and_then(|s| s.queue(Hide));
    let _ = stdout.flush();

    let result = run_tui_loop(rex, &grid, &cfg);

    let _ = stdout
        .queue(Show)
        .and_then(|s| s.queue(LeaveAlternateScreen));
    let _ = stdout.flush();
    let _ = disable_raw_mode();

    match result {
        Ok(Some((action, picked))) => {
            let act_ctx = ActionContext {
                rex,
                cwd: cfg.cwd.as_deref(),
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
    grid: &ScreenGrid,
    mode: HintMode,
    leap_pair: Option<(char, char)>,
    row_offset: u16,
    avail_rows: u16,
) -> Vec<LabeledMatch> {
    let raw = match mode {
        HintMode::Viewport => find_viewport_hints(grid, row_offset, avail_rows),
        HintMode::Leap => match leap_pair {
            Some((c1, c2)) => find_leap_targets(grid, c1, c2, row_offset, avail_rows),
            None => Vec::new(),
        },
    };
    let labels = generate_labels(raw.len());
    raw.into_iter()
        .zip(labels)
        .map(|(m, label)| LabeledMatch { label, m })
        .collect()
}

fn run_tui_loop(
    _rex: &RexClient,
    grid: &ScreenGrid,
    cfg: &HintsConfig,
) -> Result<Option<(PickAction, HintMatch)>, String> {
    // Wait briefly if Rex hasn't delivered the float's resized dimensions yet.
    let start = Instant::now();
    while start.elapsed() < Duration::from_millis(120) {
        if let Ok((c, r)) = terminal::size() {
            if c != 80 || r != 24 {
                break;
            }
        }
        if event::poll(Duration::from_millis(15)).unwrap_or(false) {
            if let Ok(Event::Resize(_, _)) = event::read() {
                break;
            }
        }
    }

    let mut leap_pair: Option<(char, char)> = None;
    let mut phase = match cfg.mode {
        HintMode::Viewport => Phase::SelectHint {
            typed: String::new(),
        },
        HintMode::Leap => Phase::WaitLeapChar1 { no_match: None },
    };

    let (mut term_cols, mut term_rows) = terminal::size().unwrap_or((grid.cols, grid.rows));
    // Reserve 2 bottom rows for the hairline divider + HUD footer (or 1 on tiny panes).
    let footer_rows: u16 = if term_rows >= 4 { 2 } else { 1 };
    let mut avail_rows = term_rows.saturating_sub(footer_rows).max(1);
    let mut row_offset = grid.fit_row_offset(avail_rows);
    let mut items = build_labeled(grid, cfg.mode, leap_pair, row_offset, avail_rows);

    loop {
        render_frame(
            grid, &items, &phase, cfg.mode, row_offset, avail_rows, term_cols, term_rows,
        )?;

        let ev = event::read().map_err(|e| e.to_string())?;
        match ev {
            Event::Resize(c, r) => {
                term_cols = c;
                term_rows = r;
                let footer_rows: u16 = if term_rows >= 4 { 2 } else { 1 };
                avail_rows = term_rows.saturating_sub(footer_rows).max(1);
                row_offset = grid.fit_row_offset(avail_rows);
                items = build_labeled(grid, cfg.mode, leap_pair, row_offset, avail_rows);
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
                                items = build_labeled(
                                    grid,
                                    HintMode::Leap,
                                    leap_pair,
                                    row_offset,
                                    avail_rows,
                                );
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
                                    return Ok(Some((PickAction::Open, items[idx].m.clone())));
                                }
                                if ch.is_ascii_uppercase()
                                    || modifiers.contains(KeyModifiers::SHIFT)
                                {
                                    return Ok(Some((PickAction::Paste, items[idx].m.clone())));
                                }
                                phase = Phase::SelectAction { picked_idx: idx };
                            } else if !items.iter().any(|it| it.label.starts_with(typed.as_str())) {
                                typed.pop();
                            }
                        }
                        _ => {}
                    },
                    Phase::SelectAction { picked_idx } => {
                        let picked = &items[*picked_idx].m;
                        let allowed = available_actions(picked.kind);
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
                                return Ok(Some((default_act, picked.clone())));
                            }
                            KeyCode::Char(ch) => {
                                let k = ch.to_ascii_lowercase();
                                if let Some(&act) = allowed.iter().find(|a| a.key() == k) {
                                    return Ok(Some((act, picked.clone())));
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

fn token_style(kind: TokenKind) -> (Option<Color>, bool) {
    match kind {
        TokenKind::Url => (Some(Color::DarkBlue), true),
        TokenKind::Path => (Some(Color::DarkGreen), false),
        TokenKind::GitSha | TokenKind::Uuid | TokenKind::Ip => (Some(Color::DarkMagenta), false),
        TokenKind::Docker | TokenKind::K8s => (Some(Color::DarkCyan), false),
        TokenKind::Word | TokenKind::Quote | TokenKind::SQuote | TokenKind::Line => (None, false),
    }
}

#[allow(clippy::too_many_arguments)]
fn render_frame(
    grid: &ScreenGrid,
    items: &[LabeledMatch],
    phase: &Phase,
    mode: HintMode,
    row_offset: u16,
    avail_rows: u16,
    term_cols: u16,
    term_rows: u16,
) -> Result<(), String> {
    let mut out = io::stdout();
    out.queue(Clear(ClearType::All))
        .map_err(|e| e.to_string())?;

    // 1. Draw dimmed underlying terminal text using theme's own fg + Dim (\x1b[2m).
    out.queue(ResetColor).ok();
    out.queue(SetAttribute(Attribute::Dim)).ok();
    for display_r in 0..avail_rows {
        let src_r = row_offset + display_r;
        if let Some(line) = grid.visual_rows.get(src_r as usize) {
            out.queue(MoveTo(0, display_r)).ok();
            let truncated: String = line.chars().take(term_cols as usize).collect();
            let _ = write!(out, "{truncated}");
        }
    }
    out.queue(SetAttribute(Attribute::Reset)).ok();

    // 2. Draw semantic-colored tokens & coral reverse hint badges.
    match phase {
        Phase::WaitLeapChar1 { .. } | Phase::WaitLeapChar2 { .. } => {}
        Phase::SelectHint { typed } => {
            for it in items {
                if !typed.is_empty() && !it.label.starts_with(typed.as_str()) {
                    continue;
                }
                let (fg, underline) = token_style(it.m.kind);
                out.queue(SetAttribute(Attribute::Reset)).ok();
                if let Some(color) = fg {
                    out.queue(SetForegroundColor(color)).ok();
                }
                if underline {
                    out.queue(SetAttribute(Attribute::Underlined)).ok();
                }
                for &(r, c, len) in &it.m.spans {
                    if r < row_offset || r >= row_offset + avail_rows {
                        continue;
                    }
                    let dr = r - row_offset;
                    if c >= term_cols {
                        continue;
                    }
                    if let Some(row_txt) = grid.visual_rows.get(r as usize) {
                        let slice: String = row_txt
                            .chars()
                            .skip(c as usize)
                            .take(len as usize)
                            .collect();
                        out.queue(MoveTo(c, dr)).ok();
                        let _ = write!(out, "{slice}");
                    }
                }
                out.queue(SetAttribute(Attribute::Reset)).ok();

                // Hint badge: ANSI 1 (Red/Coral) + Bold + Reverse so text uses theme bg.
                let dr = it.m.row - row_offset;
                if it.m.col < term_cols {
                    let remaining = &it.label[typed.len()..];
                    out.queue(MoveTo(it.m.col, dr)).ok();
                    out.queue(SetForegroundColor(Color::DarkRed)).ok();
                    out.queue(SetAttribute(Attribute::Bold)).ok();
                    out.queue(SetAttribute(Attribute::Reverse)).ok();
                    let _ = write!(out, "{remaining}");
                    out.queue(SetAttribute(Attribute::Reset)).ok();
                }
            }
        }
        Phase::SelectAction { picked_idx } => {
            let picked = &items[*picked_idx].m;
            // Selected token: Bold + Underlined ANSI 3 (Yellow/Gold)
            out.queue(SetAttribute(Attribute::Reset)).ok();
            out.queue(SetForegroundColor(Color::DarkYellow)).ok();
            out.queue(SetAttribute(Attribute::Bold)).ok();
            out.queue(SetAttribute(Attribute::Underlined)).ok();
            for &(r, c, len) in &picked.spans {
                if r < row_offset || r >= row_offset + avail_rows {
                    continue;
                }
                if let Some(row_txt) = grid.visual_rows.get(r as usize) {
                    let slice: String = row_txt
                        .chars()
                        .skip(c as usize)
                        .take(len as usize)
                        .collect();
                    out.queue(MoveTo(c, r - row_offset)).ok();
                    let _ = write!(out, "{slice}");
                }
            }
            out.queue(SetAttribute(Attribute::Reset)).ok();

            // Leap starting-char anchor: Bold + Reverse ANSI 1 (Red/Coral) on top of token
            if mode == HintMode::Leap
                && picked.row >= row_offset
                && picked.row < row_offset + avail_rows
                && picked.col < term_cols
            {
                if let Some(row_txt) = grid.visual_rows.get(picked.row as usize) {
                    if let Some(ch) = row_txt.chars().nth(picked.col as usize) {
                        out.queue(MoveTo(picked.col, picked.row - row_offset)).ok();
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

    let write_seg = |out: &mut io::Stdout, used: &mut usize, text: &str| {
        if *used >= max_cols {
            return;
        }
        let rem = max_cols - *used;
        let clipped: String = text.chars().take(rem).collect();
        *used += clipped.chars().count();
        let _ = write!(out, "{clipped}");
    };

    let write_pill = |out: &mut io::Stdout, used: &mut usize, label: &str| {
        out.queue(SetForegroundColor(Color::DarkRed)).ok();
        out.queue(SetAttribute(Attribute::Bold)).ok();
        out.queue(SetAttribute(Attribute::Reverse)).ok();
        write_seg(out, used, label);
        out.queue(SetAttribute(Attribute::Reset)).ok();
    };

    let write_key = |out: &mut io::Stdout, used: &mut usize, key: &str, desc: &str| {
        out.queue(SetForegroundColor(Color::DarkYellow)).ok();
        out.queue(SetAttribute(Attribute::Bold)).ok();
        write_seg(out, used, key);
        out.queue(SetAttribute(Attribute::Reset)).ok();
        write_seg(out, used, " ");
        write_seg(out, used, desc);
    };

    let write_sep = |out: &mut io::Stdout, used: &mut usize| {
        out.queue(SetAttribute(Attribute::Dim)).ok();
        write_seg(out, used, " · ");
        out.queue(SetAttribute(Attribute::Reset)).ok();
    };

    write_seg(&mut out, &mut used, " ");
    match phase {
        Phase::WaitLeapChar1 {
            no_match: Some(pair),
        } => {
            write_pill(&mut out, &mut used, " LEAP ");
            write_seg(&mut out, &mut used, " ");
            out.queue(SetForegroundColor(Color::DarkRed)).ok();
            write_seg(&mut out, &mut used, &format!("no match \"{pair}\""));
            out.queue(SetAttribute(Attribute::Reset)).ok();
            write_sep(&mut out, &mut used);
            write_key(&mut out, &mut used, "2 chars", "(smartcase)");
        }
        Phase::WaitLeapChar1 { no_match: None } => {
            write_pill(&mut out, &mut used, " LEAP ");
            write_seg(&mut out, &mut used, " ");
            write_key(&mut out, &mut used, "2 chars", "(smartcase)");
        }
        Phase::WaitLeapChar2 { c1 } => {
            write_pill(&mut out, &mut used, " LEAP ");
            write_seg(&mut out, &mut used, " ");
            write_key(&mut out, &mut used, &format!("{c1}_"), "2nd char");
            write_sep(&mut out, &mut used);
            write_key(&mut out, &mut used, "⌫", "undo");
        }
        Phase::SelectHint { typed } => {
            let tag = if mode == HintMode::Leap {
                " LEAP "
            } else {
                " HINTS "
            };
            write_pill(&mut out, &mut used, tag);
            write_seg(&mut out, &mut used, " ");
            if typed.is_empty() {
                out.queue(SetAttribute(Attribute::Dim)).ok();
                write_seg(&mut out, &mut used, &format!("({}) ", items.len()));
                out.queue(SetAttribute(Attribute::Reset)).ok();
                write_key(&mut out, &mut used, "hint", "select");
                write_sep(&mut out, &mut used);
                write_key(&mut out, &mut used, "⇧hint", "paste");
                write_sep(&mut out, &mut used);
                write_key(&mut out, &mut used, "^hint", "open");
            } else {
                write_key(&mut out, &mut used, &format!("{typed}_"), "prefix");
                write_sep(&mut out, &mut used);
                write_key(&mut out, &mut used, "⌫", "undo");
            }
        }
        Phase::SelectAction { picked_idx } => {
            let picked = &items[*picked_idx].m;
            let default_act = match mode {
                HintMode::Viewport => PickAction::Copy,
                HintMode::Leap => PickAction::CopyModeJump,
            };
            write_pill(&mut out, &mut used, " ACTION ");
            out.queue(SetAttribute(Attribute::Dim)).ok();
            write_seg(&mut out, &mut used, &format!(" [{}] ", picked.kind.label()));
            out.queue(SetAttribute(Attribute::Reset)).ok();
            let acts = available_actions(picked.kind);
            for (i, act) in acts.into_iter().enumerate() {
                if i > 0 {
                    write_sep(&mut out, &mut used);
                }
                let k = if act == default_act {
                    format!("{}/⏎", act.key())
                } else {
                    act.key().to_string()
                };
                write_key(&mut out, &mut used, &k, act.name());
            }
        }
    }

    // Right-align "Esc cancel " when there is room.
    let esc_hint = "Esc cancel ";
    let esc_len = esc_hint.chars().count();
    if used + esc_len + 2 <= max_cols {
        out.queue(MoveTo((max_cols - esc_len) as u16, bar_row)).ok();
        out.queue(SetAttribute(Attribute::Dim)).ok();
        let _ = write!(out, "{esc_hint}");
    }

    out.queue(SetAttribute(Attribute::Reset)).ok();
    out.flush().map_err(|e| e.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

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

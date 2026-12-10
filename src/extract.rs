use crate::actions::{copy_to_clipboard, execute_action, ActionContext, PickAction};
use crate::hyperlinks::extract_hyperlinks;
use crate::patterns::{extract_items, FilterKind, TokenKind};
use crate::rex::RexClient;
use serde::{Deserialize, Serialize};
use std::collections::HashSet;
use std::env;
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum GrabScope {
    Window,
    Scrollback,
}

impl GrabScope {
    pub fn from_str_loose(s: &str) -> Self {
        match s.to_ascii_lowercase().as_str() {
            "scrollback" | "full" => Self::Scrollback,
            _ => Self::Window,
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            Self::Window => "window",
            Self::Scrollback => "scrollback",
        }
    }

    pub fn next(self) -> Self {
        match self {
            Self::Window => Self::Scrollback,
            Self::Scrollback => Self::Window,
        }
    }
}

#[derive(Debug, Serialize, Deserialize)]
struct ExtractState {
    session: String,
    block: String,
    rex_bin: String,
    filter: FilterKind,
    scope: GrabScope,
    zoomed: bool,
    cache_dir: String,
}

#[derive(Debug, Deserialize, Serialize)]
struct PaneCapture {
    block: String,
    text: String,
}

#[derive(Debug, Deserialize, Serialize)]
struct Candidate {
    value: String,
    kind: TokenKind,
    block: String,
}

pub struct ExtractConfig {
    pub filter: FilterKind,
    pub scope: GrabScope,
    pub zoomed: bool,
    pub editor: String,
    pub viewer: Option<String>,
}

impl ExtractState {
    fn prompt(&self) -> String {
        format!("extract [{} | {}]> ", self.filter.name(), self.scope.name())
    }

    fn load_scope(&self, format: &str) -> Result<Vec<PaneCapture>, String> {
        let cache_file =
            Path::new(&self.cache_dir).join(format!("{}.{format}.json", self.scope.name()));
        if let Ok(cached) = fs::read(&cache_file) {
            return serde_json::from_slice(&cached).map_err(|e| e.to_string());
        }

        let rex = RexClient {
            bin: PathBuf::from(&self.rex_bin),
            session: self.session.clone(),
            block: self.block.clone(),
        };

        let blocks = if self.zoomed {
            vec![self.block.clone()]
        } else {
            rex.active_window_terminal_blocks()?
        };
        let mut panes = Vec::new();
        for block in blocks {
            let capture = match self.scope {
                GrabScope::Window => rex.block_format_active(&block, format),
                GrabScope::Scrollback => rex.block_format(&block, format, true, 262_144, true),
            };
            if let Ok(text) = capture {
                panes.push(PaneCapture { block, text });
            }
        }
        let cached = serde_json::to_vec(&panes).map_err(|e| e.to_string())?;
        let _ = fs::write(&cache_file, cached);
        Ok(panes)
    }

    fn emit_candidates(&self) -> Result<String, String> {
        let format = if self.filter == FilterKind::Osc8 {
            "vt"
        } else {
            "text"
        };
        build_candidates(&self.load_scope(format)?, self.filter)
    }
}

fn build_candidates(panes: &[PaneCapture], filter: FilterKind) -> Result<String, String> {
    let mut out = String::new();
    let mut seen = HashSet::new();
    for (index, pane) in panes.iter().enumerate() {
        if filter == FilterKind::Osc8 {
            for link in extract_hyperlinks(&pane.text) {
                if !seen.insert((link.label.clone(), Some(link.target.clone()))) {
                    continue;
                }
                let display = if link.label == link.target {
                    link.label
                } else {
                    format!("{} · {}", link.label, link.target)
                };
                let pick = Candidate {
                    value: link.target,
                    kind: TokenKind::Url,
                    block: pane.block.clone(),
                };
                append_candidate(&mut out, &display, "osc8", &pick)?;
            }
            continue;
        }
        for it in extract_items(&pane.text, filter) {
            // Identical paths in different panes can resolve to different files.
            let distinct_path = it.kind == TokenKind::Path
                && !Path::new(&it.text).is_absolute()
                && !it.text.starts_with("~/");
            let origin = distinct_path.then(|| pane.block.clone());
            if !seen.insert((it.text.clone(), origin)) {
                continue;
            }
            let tag = if distinct_path && panes.len() > 1 {
                format!("path · pane {}", index + 1)
            } else if it.is_alt {
                format!("{}:alt", it.kind.label())
            } else {
                it.kind.label().to_string()
            };
            let pick = Candidate {
                value: it.text,
                kind: it.kind,
                block: pane.block.clone(),
            };
            append_candidate(&mut out, &pick.value, &tag, &pick)?;
        }
    }
    Ok(out)
}

// fzf displays/searches field 1 and returns the untransformed row. The JSON
// value in field 2 preserves delimiters and differs from the label for OSC 8.
fn append_candidate(
    out: &mut String,
    display: &str,
    tag: &str,
    pick: &Candidate,
) -> Result<(), String> {
    out.extend(
        display
            .chars()
            .map(|c| if c.is_control() { ' ' } else { c }),
    );
    out.push_str(&format!(" \x1b[90m[{tag}]\x1b[0m\t"));
    out.push_str(&serde_json::to_string(pick).map_err(|e| e.to_string())?);
    out.push('\n');
    Ok(())
}

fn parse_candidate(row: &str) -> Result<Candidate, String> {
    let (_, value) = row.split_once('\t').ok_or("missing picker value")?;
    serde_json::from_str(value).map_err(|e| e.to_string())
}

fn target_action(key: &str, pick: &Candidate) -> Result<PickAction, String> {
    match (key, pick.kind) {
        ("ctrl-o", TokenKind::Path) => Ok(PickAction::Open),
        ("ctrl-o", TokenKind::Url)
            if pick.value.starts_with("https://") || pick.value.starts_with("http://") =>
        {
            Ok(PickAction::Open)
        }
        ("ctrl-e", TokenKind::Path) => Ok(PickAction::Edit),
        ("ctrl-o", _) => Err("Open needs a file path or an HTTP(S) link".into()),
        _ => Err("Edit needs a file path".into()),
    }
}

pub fn run_emit(
    state_path: &Path,
    next_filter: bool,
    next_scope: bool,
    prompt_only: bool,
) -> Result<(), String> {
    let raw = fs::read_to_string(state_path)
        .map_err(|e| format!("failed to read state {:?}: {e}", state_path))?;
    let mut state: ExtractState =
        serde_json::from_str(&raw).map_err(|e| format!("invalid state JSON: {e}"))?;

    if next_filter {
        state.filter = state.filter.next();
    }
    if next_scope {
        state.scope = state.scope.next();
    }
    if next_filter || next_scope {
        let updated = serde_json::to_string(&state).map_err(|e| e.to_string())?;
        fs::write(state_path, updated).map_err(|e| e.to_string())?;
    }

    if prompt_only {
        print!("{}", state.prompt());
        return Ok(());
    }

    let candidates = state.emit_candidates()?;
    print!("{candidates}");
    Ok(())
}

pub fn run_extract(rex: &RexClient, config: ExtractConfig) -> Result<(), String> {
    let ExtractConfig {
        filter,
        scope,
        zoomed,
        editor,
        viewer,
    } = config;
    let fzf_bin = env::var("FZF_BIN")
        .ok()
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "fzf".to_string());

    let self_exe = env::current_exe()
        .map_err(|e| format!("failed to resolve current exe: {e}"))?
        .to_string_lossy()
        .to_string();

    let cache_dir = env::temp_dir().join(format!("rex-grapple-{}", std::process::id()));
    fs::create_dir_all(&cache_dir).map_err(|e| e.to_string())?;
    let state_path = cache_dir.join("state.json");

    let state = ExtractState {
        session: rex.session.clone(),
        block: rex.block.clone(),
        rex_bin: rex.bin.to_string_lossy().to_string(),
        filter,
        scope,
        zoomed,
        cache_dir: cache_dir.to_string_lossy().to_string(),
    };
    fs::write(
        &state_path,
        serde_json::to_string(&state).map_err(|e| e.to_string())?,
    )
    .map_err(|e| e.to_string())?;

    let initial = state.emit_candidates()?;
    let st_arg = shell_quote(&state_path.to_string_lossy());
    let exe_arg = shell_quote(&self_exe);

    let bind_filter = format!(
        "ctrl-f:transform-prompt({exe_arg} emit --state {st_arg} --next-filter --prompt)+reload({exe_arg} emit --state {st_arg})"
    );
    let bind_scope = format!(
        "ctrl-g:transform-prompt({exe_arg} emit --state {st_arg} --next-scope --prompt)+reload({exe_arg} emit --state {st_arg})"
    );

    let mut child = Command::new(&fzf_bin)
        .args([
            "--reverse",
            "--ansi",
            "--no-sort",
            "--multi",
            "--delimiter=\t",
            "--with-nth=1",
            "--nth=1",
            "--expect=enter,tab,ctrl-o,ctrl-e",
            "--prompt",
            &state.prompt(),
            "--header",
            "Enter: paste · Tab: copy · Shift-Tab: multi\nCtrl-o: open · Ctrl-e: edit · Ctrl-f: filter · Ctrl-g: scope",
            "--bind",
            "shift-tab:toggle+down",
            "--bind",
            &bind_filter,
            "--bind",
            &bind_scope,
        ])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .map_err(|e| {
            if e.kind() == std::io::ErrorKind::NotFound {
                format!(
                    "fzf not found (tried {fzf_bin}). Install fzf >= 0.48 or set setup({{ fzf_bin = \"/path/to/fzf\" }})."
                )
            } else {
                format!("failed to launch fzf ({fzf_bin}): {e}")
            }
        })?;

    if let Some(mut stdin) = child.stdin.take() {
        let _ = stdin.write_all(initial.as_bytes());
    }

    let output = child.wait_with_output().map_err(|e| e.to_string())?;

    if output.status.code() == Some(2) {
        let _ = fs::remove_dir_all(&cache_dir);
        let stderr = String::from_utf8_lossy(&output.stderr);
        return Err(format!(
            "fzf exited with code 2 (fzf >= 0.48 is required for live filter/scope switching): {}",
            stderr.trim()
        ));
    }

    // Re-read final state to check if active filter is `line` (newline join vs space join).
    let final_filter = fs::read_to_string(&state_path)
        .ok()
        .and_then(|s| serde_json::from_str::<ExtractState>(&s).ok())
        .map(|s| s.filter)
        .unwrap_or(filter);

    let _ = fs::remove_dir_all(&cache_dir);

    if output.status.success() {
        let stdout = String::from_utf8_lossy(&output.stdout);
        let mut lines = stdout.lines();
        let key = lines.next().unwrap_or("enter").trim();
        let picks = lines
            .filter(|line| !line.is_empty())
            .map(parse_candidate)
            .collect::<Result<Vec<_>, _>>()?;

        if matches!(key, "ctrl-o" | "ctrl-e") {
            let [pick] = picks.as_slice() else {
                return Err("Open and Edit need exactly one selected result".into());
            };
            let action = target_action(key, pick)?;
            let cwd = if pick.kind == TokenKind::Path {
                let cwd = rex.block_cwd(&pick.block);
                if cwd.is_none()
                    && !Path::new(&pick.value).is_absolute()
                    && !pick.value.starts_with("~/")
                {
                    return Err(
                        "cannot resolve a relative file path without its pane's working directory"
                            .into(),
                    );
                }
                cwd
            } else {
                None
            };
            let ctx = ActionContext {
                rex,
                target_block: &pick.block,
                client: None,
                cwd: cwd.as_deref(),
                viewer: viewer.as_deref(),
                editor: &editor,
                zoomed,
            };
            if execute_action(action, &pick.value, pick.kind, 0, 0, &ctx)? {
                return Ok(());
            }
        } else if !picks.is_empty() {
            let sep = if final_filter == FilterKind::Line {
                "\n"
            } else {
                " "
            };
            let joined = picks
                .into_iter()
                .map(|pick| pick.value)
                .collect::<Vec<_>>()
                .join(sep);
            if key == "tab" {
                copy_to_clipboard(&joined);
            } else {
                rex.block_paste(&rex.block, &joined)?;
            }
        }
    }

    let _ = rex.focus_block(&rex.block);
    if zoomed {
        let _ = rex.zoom_block(&rex.block);
    }
    Ok(())
}

fn shell_quote(s: &str) -> String {
    format!("'{}'", s.replace('\'', "'\\''"))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn candidate(value: &str, kind: TokenKind) -> Candidate {
        Candidate {
            value: value.into(),
            kind,
            block: "b1".into(),
        }
    }

    #[test]
    fn fzf_row_keeps_the_target_separate_from_display() {
        let mut row = String::new();
        let pick = candidate("https://example.org/a", TokenKind::Url);
        append_candidate(&mut row, "visible\tlabel", "osc8", &pick).unwrap();
        assert!(row.starts_with("visible label "));
        let decoded = parse_candidate(row.trim_end()).unwrap();
        assert_eq!(decoded.value, pick.value);
        assert_eq!(decoded.block, pick.block);
        assert_eq!(target_action("ctrl-o", &decoded), Ok(PickAction::Open));
    }

    #[test]
    fn fzf_row_round_trips_tabs_in_line_picks() {
        let mut row = String::new();
        append_candidate(
            &mut row,
            "one\ttwo",
            "line",
            &candidate("one\ttwo", TokenKind::Line),
        )
        .unwrap();
        assert_eq!(parse_candidate(row.trim_end()).unwrap().value, "one\ttwo");
    }

    #[test]
    fn relative_paths_keep_their_distinct_source_panes() {
        let panes = ["focused", "neighbor"].map(|block| PaneCapture {
            block: block.into(),
            text: "src/main.rs:12:4\n/tmp/shared.txt".into(),
        });
        let rows = build_candidates(&panes, FilterKind::Path).unwrap();
        let picks = rows
            .lines()
            .map(|row| parse_candidate(row).unwrap())
            .collect::<Vec<_>>();
        assert_eq!(picks.len(), 3);
        let relative = picks
            .iter()
            .filter(|pick| pick.value.starts_with("src/"))
            .collect::<Vec<_>>();
        assert_eq!(
            relative
                .iter()
                .map(|pick| pick.block.as_str())
                .collect::<Vec<_>>(),
            ["focused", "neighbor"]
        );
        assert_eq!(target_action("ctrl-e", relative[1]), Ok(PickAction::Edit));
        assert!(rows.contains("path · pane 2"));
    }

    #[test]
    fn only_explicit_file_paths_and_http_links_can_be_opened() {
        assert!(target_action("ctrl-o", &candidate("example.org", TokenKind::Url)).is_err());
        assert!(target_action("ctrl-o", &candidate("file:///etc/hosts", TokenKind::Url)).is_err());
        assert!(
            target_action("ctrl-e", &candidate("https://example.org", TokenKind::Url)).is_err()
        );
        assert!(target_action("ctrl-o", &candidate("plain words", TokenKind::Line)).is_err());
    }
}

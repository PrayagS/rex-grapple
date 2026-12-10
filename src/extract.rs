use crate::actions::copy_to_clipboard;
use crate::hyperlinks::extract_hyperlinks;
use crate::patterns::{extract_items, FilterKind};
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

impl ExtractState {
    fn prompt(&self) -> String {
        format!("extract [{} | {}]> ", self.filter.name(), self.scope.name())
    }

    fn load_scope_text(&self, format: &str) -> Result<String, String> {
        let cache_file = Path::new(&self.cache_dir).join(format!("{}.{format}", self.scope.name()));
        if let Ok(cached) = fs::read_to_string(&cache_file) {
            return Ok(cached);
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
        // Append the focused block last so `extract_items` (which walks lines in reverse)
        // surfaces the focused pane's newest output at the top of fzf.
        let mut combined = String::new();
        for bid in blocks.iter().rev() {
            let capture = match self.scope {
                GrabScope::Window => rex.block_format_active(bid, format),
                GrabScope::Scrollback => rex.block_format(bid, format, true, 262_144, true),
            };
            if let Ok(t) = capture {
                combined.push_str(&t);
                if format == "vt" {
                    // Do not let a link at the end of one capture span another pane.
                    combined.push_str("\x1b]8;;\x1b\\");
                }
                combined.push('\n');
            }
        }
        let text = combined;

        let _ = fs::write(&cache_file, &text);
        Ok(text)
    }

    fn emit_candidates(&self) -> Result<String, String> {
        let mut out = String::new();
        if self.filter == FilterKind::Osc8 {
            let mut seen = HashSet::new();
            for link in extract_hyperlinks(&self.load_scope_text("vt")?) {
                if !seen.insert((link.label.clone(), link.target.clone())) {
                    continue;
                }
                let display = if link.label == link.target {
                    link.label
                } else {
                    format!("{} · {}", link.label, link.target)
                };
                append_candidate(&mut out, &display, "osc8", &link.target)?;
            }
        } else {
            for it in extract_items(&self.load_scope_text("text")?, self.filter) {
                let tag = if it.is_alt {
                    format!("{}:alt", it.kind.label())
                } else {
                    it.kind.label().to_string()
                };
                append_candidate(&mut out, &it.text, &tag, &it.text)?;
            }
        }
        Ok(out)
    }
}

// fzf displays/searches field 1 and returns the untransformed row. The JSON
// value in field 2 preserves delimiters and differs from the label for OSC 8.
fn append_candidate(out: &mut String, display: &str, tag: &str, value: &str) -> Result<(), String> {
    out.extend(
        display
            .chars()
            .map(|c| if c.is_control() { ' ' } else { c }),
    );
    out.push_str(&format!(" \x1b[90m[{tag}]\x1b[0m\t"));
    out.push_str(&serde_json::to_string(value).map_err(|e| e.to_string())?);
    out.push('\n');
    Ok(())
}

fn candidate_value(row: &str) -> Result<String, String> {
    let (_, value) = row.split_once('\t').ok_or("missing picker value")?;
    serde_json::from_str(value).map_err(|e| e.to_string())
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

pub fn run_extract(
    rex: &RexClient,
    filter: FilterKind,
    scope: GrabScope,
    zoomed: bool,
) -> Result<(), String> {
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
            "--expect=enter,tab",
            "--prompt",
            &state.prompt(),
            "--header",
            "Enter: insert · Tab: copy · Shift-Tab: multi · Ctrl-f: filter · Ctrl-g: scope",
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
            .map(candidate_value)
            .collect::<Result<Vec<_>, _>>()?;

        if !picks.is_empty() {
            let sep = if final_filter == FilterKind::Line {
                "\n"
            } else {
                " "
            };
            let joined = picks.join(sep);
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

    #[test]
    fn fzf_row_keeps_the_target_separate_from_display() {
        let mut row = String::new();
        append_candidate(&mut row, "visible\tlabel", "osc8", "https://example.org/a").unwrap();
        assert!(row.starts_with("visible label "));
        assert_eq!(
            candidate_value(row.trim_end()).unwrap(),
            "https://example.org/a"
        );
    }

    #[test]
    fn fzf_row_round_trips_tabs_in_line_picks() {
        let mut row = String::new();
        append_candidate(&mut row, "one\ttwo", "line", "one\ttwo").unwrap();
        assert_eq!(candidate_value(row.trim_end()).unwrap(), "one\ttwo");
    }
}

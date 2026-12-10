use crate::patterns::TokenKind;
use crate::rex::RexClient;
use base64::Engine;
use serde_json::json;
use std::env;
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PickAction {
    Copy,
    CopyModeJump,
    Open,
    Edit,
    Tab,
    Paste,
}

impl PickAction {
    pub fn key(self) -> char {
        match self {
            Self::Copy => 'c',
            Self::CopyModeJump => 'j',
            Self::Open => 'o',
            Self::Edit => 'e',
            Self::Tab => 't',
            Self::Paste => 'p',
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            Self::Copy => "copy",
            Self::CopyModeJump => "copy-mode",
            Self::Open => "open",
            Self::Edit => "edit",
            Self::Tab => "tab",
            Self::Paste => "paste",
        }
    }
}

pub fn available_actions(kind: TokenKind) -> Vec<PickAction> {
    let mut list = vec![PickAction::Copy, PickAction::CopyModeJump];
    if matches!(kind, TokenKind::Url | TokenKind::Path) {
        list.push(PickAction::Open);
    }
    if kind == TokenKind::Path {
        list.push(PickAction::Edit);
        list.push(PickAction::Tab);
    }
    list.push(PickAction::Paste);
    list
}

/// Copies text via OSC 52 (works locally and on remote Rex hosts) and also tries
/// the local OS clipboard tool (`pbcopy` / `wl-copy` / `xclip`) as a fallback.
pub fn copy_to_clipboard(text: &str) {
    let b64 = base64::engine::general_purpose::STANDARD.encode(text.as_bytes());
    let mut stdout = io::stdout();
    let _ = write!(stdout, "\x1b]52;c;{b64}\x07");
    let _ = stdout.flush();

    #[cfg(target_os = "macos")]
    let candidates: &[(&str, &[&str])] = &[("pbcopy", &[])];
    #[cfg(not(target_os = "macos"))]
    let candidates: &[(&str, &[&str])] = &[
        ("wl-copy", &[]),
        ("xclip", &["-selection", "clipboard"]),
        ("xsel", &["--clipboard", "--input"]),
    ];

    for (cmd, args) in candidates {
        if let Ok(mut child) = Command::new(cmd)
            .args(*args)
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
        {
            if let Some(mut stdin) = child.stdin.take() {
                let _ = stdin.write_all(text.as_bytes());
            }
            let _ = child.wait();
            break;
        }
    }
}

/// Parses `path[:line[:col]]` into `(resolved_path, Option<line>, Option<col>)`.
pub fn parse_file_target(raw: &str, cwd: Option<&str>) -> (PathBuf, Option<u32>, Option<u32>) {
    let mut file_part = raw;
    let mut line: Option<u32> = None;
    let mut col: Option<u32> = None;

    let parts: Vec<&str> = raw.rsplitn(3, ':').collect();
    if parts.len() == 3 {
        if let (Ok(c), Ok(l)) = (parts[0].parse::<u32>(), parts[1].parse::<u32>()) {
            file_part = parts[2];
            line = Some(l);
            col = Some(c);
        } else if let Ok(l) = parts[0].parse::<u32>() {
            file_part = &raw[..raw.len() - parts[0].len() - 1];
            line = Some(l);
        }
    } else if parts.len() == 2 {
        if let Ok(l) = parts[0].parse::<u32>() {
            file_part = parts[1];
            line = Some(l);
        }
    }

    let expanded = if let Some(rest) = file_part.strip_prefix("~/") {
        env::var("HOME")
            .map(|h| PathBuf::from(h).join(rest))
            .unwrap_or_else(|_| PathBuf::from(file_part))
    } else if Path::new(file_part).is_absolute() {
        PathBuf::from(file_part)
    } else if let Some(base) = cwd {
        PathBuf::from(base).join(file_part)
    } else {
        PathBuf::from(file_part)
    };

    (expanded, line, col)
}

pub struct ActionContext<'a> {
    pub rex: &'a RexClient,
    /// Block containing the picked token (may differ from `rex.block` in window scope).
    pub target_block: &'a str,
    /// Rex client ID that invoked the overlay (needed for client actions like copy-mode jump).
    pub client: Option<&'a str>,
    pub cwd: Option<&'a str>,
    pub viewer: Option<&'a str>,
    pub editor: &'a str,
    pub zoomed: bool,
}

/// Executes the chosen post-pick action. Returns `true` if a new pane was opened
/// (so the caller should NOT refocus the original block).
pub fn execute_action(
    action: PickAction,
    token: &str,
    kind: TokenKind,
    row: u16,
    col: u16,
    ctx: &ActionContext<'_>,
) -> Result<bool, String> {
    match action {
        PickAction::Copy => {
            copy_to_clipboard(token);
            Ok(false)
        }
        PickAction::Paste => {
            ctx.rex.block_paste(&ctx.rex.block, token)?;
            Ok(false)
        }
        PickAction::CopyModeJump => {
            let _ = ctx.rex.focus_block(ctx.target_block);
            if ctx.zoomed && ctx.target_block == ctx.rex.block {
                let _ = ctx.rex.zoom_block(ctx.target_block);
            }
            let fallback_client;
            let client = match ctx.client.filter(|c| !c.is_empty()) {
                Some(c) => Some(c),
                None => {
                    fallback_client = ctx.rex.sole_session_app_client();
                    fallback_client.as_deref()
                }
            };
            ctx.rex.run_action(
                None,
                client,
                "grapple_copy_mode_jump",
                &json!({ "row": row, "col": col }),
            )?;
            Ok(true) // focus already restored and copy mode queued
        }
        PickAction::Open => {
            if kind == TokenKind::Url
                && (token.starts_with("http://") || token.starts_with("https://"))
            {
                if let Some(viewer) = ctx.viewer.filter(|v| !v.is_empty() && *v != "local") {
                    ctx.rex.run_action(
                        Some(viewer),
                        None,
                        "grapple_open_url",
                        &json!({ "url": token }),
                    )?;
                    return Ok(false);
                }
                open_os(token)?;
            } else {
                let (path, _, _) = parse_file_target(token, ctx.cwd);
                open_os(&path.to_string_lossy())?;
            }
            Ok(false)
        }
        PickAction::Edit | PickAction::Tab => {
            let (path, line, col_opt) = parse_file_target(token, ctx.cwd);
            let editor = if ctx.editor.is_empty() {
                env::var("EDITOR").unwrap_or_else(|_| "nvim".to_string())
            } else {
                ctx.editor.to_string()
            };
            let shell = env::var("SHELL")
                .ok()
                .filter(|s| !s.is_empty())
                .unwrap_or_else(|| "/bin/sh".to_string());
            let shell_flag = if shell.ends_with("/zsh") || shell.ends_with("/bash") {
                "-ic"
            } else {
                "-c"
            };
            let mut cmd = vec![
                shell,
                shell_flag.to_string(),
                format!("{editor} \"$@\""),
                "edit".to_string(),
            ];
            if let Some(l) = line {
                if editor.contains("vim") || editor.contains("nvim") {
                    if let Some(c) = col_opt {
                        cmd.push(format!("+call cursor({l},{c})"));
                    } else {
                        cmd.push(format!("+{l}"));
                    }
                } else {
                    cmd.push(format!("+{l}"));
                }
            }
            cmd.push(path.to_string_lossy().to_string());
            if action == PickAction::Tab {
                ctx.rex.new_window_command(cmd, ctx.cwd)?;
            } else {
                ctx.rex.new_split_command(ctx.target_block, cmd, ctx.cwd)?;
            }
            Ok(true)
        }
    }
}

fn open_os(target: &str) -> Result<(), String> {
    #[cfg(target_os = "macos")]
    let opener = "/usr/bin/open";
    #[cfg(not(target_os = "macos"))]
    let opener = "xdg-open";

    let status = Command::new(opener)
        .arg(target)
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .map_err(|e| format!("failed to run {opener}: {e}"))?;
    if !status.success() {
        return Err(format!("{opener} exited with {status}"));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_file_line_col_targets() {
        let (p, l, c) = parse_file_target("src/router/matcher.rs:184:12", Some("/work/gw"));
        assert_eq!(p, PathBuf::from("/work/gw/src/router/matcher.rs"));
        assert_eq!(l, Some(184));
        assert_eq!(c, Some(12));

        let (p2, l2, c2) = parse_file_target("/etc/hosts:5", Some("/work/gw"));
        assert_eq!(p2, PathBuf::from("/etc/hosts"));
        assert_eq!(l2, Some(5));
        assert_eq!(c2, None);
    }
}

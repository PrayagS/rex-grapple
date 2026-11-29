use serde::Deserialize;
use serde_json::{json, Value};
use std::env;
use std::path::PathBuf;
use std::process::Command;

#[derive(Debug, Clone)]
pub struct RexClient {
    pub bin: PathBuf,
    pub session: String,
    pub block: String,
}

#[derive(Debug, Deserialize)]
struct FormatResp {
    content: String,
    #[serde(default)]
    id: Option<u64>,
    #[serde(default)]
    eof: Option<bool>,
}

#[derive(Debug, Deserialize)]
struct BlobResp {
    #[serde(default)]
    content: String,
    #[serde(default)]
    eof: Option<bool>,
}

#[derive(Debug, Deserialize)]
struct SizeResp {
    rows: u16,
    columns: u16,
}

impl RexClient {
    pub fn new(session: String, block: String) -> Self {
        let bin = env::var("REX_BIN")
            .ok()
            .filter(|s| !s.is_empty())
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from("rex"));
        Self {
            bin,
            session,
            block,
        }
    }

    fn run_json(&self, args: &[&str]) -> Result<Value, String> {
        let out = Command::new(&self.bin)
            .args(args)
            .output()
            .map_err(|e| format!("failed to run {:?}: {e}", self.bin))?;
        if !out.status.success() {
            let err = String::from_utf8_lossy(&out.stderr);
            return Err(format!("rex {:?} failed: {}", args, err.trim()));
        }
        serde_json::from_slice(&out.stdout)
            .map_err(|e| format!("invalid JSON from rex {:?}: {e}", args))
    }

    pub fn api_call(&self, method: &str, payload: &Value) -> Result<Value, String> {
        let mut body = payload.clone();
        if let Some(obj) = body.as_object_mut() {
            obj.entry("session_id".to_string())
                .or_insert_with(|| json!(self.session));
        }
        let arg = body.to_string();
        self.run_json(&["api", "call", "-s", &self.session, method, &arg])
    }

    pub fn block_call(
        &self,
        block_id: &str,
        method: &str,
        payload: &Value,
    ) -> Result<Value, String> {
        let arg = payload.to_string();
        self.run_json(&[
            "block",
            "call",
            "-s",
            &self.session,
            "-b",
            block_id,
            method,
            &arg,
        ])
    }

    pub fn block_size(&self, block_id: &str) -> Result<(u16, u16), String> {
        let v = self.block_call(block_id, "size", &json!({}))?;
        let resp: SizeResp = serde_json::from_value(v).map_err(|e| e.to_string())?;
        Ok((resp.rows, resp.columns))
    }

    /// Reads block output via `format`. If `full` is true and the server paginates,
    /// follows `blob_read` chunks up to `max_total_bytes`.
    pub fn block_format(
        &self,
        block_id: &str,
        format: &str,
        unwrap: bool,
        max_bytes: usize,
        follow_blobs: bool,
    ) -> Result<String, String> {
        let mut req = json!({
            "format": format,
            "unwrap": unwrap,
        });
        if max_bytes > 0 {
            req["max_bytes"] = json!(max_bytes);
        }
        let v = self.block_call(block_id, "format", &req)?;
        let resp: FormatResp = serde_json::from_value(v).map_err(|e| e.to_string())?;
        let mut content = resp.content;

        if follow_blobs && resp.eof == Some(false) {
            if let Some(blob_id) = resp.id {
                let mut offset = content.len();
                let hard_cap = 2 * 1024 * 1024; // 2 MiB safety cap
                while offset < hard_cap {
                    let chunk_v = self.block_call(
                        block_id,
                        "blob_read",
                        &json!({ "id": blob_id, "offset": offset, "max_bytes": 131072 }),
                    )?;
                    let chunk: BlobResp =
                        serde_json::from_value(chunk_v).map_err(|e| e.to_string())?;
                    if chunk.content.is_empty() {
                        break;
                    }
                    offset += chunk.content.len();
                    content.push_str(&chunk.content);
                    if chunk.eof == Some(true) {
                        break;
                    }
                }
            }
        }
        Ok(content)
    }

    pub fn block_write(&self, block_id: &str, data: &str) -> Result<(), String> {
        self.block_call(block_id, "write", &json!({ "data": data }))?;
        Ok(())
    }

    pub fn focus_block(&self, block_id: &str) -> Result<(), String> {
        self.api_call("session.focus_block", &json!({ "block_id": block_id }))?;
        Ok(())
    }

    pub fn zoom_block(&self, block_id: &str) -> Result<(), String> {
        self.api_call("session.zoom_block", &json!({ "block_id": block_id }))?;
        Ok(())
    }

    pub fn block_cwd(&self, block_id: &str) -> Option<String> {
        if let Ok(v) = self.block_call(block_id, "process", &json!({})) {
            if let Some(cwd) = v
                .pointer("/foreground/cwd")
                .and_then(|c| c.as_str())
                .filter(|s| !s.is_empty())
            {
                return Some(cwd.to_string());
            }
        }
        if let Ok(v) = self.block_call(block_id, "pwd", &json!({})) {
            if let Some(cwd) = v
                .get("pwd")
                .or_else(|| v.get("path"))
                .and_then(|c| c.as_str())
                .filter(|s| !s.is_empty())
            {
                return Some(cwd.to_string());
            }
        }
        None
    }

    /// Returns all terminal block IDs in the session's active window, with `self.block` first.
    pub fn active_window_terminal_blocks(&self) -> Result<Vec<String>, String> {
        let v = self.api_call("session.view", &json!({}))?;
        let active_wid = v
            .get("active_window_id")
            .and_then(|x| x.as_str())
            .unwrap_or("");
        let mut ids = Vec::new();
        if let Some(windows) = v.get("windows").and_then(|x| x.as_array()) {
            for w in windows {
                let wid = w.get("window_id").and_then(|x| x.as_str()).unwrap_or("");
                if !active_wid.is_empty() && wid != active_wid {
                    continue;
                }
                if let Some(layers) = w.get("layers").and_then(|x| x.as_array()) {
                    for layer in layers {
                        if let Some(blocks) = layer.get("blocks").and_then(|x| x.as_array()) {
                            for b in blocks {
                                let is_term = b
                                    .get("creator_name")
                                    .and_then(|x| x.as_str())
                                    .map(|c| c == "com.superlogical.terminal")
                                    .unwrap_or(false);
                                if is_term {
                                    if let Some(id) = b.get("block_id").and_then(|x| x.as_str()) {
                                        if !ids.iter().any(|x| x == id) {
                                            ids.push(id.to_string());
                                        }
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }
        if ids.is_empty() {
            ids.push(self.block.clone());
        } else if let Some(pos) = ids.iter().position(|x| x == &self.block) {
            ids.swap(0, pos);
        }
        Ok(ids)
    }

    fn shell_block_layout(label: &str, cmd: Vec<String>, cwd: Option<&str>) -> Value {
        let mut opts = json!({
            "shell": "none",
            "command": cmd,
        });
        if let Some(dir) = cwd {
            opts["cwd"] = json!(dir);
        }
        json!({
            "block": {
                "flavor": "com.superlogical.terminal.shell",
                "label": label,
                "options": opts,
            }
        })
    }

    pub fn new_split_command(
        &self,
        anchor_block: &str,
        cmd: Vec<String>,
        cwd: Option<&str>,
    ) -> Result<(), String> {
        let payload = json!({
            "anchor_id": anchor_block,
            "direction": "horizontal",
            "side": "after",
            "focus": true,
            "layout": Self::shell_block_layout("edit", cmd, cwd),
        });
        self.api_call("session.new_split", &payload)?;
        Ok(())
    }

    pub fn new_window_command(&self, cmd: Vec<String>, cwd: Option<&str>) -> Result<(), String> {
        let payload = json!({
            "focus": true,
            "layout": Self::shell_block_layout("edit", cmd, cwd),
        });
        self.api_call("session.new_window", &payload)?;
        Ok(())
    }

    /// Runs a Rex Lua action via `rex do <action> --args <json>` (optionally targeting another server).
    pub fn run_action(
        &self,
        server: Option<&str>,
        action: &str,
        args: &Value,
    ) -> Result<(), String> {
        let mut cmd = Command::new(&self.bin);
        if let Some(s) = server {
            cmd.args(["-S", s]);
        }
        cmd.args([
            "do",
            "-s",
            &self.session,
            action,
            "--args",
            &args.to_string(),
        ]);
        let out = cmd
            .output()
            .map_err(|e| format!("failed to run rex do {action}: {e}"))?;
        if !out.status.success() {
            let err = String::from_utf8_lossy(&out.stderr);
            return Err(format!("rex do {action} failed: {}", err.trim()));
        }
        Ok(())
    }
}

use serde::Deserialize;
use serde_json::{json, Value};
use std::collections::HashSet;
use std::env;
use std::path::PathBuf;
use std::process::Command;

#[derive(Debug, Clone, PartialEq)]
pub struct WindowPane {
    pub block_id: String,
    /// Normalized `[x, y, w, h]` inside the window (`0.0..=1.0`).
    pub rect: [f64; 4],
}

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
        self.read_format(block_id, &req, follow_blobs)
    }

    /// Capture the live screen, excluding scrollback even in a long-running pane.
    pub fn block_format_active(&self, block_id: &str, format: &str) -> Result<String, String> {
        self.read_format(block_id, &active_format_request(format), true)
    }

    fn read_format(
        &self,
        block_id: &str,
        req: &Value,
        follow_blobs: bool,
    ) -> Result<String, String> {
        let v = self.block_call(block_id, "format", req)?;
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

    pub fn block_paste(&self, block_id: &str, data: &str) -> Result<(), String> {
        let modes = if data.contains(['\r', '\n']) {
            Some(self.block_call(block_id, "modes", &json!({}))?)
        } else {
            None
        };
        let payload = paste_payload(data, modes.as_ref())?;
        self.block_call(block_id, "input", &payload)?;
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

    /// Returns all terminal panes (with normalized `[x, y, w, h]` layout rects) in the
    /// layer containing `self.block`, with `self.block` first.
    pub fn active_window_terminal_panes(&self) -> Result<Vec<WindowPane>, String> {
        let v = self.api_call("session.view", &json!({}))?;
        Ok(extract_layer_panes(&v, &self.block))
    }

    /// Returns all terminal block IDs in the layer containing `self.block`, with `self.block` first.
    pub fn active_window_terminal_blocks(&self) -> Result<Vec<String>, String> {
        Ok(self
            .active_window_terminal_panes()?
            .into_iter()
            .map(|p| p.block_id)
            .collect())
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

    /// Returns the sole connected `app` client attached to `self.session`, if unambiguous.
    pub fn sole_session_app_client(&self) -> Option<String> {
        let v = self
            .run_json(&["client", "ls", "-s", &self.session, "--json"])
            .ok()?;
        extract_sole_app_client(&v)
    }

    /// Runs a Rex Lua action via `rex do <action> --args <json>` (optionally targeting
    /// another server with `-S` and/or a specific client with `-C`).
    pub fn run_action(
        &self,
        server: Option<&str>,
        client: Option<&str>,
        action: &str,
        args: &Value,
    ) -> Result<(), String> {
        let cli_args = build_run_action_args(server, client, &self.session, action, args);
        let out = Command::new(&self.bin)
            .args(&cli_args)
            .output()
            .map_err(|e| format!("failed to run rex do {action}: {e}"))?;
        if !out.status.success() {
            let err = String::from_utf8_lossy(&out.stderr);
            return Err(format!("rex do {action} failed: {}", err.trim()));
        }
        Ok(())
    }
}

fn build_run_action_args(
    server: Option<&str>,
    client: Option<&str>,
    session: &str,
    action: &str,
    args: &Value,
) -> Vec<String> {
    let mut out = Vec::with_capacity(10);
    if let Some(s) = server.filter(|s| !s.is_empty()) {
        out.push("-S".to_string());
        out.push(s.to_string());
    }
    if let Some(c) = client.filter(|c| !c.is_empty()) {
        out.push("-C".to_string());
        out.push(c.to_string());
    }
    out.push("do".to_string());
    out.push("-s".to_string());
    out.push(session.to_string());
    out.push(action.to_string());
    out.push("--args".to_string());
    out.push(args.to_string());
    out
}

fn active_format_request(format: &str) -> Value {
    json!({
        "format": format,
        "unwrap": true,
        "max_bytes": 131_072,
        "area": { "from": { "tag": "active", "x": 0, "y": 0 } },
    })
}

fn paste_payload(data: &str, modes: Option<&Value>) -> Result<Value, String> {
    // Without bracketed paste, Rex converts each newline into an Enter key.
    let bracketed = modes
        .and_then(|value| value.get("modes")?.as_array())
        .is_some_and(|modes| {
            modes
                .iter()
                .any(|mode| mode["name"] == "bracketed_paste" && mode["set"] == true)
        });
    if data.contains(['\r', '\n']) && !bracketed {
        return Err("multiline insert requires bracketed paste; use Copy instead".into());
    }
    Ok(json!({ "parts": [{ "paste": data }] }))
}

fn extract_sole_app_client(v: &Value) -> Option<String> {
    let clients = v.get("clients")?.as_array()?;
    let mut app_ids = clients.iter().filter_map(|c| {
        let state = c.get("connection_state").and_then(|s| s.as_str());
        if matches!(state, Some(s) if s != "connected") {
            return None;
        }
        let kind = c.pointer("/info/kind").and_then(|k| k.as_str())?;
        if kind != "app" {
            return None;
        }
        c.get("client_id")
            .and_then(|id| id.as_str())
            .filter(|id| !id.is_empty())
            .map(str::to_string)
    });
    let first = app_ids.next()?;
    if app_ids.next().is_some() {
        return None;
    }
    Some(first)
}

fn parse_rect(v: &Value) -> Option<[f64; 4]> {
    let arr = v.as_array()?;
    if arr.len() < 4 {
        return None;
    }
    Some([
        arr[0].as_f64()?,
        arr[1].as_f64()?,
        arr[2].as_f64()?,
        arr[3].as_f64()?,
    ])
}

fn collect_layout_panes(node: &Value, term_ids: &HashSet<&str>, out: &mut Vec<WindowPane>) {
    if let Some(bid) = node.get("block_id").and_then(|x| x.as_str()) {
        if term_ids.contains(bid) {
            let rect = node
                .get("rect")
                .and_then(parse_rect)
                .unwrap_or([0.0, 0.0, 1.0, 1.0]);
            if !out.iter().any(|p| p.block_id == bid) {
                out.push(WindowPane {
                    block_id: bid.to_string(),
                    rect,
                });
            }
        }
        return;
    }
    if let Some(split) = node.get("split") {
        if let Some(before) = split.get("before") {
            collect_layout_panes(before, term_ids, out);
        }
        if let Some(after) = split.get("after") {
            collect_layout_panes(after, term_ids, out);
        }
    }
}

fn extract_layer_panes(view: &Value, source_block: &str) -> Vec<WindowPane> {
    if let Some(windows) = view.get("windows").and_then(|x| x.as_array()) {
        for w in windows {
            if let Some(layers) = w.get("layers").and_then(|x| x.as_array()) {
                for layer in layers {
                    let Some(blocks) = layer.get("blocks").and_then(|x| x.as_array()) else {
                        continue;
                    };
                    let mut term_ids: HashSet<&str> = HashSet::new();
                    let mut contains_source = false;
                    for b in blocks {
                        let Some(id) = b.get("block_id").and_then(|x| x.as_str()) else {
                            continue;
                        };
                        if id == source_block {
                            contains_source = true;
                        }
                        if b.get("creator_name").and_then(|x| x.as_str())
                            == Some("com.superlogical.terminal")
                        {
                            term_ids.insert(id);
                        }
                    }
                    if !contains_source {
                        continue;
                    }
                    let mut panes = Vec::new();
                    if let Some(layout) = layer.get("layout") {
                        collect_layout_panes(layout, &term_ids, &mut panes);
                    }
                    if let Some(pos) = panes.iter().position(|p| p.block_id == source_block) {
                        panes.swap(0, pos);
                    }
                    if !panes.is_empty() {
                        return panes;
                    }
                }
            }
        }
    }
    vec![WindowPane {
        block_id: source_block.to_string(),
        rect: [0.0, 0.0, 1.0, 1.0],
    }]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn live_format_range_starts_at_the_active_screen_not_history() {
        let request = active_format_request("text");
        assert_eq!(
            request["area"],
            json!({"from": {"tag": "active", "x": 0, "y": 0}})
        );
        assert_eq!(request["unwrap"], true);
    }

    #[test]
    fn pastes_without_a_submit_key_and_guards_multiline_input() {
        assert_eq!(
            paste_payload("one", None).unwrap(),
            json!({"parts": [{"paste": "one"}]})
        );
        assert!(paste_payload("one\rtwo", None).is_err());
        let mut modes = json!({"modes": [{"name": "bracketed_paste", "set": false}]});
        assert!(paste_payload("one\ntwo", Some(&modes)).is_err());
        modes["modes"][0]["set"] = json!(true);
        assert_eq!(
            paste_payload("one\ntwo", Some(&modes)).unwrap(),
            json!({"parts": [{"paste": "one\ntwo"}]})
        );
    }

    #[test]
    fn extracts_split_terminal_panes_and_ignores_overlay_layer() {
        let view = json!({
            "windows": [{
                "window_id": "w1",
                "layers": [
                    {
                        "layout": {
                            "rect": [0.0, 0.0, 1.0, 1.0],
                            "split": {
                                "direction": "horizontal",
                                "before": { "rect": [0.0, 0.0, 0.5, 1.0], "block_id": "b1" },
                                "after": { "rect": [0.5, 0.0, 0.5, 1.0], "block_id": "b2" }
                            }
                        },
                        "blocks": [
                            { "block_id": "b1", "creator_name": "com.superlogical.terminal" },
                            { "block_id": "b2", "creator_name": "com.superlogical.terminal" }
                        ]
                    },
                    {
                        "layout": { "rect": [0.0, 0.0, 1.0, 1.0], "block_id": "overlay" },
                        "blocks": [
                            { "block_id": "overlay", "creator_name": "com.superlogical.terminal" }
                        ]
                    }
                ]
            }]
        });
        let panes = extract_layer_panes(&view, "b2");
        assert_eq!(panes.len(), 2);
        assert_eq!(panes[0].block_id, "b2");
        assert_eq!(panes[0].rect, [0.5, 0.0, 0.5, 1.0]);
        assert_eq!(panes[1].block_id, "b1");
        assert_eq!(panes[1].rect, [0.0, 0.0, 0.5, 1.0]);
    }

    #[test]
    fn builds_run_action_args_with_optional_server_and_client() {
        let payload = json!({ "row": 2, "col": 3 });
        assert_eq!(
            build_run_action_args(None, None, "s1", "grapple_copy_mode_jump", &payload),
            vec![
                "do",
                "-s",
                "s1",
                "grapple_copy_mode_jump",
                "--args",
                &payload.to_string(),
            ]
        );
        assert_eq!(
            build_run_action_args(
                None,
                Some("client:abc"),
                "s1",
                "grapple_copy_mode_jump",
                &payload
            ),
            vec![
                "-C",
                "client:abc",
                "do",
                "-s",
                "s1",
                "grapple_copy_mode_jump",
                "--args",
                &payload.to_string(),
            ]
        );
        assert_eq!(
            build_run_action_args(
                Some("https://viewer.ts.net"),
                None,
                "s1",
                "grapple_open_url",
                &payload
            ),
            vec![
                "-S",
                "https://viewer.ts.net",
                "do",
                "-s",
                "s1",
                "grapple_open_url",
                "--args",
                &payload.to_string(),
            ]
        );
        assert_eq!(
            build_run_action_args(Some(""), Some(""), "s1", "act", &payload),
            vec!["do", "-s", "s1", "act", "--args", &payload.to_string()]
        );
    }

    #[test]
    fn extracts_sole_connected_app_client() {
        let one_app = json!({
            "clients": [
                {
                    "client_id": "client:cli1",
                    "info": { "kind": "cli" },
                    "connection_state": "connected"
                },
                {
                    "client_id": "client:app1",
                    "info": { "kind": "app" },
                    "connection_state": "connected"
                },
                {
                    "client_id": "client:app2",
                    "info": { "kind": "app" },
                    "connection_state": "disconnected"
                }
            ]
        });
        assert_eq!(
            extract_sole_app_client(&one_app),
            Some("client:app1".to_string())
        );

        let two_apps = json!({
            "clients": [
                {
                    "client_id": "client:app1",
                    "info": { "kind": "app" },
                    "connection_state": "connected"
                },
                {
                    "client_id": "client:app2",
                    "info": { "kind": "app" },
                    "connection_state": "connected"
                }
            ]
        });
        assert_eq!(extract_sole_app_client(&two_apps), None);

        let no_apps = json!({
            "clients": [
                {
                    "client_id": "client:cli1",
                    "info": { "kind": "cli" },
                    "connection_state": "connected"
                }
            ]
        });
        assert_eq!(extract_sole_app_client(&no_apps), None);
    }
}

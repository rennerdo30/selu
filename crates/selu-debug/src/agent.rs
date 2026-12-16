//! Persistent off-screen visual & simulation driver for AI agents.
//!
//! Supports two stdio transports over the exact same 11 tools:
//! - `--mcp`: stdio JSON-RPC 2.0 Model Context Protocol (`initialize`,
//!   `notifications/initialized`, `tools/list`, `tools/call`, `ping`).
//! - `--agent`: newline-delimited JSON request/response protocol.
//!
//! Stdout carries strictly protocol frames; all diagnostics go to stderr.

use crate::game::UiMode;
use eframe::egui::{self, Rect as ERect, Vec2};
use selu_debug::Arg;
use selu_sim::{RegionSnapshot, Snapshot};
use serde_json::{Value, json};
use std::io::{BufRead, Write};
use std::path::{Path, PathBuf};
use std::sync::mpsc::{Receiver, Sender, channel};

/// Stdio transport selected on the CLI.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AgentMode {
    /// Newline-delimited JSON (`selu-studio --agent`).
    JsonLines,
    /// Stdio JSON-RPC 2.0 MCP server (`selu-studio --mcp`).
    Mcp,
}

/// A validated tool invocation passed from the stdin thread to the UI thread.
#[derive(Debug, Clone, PartialEq)]
pub enum AgentRequest {
    Launch(LaunchArgs),
    Slash(SlashArgs),
    Input(InputArgs),
    Fire(FireArgs),
    AdvanceTime { seconds: f64 },
    Eval { code: String },
    Snapshot(SnapshotArgs),
    Screenshot { path: PathBuf, crop_game: bool },
    Logs { clear: bool },
    Reload { advance_seconds: f64 },
    Close,
}

#[derive(Debug, Clone, PartialEq)]
pub struct LaunchArgs {
    pub path: PathBuf,
    pub target: Option<String>,
    pub ui_mode: UiMode,
    pub manifest_dir: Option<PathBuf>,
    pub client_install: Option<PathBuf>,
    pub no_client_assets: bool,
    pub scenario_file: Option<PathBuf>,
    pub build: bool,
    pub advance_seconds: f64,
}

#[derive(Debug, Clone, PartialEq)]
pub struct SlashArgs {
    pub commands: Vec<String>,
    pub advance_seconds: f64,
}

#[derive(Debug, Clone, PartialEq)]
pub enum InputAction {
    Hover,
    Click,
    MouseDown,
    MouseUp,
    Drag,
    Wheel,
    Key,
    TypeText,
}

#[derive(Debug, Clone, PartialEq)]
pub struct InputArgs {
    pub action: InputAction,
    pub frame: Option<String>,
    pub x: Option<f64>,
    pub y: Option<f64>,
    pub offset_x: f64,
    pub offset_y: f64,
    pub to_frame: Option<String>,
    pub to_x: Option<f64>,
    pub to_y: Option<f64>,
    pub dx: Option<f64>,
    pub dy: Option<f64>,
    pub button: String,
    pub delta: f64,
    pub key: Option<String>,
    pub down: Option<bool>,
    pub text: Option<String>,
    pub advance_seconds: f64,
}

#[derive(Debug, Clone, PartialEq)]
pub struct FireArgs {
    pub event: String,
    pub args: Vec<Arg>,
    pub advance_seconds: f64,
}

#[derive(Debug, Clone, PartialEq)]
pub struct SnapshotArgs {
    pub filter: Option<String>,
    pub visible_only: bool,
    pub limit: usize,
}

/// Reply returned from the UI thread back to the stdin/stdout thread.
#[derive(Debug, Clone)]
pub struct AgentReply {
    pub ok: bool,
    pub payload: Value,
    pub error: Option<String>,
}

impl AgentReply {
    pub fn ok(payload: Value) -> Self {
        Self {
            ok: true,
            payload,
            error: None,
        }
    }

    pub fn err(message: impl Into<String>) -> Self {
        let msg = message.into();
        Self {
            ok: false,
            payload: json!({ "ok": false, "error": msg }),
            error: Some(msg),
        }
    }

    pub fn err_with_payload(message: impl Into<String>, payload: Value) -> Self {
        Self {
            ok: false,
            payload,
            error: Some(message.into()),
        }
    }
}

/// Message from stdin reader thread to Studio's UI thread.
pub enum AgentEnvelope {
    Call {
        request: AgentRequest,
        reply: Sender<AgentReply>,
    },
    Shutdown,
}

/// Cursor tracking read offsets for `selu_logs { clear: true }`.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct LogsCursor {
    pub ui_errors: usize,
    pub prints: usize,
    pub logs: usize,
}

impl LogsCursor {
    pub fn reset(&mut self) {
        self.ui_errors = 0;
        self.prints = 0;
        self.logs = 0;
    }

    pub fn slice_and_maybe_clear(
        &mut self,
        ui_errors: &[String],
        prints: &[String],
        logs: &[String],
        clear: bool,
    ) -> (Vec<String>, Vec<String>, Vec<String>) {
        // Clamp cursors in case a session reload shrank the buffers.
        let e_start = self.ui_errors.min(ui_errors.len());
        let p_start = self.prints.min(prints.len());
        let l_start = self.logs.min(logs.len());
        let out = (
            ui_errors[e_start..].to_vec(),
            prints[p_start..].to_vec(),
            logs[l_start..].to_vec(),
        );
        if clear {
            self.ui_errors = ui_errors.len();
            self.prints = prints.len();
            self.logs = logs.len();
        }
        out
    }
}

/// Pixel-space crop rectangle inside a captured window image.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PixelRect {
    pub x: usize,
    pub y: usize,
    pub width: usize,
    pub height: usize,
}

/// Convert Studio's logical egui game rectangle into pixel coordinates inside
/// the captured window screenshot, handling any DPI scale factor cleanly.
pub fn compute_crop_rect(
    game_rect: ERect,
    viewport_size: Vec2,
    img_w: usize,
    img_h: usize,
) -> Option<PixelRect> {
    if img_w == 0 || img_h == 0 || viewport_size.x <= 0.0 || viewport_size.y <= 0.0 {
        return None;
    }
    let sx = img_w as f32 / viewport_size.x;
    let sy = img_h as f32 / viewport_size.y;
    let x0 = (game_rect.min.x * sx).round().clamp(0.0, img_w as f32) as usize;
    let y0 = (game_rect.min.y * sy).round().clamp(0.0, img_h as f32) as usize;
    let x1 = (game_rect.max.x * sx).round().clamp(0.0, img_w as f32) as usize;
    let y1 = (game_rect.max.y * sy).round().clamp(0.0, img_h as f32) as usize;
    if x1 <= x0 || y1 <= y0 {
        return None;
    }
    Some(PixelRect {
        x: x0,
        y: y0,
        width: x1 - x0,
        height: y1 - y0,
    })
}

/// Crop `rgba` (row-major `img_w * img_h * 4`) to `crop` if supplied, then
/// encode as a fast-compressed RGBA8 PNG.
pub fn crop_and_encode_png(
    rgba: &[u8],
    img_w: usize,
    img_h: usize,
    crop: Option<PixelRect>,
) -> Result<(u32, u32, Vec<u8>), String> {
    let expected = img_w
        .checked_mul(img_h)
        .and_then(|n| n.checked_mul(4))
        .ok_or_else(|| "screenshot dimensions overflow".to_string())?;
    if rgba.len() < expected {
        return Err(format!(
            "screenshot buffer truncated: got {} bytes, expected {expected}",
            rgba.len()
        ));
    }
    let (out_w, out_h, cropped_buf): (usize, usize, Vec<u8>) = if let Some(r) = crop {
        if r.x + r.width > img_w || r.y + r.height > img_h || r.width == 0 || r.height == 0 {
            return Err(format!(
                "invalid crop rect ({}, {}, {}x{}) for image {}x{}",
                r.x, r.y, r.width, r.height, img_w, img_h
            ));
        }
        let mut buf = Vec::with_capacity(r.width * r.height * 4);
        let row_stride = img_w * 4;
        for row in r.y..(r.y + r.height) {
            let start = row * row_stride + r.x * 4;
            let end = start + r.width * 4;
            buf.extend_from_slice(&rgba[start..end]);
        }
        (r.width, r.height, buf)
    } else {
        (img_w, img_h, rgba[..expected].to_vec())
    };
    let mut encoded = Vec::with_capacity(cropped_buf.len() / 4);
    let encoder = image::codecs::png::PngEncoder::new_with_quality(
        &mut encoded,
        image::codecs::png::CompressionType::Fast,
        image::codecs::png::FilterType::Sub,
    );
    image::ImageEncoder::write_image(
        encoder,
        &cropped_buf,
        out_w as u32,
        out_h as u32,
        image::ExtendedColorType::Rgba8,
    )
    .map_err(|e| format!("cannot encode PNG: {e}"))?;
    Ok((out_w as u32, out_h as u32, encoded))
}

/// Resolve the live UIParent center `(x, y)` of a named frame/region in `snapshot`.
///
/// Prefers exact case-sensitive visible matches with positive size, then exact
/// case-insensitive visible matches, and produces actionable diagnostics when
/// the frame exists but is hidden or has no layout rect.
pub fn resolve_frame_center(
    snapshot: &Snapshot,
    frame_name: &str,
    offset_x: f64,
    offset_y: f64,
) -> Result<(f64, f64), String> {
    let has_size = |r: &RegionSnapshot| {
        r.rect
            .is_some_and(|rect| rect.width > 0.0 && rect.height > 0.0)
    };
    let exact_visible = snapshot
        .regions
        .iter()
        .find(|r| r.name.as_deref() == Some(frame_name) && r.visible && has_size(r));
    let ci_visible = || {
        snapshot.regions.iter().find(|r| {
            r.name
                .as_deref()
                .is_some_and(|n| n.eq_ignore_ascii_case(frame_name))
                && r.visible
                && has_size(r)
        })
    };
    if let Some(region) = exact_visible.or_else(ci_visible) {
        let rect = region.rect.expect("checked has_size");
        return Ok((
            rect.left + rect.width * 0.5 + offset_x,
            rect.bottom + rect.height * 0.5 + offset_y,
        ));
    }
    if let Some(existing) = snapshot.regions.iter().find(|r| {
        r.name
            .as_deref()
            .is_some_and(|n| n.eq_ignore_ascii_case(frame_name))
    }) {
        if !existing.visible {
            return Err(format!("frame '{frame_name}' exists but is not visible"));
        }
        return Err(format!(
            "frame '{frame_name}' exists but has no resolved positive layout rect"
        ));
    }
    Err(format!("frame '{frame_name}' not found in live snapshot"))
}

/// Filter and serialize snapshot regions for `selu_snapshot`.
pub fn format_snapshot_result(snapshot: &Snapshot, args: &SnapshotArgs) -> Value {
    let needle = args.filter.as_deref().map(str::to_ascii_lowercase);
    let mut matched = Vec::new();
    let mut matched_total = 0usize;
    for r in &snapshot.regions {
        if args.visible_only && !r.visible {
            continue;
        }
        if let Some(ref q) = needle {
            let name_hit = r
                .name
                .as_deref()
                .is_some_and(|n| n.to_ascii_lowercase().contains(q));
            let text_hit = r
                .text
                .as_deref()
                .is_some_and(|t| t.to_ascii_lowercase().contains(q));
            let widget_hit = r.widget.to_ascii_lowercase().contains(q);
            if !name_hit && !text_hit && !widget_hit {
                continue;
            }
        }
        matched_total += 1;
        if matched.len() < args.limit {
            let rect = r.rect.map(|rect| {
                json!({
                    "left": rect.left,
                    "bottom": rect.bottom,
                    "width": rect.width,
                    "height": rect.height,
                })
            });
            let strata = r
                .strata
                .and_then(|s| serde_json::to_value(s).ok())
                .unwrap_or(Value::Null);
            matched.push(json!({
                "id": r.id.index,
                "name": r.name,
                "widget": r.widget,
                "visible": r.visible,
                "rect": rect,
                "text": r.text,
                "strata": strata,
                "level": r.level,
            }));
        }
    }
    json!({
        "ok": true,
        "time": snapshot.time,
        "ui_width": snapshot.ui_width,
        "ui_height": snapshot.ui_height,
        "total_regions": snapshot.regions.len(),
        "matched_regions": matched_total,
        "regions": matched,
    })
}

/// Parse a `ui_mode` string (`"core"`, `"full"`, `"none"`).
pub fn parse_ui_mode(raw: &str) -> Result<UiMode, String> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "core" => Ok(UiMode::Core),
        "full" => Ok(UiMode::Full),
        "none" => Ok(UiMode::None),
        other => Err(format!(
            "invalid ui_mode '{other}': expected 'core', 'full', or 'none'"
        )),
    }
}

pub fn ui_mode_str(mode: UiMode) -> &'static str {
    match mode {
        UiMode::Core => "core",
        UiMode::Full => "full",
        UiMode::None => "none",
    }
}

/// Discover a `manifests/` directory from explicit override, target path,
/// current working directory, executable ancestors, or `SELU_MANIFEST_DIR`.
pub fn discover_manifests(explicit: Option<&Path>, start: &Path) -> Option<PathBuf> {
    if let Some(dir) = explicit {
        return Some(dir.to_path_buf());
    }
    if let Some(found) = crate::editor::complete::find_manifests(start) {
        return Some(found);
    }
    for anchor in [
        std::env::current_dir().ok(),
        std::env::current_exe()
            .ok()
            .and_then(|p| p.parent().map(Path::to_path_buf)),
    ]
    .into_iter()
    .flatten()
    {
        let mut cur = Some(anchor);
        while let Some(d) = cur {
            let candidate = d.join("manifests");
            if candidate.is_dir() {
                return Some(candidate);
            }
            cur = d.parent().map(Path::to_path_buf);
        }
    }
    None
}

/// Locate the sibling `selu` executable next to `selu-studio`, else `"selu"` on `PATH`.
pub fn find_sibling_selu(explicit: Option<&Path>) -> PathBuf {
    if let Some(p) = explicit {
        return p.to_path_buf();
    }
    std::env::current_exe()
        .ok()
        .and_then(|e| {
            e.parent()
                .map(|p| p.join(if cfg!(windows) { "selu.exe" } else { "selu" }))
        })
        .filter(|p| p.is_file())
        .unwrap_or_else(|| PathBuf::from("selu"))
}

fn req_str(obj: &serde_json::Map<String, Value>, key: &str) -> Result<String, String> {
    obj.get(key)
        .and_then(Value::as_str)
        .map(str::to_owned)
        .ok_or_else(|| format!("missing or non-string required parameter '{key}'"))
}

fn opt_str(obj: &serde_json::Map<String, Value>, key: &str) -> Result<Option<String>, String> {
    match obj.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(s)) => Ok(Some(s.clone())),
        Some(_) => Err(format!("parameter '{key}' must be a string")),
    }
}

fn opt_bool(
    obj: &serde_json::Map<String, Value>,
    key: &str,
    default: bool,
) -> Result<bool, String> {
    match obj.get(key) {
        None | Some(Value::Null) => Ok(default),
        Some(Value::Bool(b)) => Ok(*b),
        Some(_) => Err(format!("parameter '{key}' must be a boolean")),
    }
}

fn opt_f64(obj: &serde_json::Map<String, Value>, key: &str) -> Result<Option<f64>, String> {
    match obj.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(v) => v
            .as_f64()
            .filter(|n| n.is_finite())
            .map(Some)
            .ok_or_else(|| format!("parameter '{key}' must be a finite number")),
    }
}

fn opt_usize(
    obj: &serde_json::Map<String, Value>,
    key: &str,
    default: usize,
) -> Result<usize, String> {
    match obj.get(key) {
        None | Some(Value::Null) => Ok(default),
        Some(v) => v
            .as_u64()
            .map(|n| n as usize)
            .ok_or_else(|| format!("parameter '{key}' must be a non-negative integer")),
    }
}

fn parse_arg_value(v: &Value) -> Result<Arg, String> {
    match v {
        Value::Null => Ok(Arg::Nil(())),
        Value::Bool(b) => Ok(Arg::Bool(*b)),
        Value::Number(n) => n
            .as_f64()
            .map(Arg::Number)
            .ok_or_else(|| "event arg number out of f64 range".to_string()),
        Value::String(s) => Ok(Arg::String(s.clone())),
        _ => Err("event args must be string, number, boolean, or null".to_string()),
    }
}

/// Parse a tool name and JSON arguments object into a typed [`AgentRequest`].
pub fn parse_tool_call(tool: &str, arguments: &Value) -> Result<AgentRequest, String> {
    let empty = serde_json::Map::new();
    let obj = match arguments {
        Value::Null => &empty,
        Value::Object(map) => map,
        _ => return Err("arguments must be a JSON object".to_string()),
    };
    match tool {
        "selu_launch" => {
            let path = PathBuf::from(req_str(obj, "path")?);
            let target = opt_str(obj, "target")?;
            let ui_mode = match opt_str(obj, "ui_mode")? {
                Some(raw) => parse_ui_mode(&raw)?,
                None => UiMode::Core,
            };
            let manifest_dir = opt_str(obj, "manifest_dir")?.map(PathBuf::from);
            let client_install = opt_str(obj, "client_install")?.map(PathBuf::from);
            let no_client_assets = opt_bool(obj, "no_client_assets", false)?;
            let scenario_file = opt_str(obj, "scenario_file")?.map(PathBuf::from);
            let build = opt_bool(obj, "build", false)?;
            let advance_seconds = opt_f64(obj, "advance_seconds")?.unwrap_or(0.5);
            if advance_seconds < 0.0 {
                return Err("parameter 'advance_seconds' must be >= 0".to_string());
            }
            Ok(AgentRequest::Launch(LaunchArgs {
                path,
                target,
                ui_mode,
                manifest_dir,
                client_install,
                no_client_assets,
                scenario_file,
                build,
                advance_seconds,
            }))
        }
        "selu_slash" => {
            let commands = match obj.get("commands") {
                Some(Value::Array(arr)) => {
                    let mut list = Vec::with_capacity(arr.len());
                    for item in arr {
                        let s = item.as_str().ok_or_else(|| {
                            "each item in 'commands' must be a string".to_string()
                        })?;
                        list.push(s.to_owned());
                    }
                    if list.is_empty() {
                        return Err("'commands' must not be empty".to_string());
                    }
                    list
                }
                Some(Value::String(single)) => vec![single.clone()],
                _ => {
                    return Err(
                        "missing or invalid required parameter 'commands' (expected string[])"
                            .to_string(),
                    );
                }
            };
            let advance_seconds = opt_f64(obj, "advance_seconds")?.unwrap_or(0.2);
            if advance_seconds < 0.0 {
                return Err("parameter 'advance_seconds' must be >= 0".to_string());
            }
            Ok(AgentRequest::Slash(SlashArgs {
                commands,
                advance_seconds,
            }))
        }
        "selu_input" => {
            let raw_action = req_str(obj, "action")?;
            let action = match raw_action.trim().to_ascii_lowercase().as_str() {
                "hover" => InputAction::Hover,
                "click" => InputAction::Click,
                "mouse_down" => InputAction::MouseDown,
                "mouse_up" => InputAction::MouseUp,
                "drag" => InputAction::Drag,
                "wheel" => InputAction::Wheel,
                "key" => InputAction::Key,
                "type_text" => InputAction::TypeText,
                other => {
                    return Err(format!(
                        "invalid action '{other}': expected hover, click, mouse_down, mouse_up, drag, wheel, key, or type_text"
                    ));
                }
            };
            let frame = opt_str(obj, "frame")?;
            let x = opt_f64(obj, "x")?.or(opt_f64(obj, "from_x")?);
            let y = opt_f64(obj, "y")?.or(opt_f64(obj, "from_y")?);
            let offset_x = opt_f64(obj, "offset_x")?.unwrap_or(0.0);
            let offset_y = opt_f64(obj, "offset_y")?.unwrap_or(0.0);
            let to_frame = opt_str(obj, "to_frame")?;
            let to_x = opt_f64(obj, "to_x")?;
            let to_y = opt_f64(obj, "to_y")?;
            let dx = opt_f64(obj, "dx")?;
            let dy = opt_f64(obj, "dy")?;
            let button = opt_str(obj, "button")?.unwrap_or_else(|| "LeftButton".to_string());
            let delta = opt_f64(obj, "delta")?.unwrap_or(1.0);
            let key = opt_str(obj, "key")?;
            let down = match obj.get("down") {
                None | Some(Value::Null) => None,
                Some(Value::Bool(b)) => Some(*b),
                Some(_) => return Err("parameter 'down' must be a boolean".to_string()),
            };
            let text = opt_str(obj, "text")?;
            let advance_seconds = opt_f64(obj, "advance_seconds")?.unwrap_or(0.05);
            if advance_seconds < 0.0 {
                return Err("parameter 'advance_seconds' must be >= 0".to_string());
            }
            match action {
                InputAction::Hover
                | InputAction::Click
                | InputAction::MouseDown
                | InputAction::MouseUp
                | InputAction::Wheel => {
                    if frame.is_none() && (x.is_none() || y.is_none()) {
                        return Err(format!(
                            "action '{raw_action}' requires either 'frame' or both 'x' and 'y'"
                        ));
                    }
                }
                InputAction::Drag => {
                    if frame.is_none() && (x.is_none() || y.is_none()) {
                        return Err(
                            "action 'drag' requires start target ('frame' or 'x' and 'y')"
                                .to_string(),
                        );
                    }
                    let has_to = to_frame.is_some()
                        || (to_x.is_some() && to_y.is_some())
                        || (dx.is_some() || dy.is_some());
                    if !has_to {
                        return Err(
                            "action 'drag' requires destination ('to_frame', 'to_x'+'to_y', or 'dx'/'dy')"
                                .to_string(),
                        );
                    }
                }
                InputAction::Key => {
                    if key.as_deref().is_none_or(str::is_empty) {
                        return Err("action 'key' requires non-empty parameter 'key'".to_string());
                    }
                }
                InputAction::TypeText => {
                    if text.is_none() {
                        return Err("action 'type_text' requires parameter 'text'".to_string());
                    }
                }
            }
            Ok(AgentRequest::Input(InputArgs {
                action,
                frame,
                x,
                y,
                offset_x,
                offset_y,
                to_frame,
                to_x,
                to_y,
                dx,
                dy,
                button,
                delta,
                key,
                down,
                text,
                advance_seconds,
            }))
        }
        "selu_fire" => {
            let event = req_str(obj, "event")?;
            let args = match obj.get("args") {
                None | Some(Value::Null) => Vec::new(),
                Some(Value::Array(arr)) => arr
                    .iter()
                    .map(parse_arg_value)
                    .collect::<Result<Vec<_>, _>>()?,
                Some(_) => return Err("parameter 'args' must be an array".to_string()),
            };
            let advance_seconds = opt_f64(obj, "advance_seconds")?.unwrap_or(0.0);
            if advance_seconds < 0.0 {
                return Err("parameter 'advance_seconds' must be >= 0".to_string());
            }
            Ok(AgentRequest::Fire(FireArgs {
                event,
                args,
                advance_seconds,
            }))
        }
        "selu_advance_time" => {
            let seconds = opt_f64(obj, "seconds")?
                .ok_or_else(|| "missing or invalid required parameter 'seconds'".to_string())?;
            if seconds < 0.0 {
                return Err("parameter 'seconds' must be >= 0".to_string());
            }
            Ok(AgentRequest::AdvanceTime { seconds })
        }
        "selu_eval" => {
            let code = req_str(obj, "code")?;
            Ok(AgentRequest::Eval { code })
        }
        "selu_snapshot" => {
            let filter = opt_str(obj, "filter")?;
            let visible_only = opt_bool(obj, "visible_only", true)?;
            let limit = opt_usize(obj, "limit", 100)?.min(2000);
            Ok(AgentRequest::Snapshot(SnapshotArgs {
                filter,
                visible_only,
                limit,
            }))
        }
        "selu_screenshot" => {
            let path = PathBuf::from(req_str(obj, "path")?);
            let crop_game = opt_bool(obj, "crop_game", true)?;
            Ok(AgentRequest::Screenshot { path, crop_game })
        }
        "selu_logs" => {
            let clear = opt_bool(obj, "clear", false)?;
            Ok(AgentRequest::Logs { clear })
        }
        "selu_reload" => {
            let advance_seconds = opt_f64(obj, "advance_seconds")?.unwrap_or(0.5);
            if advance_seconds < 0.0 {
                return Err("parameter 'advance_seconds' must be >= 0".to_string());
            }
            Ok(AgentRequest::Reload { advance_seconds })
        }
        "selu_close" => Ok(AgentRequest::Close),
        other => Err(format!("unknown tool '{other}'")),
    }
}

/// Complete MCP `tools/list` payload with JSON Schema `inputSchema` for every tool.
pub fn mcp_tools_list() -> Value {
    json!({
        "tools": [
            {
                "name": "selu_launch",
                "description": "Load or switch a WoW addon (Selu project directory or plain Lua .toc addon directory), choose Blizzard UI mode (core/full/none), log in, and settle the initial snapshot.",
                "inputSchema": {
                    "type": "object",
                    "required": ["path"],
                    "properties": {
                        "path": {
                            "type": "string",
                            "description": "Path to a plain Lua .toc addon folder or a Selu project folder (auto-resolves dist/<Addon>)."
                        },
                        "target": {
                            "type": "string",
                            "description": "Optional WoW product/build target (e.g. 'wowf@1.60.1.70790', 'wow', 'wow_classic_era'). Auto-inferred from compiled manifest, selu.lock, or .toc Interface if omitted."
                        },
                        "ui_mode": {
                            "type": "string",
                            "enum": ["core", "full", "none"],
                            "default": "core",
                            "description": "Blizzard default UI mode to load before the addon."
                        },
                        "manifest_dir": {
                            "type": "string",
                            "description": "Optional manifests directory override (auto-discovered if omitted)."
                        },
                        "client_install": {
                            "type": "string",
                            "description": "Optional WoW client installation root for real textures, fonts, and Blizzard UI."
                        },
                        "no_client_assets": {
                            "type": "boolean",
                            "default": false,
                            "description": "Disable loading client art/fonts/UI assets."
                        },
                        "scenario_file": {
                            "type": "string",
                            "description": "Optional TOML Scenario file to apply before login."
                        },
                        "build": {
                            "type": "boolean",
                            "default": false,
                            "description": "For Selu projects, invoke sibling `selu build` before launching."
                        },
                        "advance_seconds": {
                            "type": "number",
                            "default": 0.5,
                            "minimum": 0,
                            "description": "Simulated game seconds to advance after login to settle layout and timers."
                        }
                    },
                    "additionalProperties": false
                }
            },
            {
                "name": "selu_slash",
                "description": "Execute one or more WoW slash commands in order and settle the simulated clock.",
                "inputSchema": {
                    "type": "object",
                    "required": ["commands"],
                    "properties": {
                        "commands": {
                            "type": "array",
                            "items": { "type": "string" },
                            "minItems": 1,
                            "description": "Slash command lines to execute (e.g. ['/rk'])."
                        },
                        "advance_seconds": {
                            "type": "number",
                            "default": 0.2,
                            "minimum": 0,
                            "description": "Simulated seconds to advance after running the commands."
                        }
                    },
                    "additionalProperties": false
                }
            },
            {
                "name": "selu_input",
                "description": "Drive real UI input in the simulator (hover, click, mouse_down, mouse_up, drag, wheel, key, type_text). Pointer actions accept either UI coordinates (x, y) or a live frame name (`frame`) whose center is resolved automatically.",
                "inputSchema": {
                    "type": "object",
                    "required": ["action"],
                    "properties": {
                        "action": {
                            "type": "string",
                            "enum": ["hover", "click", "mouse_down", "mouse_up", "drag", "wheel", "key", "type_text"],
                            "description": "Input action to perform."
                        },
                        "frame": {
                            "type": "string",
                            "description": "Target frame name in the live snapshot (resolved to its layout center)."
                        },
                        "x": { "type": "number", "description": "UIParent X coordinate (origin bottom-left)." },
                        "y": { "type": "number", "description": "UIParent Y coordinate (origin bottom-left)." },
                        "offset_x": { "type": "number", "default": 0, "description": "Optional X offset added to resolved target." },
                        "offset_y": { "type": "number", "default": 0, "description": "Optional Y offset added to resolved target." },
                        "to_frame": { "type": "string", "description": "Destination frame name for drag." },
                        "to_x": { "type": "number", "description": "Destination UIParent X coordinate for drag." },
                        "to_y": { "type": "number", "description": "Destination UIParent Y coordinate for drag." },
                        "dx": { "type": "number", "description": "Relative X delta for drag when to_x/to_frame omitted." },
                        "dy": { "type": "number", "description": "Relative Y delta for drag when to_y/to_frame omitted." },
                        "button": {
                            "type": "string",
                            "default": "LeftButton",
                            "description": "Mouse button name (LeftButton, RightButton, MiddleButton)."
                        },
                        "delta": {
                            "type": "number",
                            "default": 1.0,
                            "description": "Mouse wheel delta (positive = up, negative = down)."
                        },
                        "key": { "type": "string", "description": "Key name for action='key' (e.g. 'ESCAPE', 'ENTER')." },
                        "down": {
                            "type": "boolean",
                            "description": "For action='key': true=press only, false=release only, omitted=press+release."
                        },
                        "text": { "type": "string", "description": "Text to type for action='type_text'." },
                        "advance_seconds": {
                            "type": "number",
                            "default": 0.05,
                            "minimum": 0,
                            "description": "Simulated seconds to advance after input."
                        }
                    },
                    "additionalProperties": false
                }
            },
            {
                "name": "selu_fire",
                "description": "Fire a WoW event with optional arguments into the live session.",
                "inputSchema": {
                    "type": "object",
                    "required": ["event"],
                    "properties": {
                        "event": { "type": "string", "description": "WoW event name (e.g. 'BAG_UPDATE')." },
                        "args": {
                            "type": "array",
                            "items": { "type": ["string", "number", "boolean", "null"] },
                            "default": [],
                            "description": "Event payload arguments."
                        },
                        "advance_seconds": {
                            "type": "number",
                            "default": 0.0,
                            "minimum": 0,
                            "description": "Optional simulated seconds to advance after firing."
                        }
                    },
                    "additionalProperties": false
                }
            },
            {
                "name": "selu_advance_time",
                "description": "Advance the simulated game clock, running timers and OnUpdate handlers.",
                "inputSchema": {
                    "type": "object",
                    "required": ["seconds"],
                    "properties": {
                        "seconds": {
                            "type": "number",
                            "minimum": 0,
                            "description": "Simulated seconds to advance."
                        }
                    },
                    "additionalProperties": false
                }
            },
            {
                "name": "selu_eval",
                "description": "Evaluate a Lua expression or snippet in the live session and return its JSON-converted result and any printed output.",
                "inputSchema": {
                    "type": "object",
                    "required": ["code"],
                    "properties": {
                        "code": { "type": "string", "description": "Lua expression or statement chunk to run." }
                    },
                    "additionalProperties": false
                }
            },
            {
                "name": "selu_snapshot",
                "description": "Query the live UI frame tree, optionally filtering by name/text/widget substring.",
                "inputSchema": {
                    "type": "object",
                    "properties": {
                        "filter": {
                            "type": "string",
                            "description": "Case-insensitive substring matched against region name, text, or widget type."
                        },
                        "visible_only": {
                            "type": "boolean",
                            "default": true,
                            "description": "Only return visible regions (set false to include hidden frames)."
                        },
                        "limit": {
                            "type": "integer",
                            "default": 100,
                            "minimum": 1,
                            "maximum": 2000,
                            "description": "Maximum number of regions to return."
                        }
                    },
                    "additionalProperties": false
                }
            },
            {
                "name": "selu_screenshot",
                "description": "Capture a GPU-rendered PNG screenshot of the live game preview in the persistent session (works repeatedly after hover, click, slash, or eval).",
                "inputSchema": {
                    "type": "object",
                    "required": ["path"],
                    "properties": {
                        "path": {
                            "type": "string",
                            "description": "Absolute output PNG file path (parent directories are created automatically)."
                        },
                        "crop_game": {
                            "type": "boolean",
                            "default": true,
                            "description": "Crop cleanly to the rendered game preview rectangle without Studio chrome."
                        }
                    },
                    "additionalProperties": false
                }
            },
            {
                "name": "selu_logs",
                "description": "Return accumulated UI errors, print() lines, simulator logs, and missing native call counts (with optional clear to read deltas since the last check).",
                "inputSchema": {
                    "type": "object",
                    "properties": {
                        "clear": {
                            "type": "boolean",
                            "default": false,
                            "description": "Advance read cursors after reading so the next selu_logs call returns only new entries."
                        }
                    },
                    "additionalProperties": false
                }
            },
            {
                "name": "selu_reload",
                "description": "Reload the currently loaded addon (/reload) in a fresh VM generation and settle the initial snapshot.",
                "inputSchema": {
                    "type": "object",
                    "properties": {
                        "advance_seconds": {
                            "type": "number",
                            "default": 0.5,
                            "minimum": 0,
                            "description": "Simulated seconds to advance after reload."
                        }
                    },
                    "additionalProperties": false
                }
            },
            {
                "name": "selu_close",
                "description": "Cleanly close the persistent Studio session and exit.",
                "inputSchema": {
                    "type": "object",
                    "properties": {},
                    "additionalProperties": false
                }
            }
        ]
    })
}

/// Outcome of handling one raw stdin line in `--mcp` or `--agent` mode.
#[derive(Debug)]
pub enum LineAction {
    /// Emit this JSON line immediately without touching the UI thread.
    Immediate(Option<Value>),
    /// Dispatch `request` to the UI thread and format the reply into a JSON line.
    Dispatch {
        request: AgentRequest,
        id: Option<Value>,
        is_close: bool,
    },
}

fn jsonrpc_ok(id: Value, result: Value) -> Value {
    json!({
        "jsonrpc": "2.0",
        "id": id,
        "result": result,
    })
}

fn jsonrpc_err(id: Value, code: i64, message: impl Into<String>) -> Value {
    json!({
        "jsonrpc": "2.0",
        "id": id,
        "error": {
            "code": code,
            "message": message.into(),
        },
    })
}

/// Parse one newline-delimited JSON-RPC 2.0 request for `--mcp` mode.
pub fn parse_mcp_line(line: &str) -> LineAction {
    let parsed: Value = match serde_json::from_str(line) {
        Ok(v) => v,
        Err(e) => {
            return LineAction::Immediate(Some(jsonrpc_err(
                Value::Null,
                -32700,
                format!("parse error: {e}"),
            )));
        }
    };
    let Some(obj) = parsed.as_object() else {
        return LineAction::Immediate(Some(jsonrpc_err(
            Value::Null,
            -32600,
            "invalid request: expected JSON object",
        )));
    };
    let id = obj.get("id").cloned();
    let Some(method) = obj.get("method").and_then(Value::as_str) else {
        // Response or malformed message with no method.
        return LineAction::Immediate(
            id.map(|id| jsonrpc_err(id, -32600, "invalid request: missing string 'method'")),
        );
    };
    let params = obj.get("params").cloned().unwrap_or(Value::Null);

    // JSON-RPC notifications have no `id` and receive no response.
    if id.is_none() && method.starts_with("notifications/") {
        return LineAction::Immediate(None);
    }
    let Some(req_id) = id else {
        return LineAction::Immediate(None);
    };

    match method {
        "initialize" => {
            let protocol_version = params
                .get("protocolVersion")
                .and_then(Value::as_str)
                .unwrap_or("2024-11-05");
            LineAction::Immediate(Some(jsonrpc_ok(
                req_id,
                json!({
                    "protocolVersion": protocol_version,
                    "capabilities": {
                        "tools": {
                            "listChanged": false
                        }
                    },
                    "serverInfo": {
                        "name": "selu-studio",
                        "version": env!("CARGO_PKG_VERSION"),
                    }
                }),
            )))
        }
        "ping" => LineAction::Immediate(Some(jsonrpc_ok(req_id, json!({})))),
        "tools/list" => LineAction::Immediate(Some(jsonrpc_ok(req_id, mcp_tools_list()))),
        "tools/call" => {
            let Some(name) = params.get("name").and_then(Value::as_str) else {
                return LineAction::Immediate(Some(jsonrpc_err(
                    req_id,
                    -32602,
                    "invalid params: tools/call requires string 'name'",
                )));
            };
            let arguments = params
                .get("arguments")
                .cloned()
                .unwrap_or_else(|| json!({}));
            match parse_tool_call(name, &arguments) {
                Ok(request) => {
                    let is_close = matches!(request, AgentRequest::Close);
                    LineAction::Dispatch {
                        request,
                        id: Some(req_id),
                        is_close,
                    }
                }
                Err(msg) => LineAction::Immediate(Some(jsonrpc_err(req_id, -32602, msg))),
            }
        }
        other => LineAction::Immediate(Some(jsonrpc_err(
            req_id,
            -32601,
            format!("method not found: {other}"),
        ))),
    }
}

/// Format an [`AgentReply`] as an MCP `tools/call` JSON-RPC 2.0 response.
pub fn format_mcp_tool_reply(id: Value, reply: &AgentReply) -> Value {
    let text = serde_json::to_string(&reply.payload).unwrap_or_else(|_| "{}".to_string());
    jsonrpc_ok(
        id,
        json!({
            "content": [
                {
                    "type": "text",
                    "text": text,
                }
            ],
            "isError": !reply.ok,
        }),
    )
}

/// Parse one JSON-lines request for `--agent` mode.
///
/// Canonical form: `{"id": 1, "tool": "selu_launch", "arguments": {...}}`.
/// Also accepts `"method"`/`"command"` as alias for `"tool"` and
/// `"params"`/`"args"` as alias for `"arguments"`.
pub fn parse_agent_line(line: &str) -> LineAction {
    let parsed: Value = match serde_json::from_str(line) {
        Ok(v) => v,
        Err(e) => {
            return LineAction::Immediate(Some(json!({
                "id": Value::Null,
                "ok": false,
                "error": format!("parse error: {e}"),
            })));
        }
    };
    let Some(obj) = parsed.as_object() else {
        return LineAction::Immediate(Some(json!({
            "id": Value::Null,
            "ok": false,
            "error": "request must be a JSON object",
        })));
    };
    let id = obj.get("id").cloned().unwrap_or(Value::Null);
    let tool = obj
        .get("tool")
        .or_else(|| obj.get("method"))
        .or_else(|| obj.get("command"))
        .and_then(Value::as_str);
    let Some(tool) = tool else {
        return LineAction::Immediate(Some(json!({
            "id": id,
            "ok": false,
            "error": "missing required string field 'tool'",
        })));
    };
    let arguments = obj
        .get("arguments")
        .or_else(|| obj.get("params"))
        .or_else(|| obj.get("args"))
        .cloned()
        .unwrap_or_else(|| json!({}));
    match parse_tool_call(tool, &arguments) {
        Ok(request) => {
            let is_close = matches!(request, AgentRequest::Close);
            LineAction::Dispatch {
                request,
                id: Some(id),
                is_close,
            }
        }
        Err(msg) => LineAction::Immediate(Some(json!({
            "id": id,
            "ok": false,
            "error": msg,
        }))),
    }
}

/// Format an [`AgentReply`] as a `--agent` JSON-lines response.
pub fn format_agent_reply(id: Value, reply: &AgentReply) -> Value {
    if reply.ok {
        json!({
            "id": id,
            "ok": true,
            "result": reply.payload,
        })
    } else {
        json!({
            "id": id,
            "ok": false,
            "error": reply.error.as_deref().unwrap_or("command failed"),
            "result": reply.payload,
        })
    }
}

/// Spawn the background stdin reader thread that feeds commands to Studio's UI
/// thread and wakes egui immediately on every request and on EOF.
pub fn spawn_stdin_reader(mode: AgentMode, ctx: egui::Context) -> Receiver<AgentEnvelope> {
    let (tx, rx) = channel::<AgentEnvelope>();
    std::thread::Builder::new()
        .name("selu-agent-stdin".into())
        .spawn(move || {
            let stdin = std::io::stdin();
            let stdout = std::io::stdout();
            let mut out = stdout.lock();
            let emit = |out: &mut std::io::StdoutLock<'_>, value: &Value| {
                if let Ok(line) = serde_json::to_string(value) {
                    let _ = writeln!(out, "{line}");
                    let _ = out.flush();
                }
            };
            for line in stdin.lock().lines() {
                let Ok(line) = line else { break };
                let trimmed = line.trim();
                if trimmed.is_empty() {
                    continue;
                }
                let action = match mode {
                    AgentMode::Mcp => parse_mcp_line(trimmed),
                    AgentMode::JsonLines => parse_agent_line(trimmed),
                };
                match action {
                    LineAction::Immediate(Some(resp)) => emit(&mut out, &resp),
                    LineAction::Immediate(None) => {}
                    LineAction::Dispatch {
                        request,
                        id,
                        is_close,
                    } => {
                        let (reply_tx, reply_rx) = channel::<AgentReply>();
                        if tx
                            .send(AgentEnvelope::Call {
                                request,
                                reply: reply_tx,
                            })
                            .is_err()
                        {
                            break;
                        }
                        ctx.request_repaint();
                        let reply = reply_rx.recv().unwrap_or_else(|_| {
                            AgentReply::err("Studio window closed before completing request")
                        });
                        let resp_id = id.unwrap_or(Value::Null);
                        let resp = match mode {
                            AgentMode::Mcp => format_mcp_tool_reply(resp_id, &reply),
                            AgentMode::JsonLines => format_agent_reply(resp_id, &reply),
                        };
                        emit(&mut out, &resp);
                        if is_close {
                            break;
                        }
                    }
                }
            }
            let _ = tx.send(AgentEnvelope::Shutdown);
            ctx.request_repaint();
        })
        .expect("spawn agent stdin thread");
    rx
}

#[cfg(test)]
mod tests {
    use super::*;
    use selu_sim::core::VisualStyle;
    use selu_sim::{Generation, Rect, RegionId, Strata};

    fn sample_region(
        index: u32,
        name: Option<&str>,
        widget: &str,
        visible: bool,
        rect: Option<Rect>,
        text: Option<&str>,
    ) -> RegionSnapshot {
        RegionSnapshot {
            id: RegionId {
                index,
                generation: 0,
            },
            parent: None,
            widget: widget.into(),
            name: name.map(str::to_owned),
            rect,
            size: rect.map(|r| (r.width, r.height)),
            shown: visible,
            visible,
            strata: Some(Strata::Medium),
            level: Some(8),
            layer: None,
            alpha: 1.0,
            visual: VisualStyle::default(),
            clip: None,
            texture: None,
            text: text.map(str::to_owned),
            text_layout: None,
            scripts: vec![],
            created_at: None,
        }
    }

    fn sample_snapshot() -> Snapshot {
        Snapshot {
            generation: Generation(0),
            time: 1.5,
            ui_width: 1920.0,
            ui_height: 1080.0,
            regions: vec![
                sample_region(
                    1,
                    Some("MinimapTestButton"),
                    "Button",
                    true,
                    Some(Rect {
                        left: 1700.0,
                        bottom: 900.0,
                        width: 32.0,
                        height: 32.0,
                    }),
                    None,
                ),
                sample_region(
                    2,
                    Some("HiddenPanel"),
                    "Frame",
                    false,
                    Some(Rect {
                        left: 100.0,
                        bottom: 100.0,
                        width: 200.0,
                        height: 120.0,
                    }),
                    Some("Secret"),
                ),
                sample_region(
                    3,
                    Some("UnplacedFrame"),
                    "Frame",
                    true,
                    None,
                    Some("Hello World"),
                ),
            ],
        }
    }

    #[test]
    fn mcp_initialize_ping_notifications_and_tools_list() {
        let init = parse_mcp_line(
            r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-03-26","clientInfo":{"name":"test"}}}"#,
        );
        let LineAction::Immediate(Some(resp)) = init else {
            panic!("expected immediate initialize response");
        };
        assert_eq!(resp["jsonrpc"], "2.0");
        assert_eq!(resp["id"], 1);
        assert_eq!(resp["result"]["protocolVersion"], "2025-03-26");
        assert_eq!(resp["result"]["serverInfo"]["name"], "selu-studio");

        let notif =
            parse_mcp_line(r#"{"jsonrpc":"2.0","method":"notifications/initialized","params":{}}"#);
        assert!(matches!(notif, LineAction::Immediate(None)));

        let ping = parse_mcp_line(r#"{"jsonrpc":"2.0","id":"p1","method":"ping"}"#);
        let LineAction::Immediate(Some(ping_resp)) = ping else {
            panic!("expected ping response");
        };
        assert_eq!(ping_resp["id"], "p1");
        assert_eq!(ping_resp["result"], json!({}));

        let list = parse_mcp_line(r#"{"jsonrpc":"2.0","id":2,"method":"tools/list"}"#);
        let LineAction::Immediate(Some(list_resp)) = list else {
            panic!("expected tools/list response");
        };
        let tools = list_resp["result"]["tools"]
            .as_array()
            .expect("tools array");
        let names: Vec<&str> = tools
            .iter()
            .map(|t| t["name"].as_str().expect("tool name"))
            .collect();
        for expected in [
            "selu_launch",
            "selu_slash",
            "selu_input",
            "selu_fire",
            "selu_advance_time",
            "selu_eval",
            "selu_snapshot",
            "selu_screenshot",
            "selu_logs",
            "selu_reload",
            "selu_close",
        ] {
            assert!(names.contains(&expected), "missing tool {expected}");
        }
        assert_eq!(tools.len(), 11);
        for tool in tools {
            assert_eq!(tool["inputSchema"]["type"], "object", "{tool}");
            assert!(tool["description"].as_str().is_some_and(|s| !s.is_empty()));
        }
    }

    #[test]
    fn mcp_tools_call_and_error_codes() {
        let bad_json = parse_mcp_line("{not json");
        let LineAction::Immediate(Some(err)) = bad_json else {
            panic!("expected parse error");
        };
        assert_eq!(err["error"]["code"], -32700);

        let unknown_method =
            parse_mcp_line(r#"{"jsonrpc":"2.0","id":3,"method":"resources/list"}"#);
        let LineAction::Immediate(Some(err)) = unknown_method else {
            panic!("expected method not found");
        };
        assert_eq!(err["error"]["code"], -32601);

        let bad_params = parse_mcp_line(
            r#"{"jsonrpc":"2.0","id":4,"method":"tools/call","params":{"name":"selu_input","arguments":{"action":"hover"}}}"#,
        );
        let LineAction::Immediate(Some(err)) = bad_params else {
            panic!("expected invalid params");
        };
        assert_eq!(err["error"]["code"], -32602);

        let valid = parse_mcp_line(
            r#"{"jsonrpc":"2.0","id":5,"method":"tools/call","params":{"name":"selu_input","arguments":{"action":"hover","frame":"MinimapTestButton"}}}"#,
        );
        match valid {
            LineAction::Dispatch {
                request: AgentRequest::Input(args),
                id,
                is_close,
            } => {
                assert_eq!(id, Some(json!(5)));
                assert!(!is_close);
                assert_eq!(args.action, InputAction::Hover);
                assert_eq!(args.frame.as_deref(), Some("MinimapTestButton"));
            }
            other => panic!("unexpected action: {other:?}"),
        }
    }

    #[test]
    fn agent_json_lines_parsing_and_formatting() {
        let parsed = parse_agent_line(
            r#"{"id":"req-1","tool":"selu_slash","arguments":{"commands":["/rk"],"advance_seconds":0.25}}"#,
        );
        match parsed {
            LineAction::Dispatch {
                request: AgentRequest::Slash(args),
                id,
                ..
            } => {
                assert_eq!(id, Some(json!("req-1")));
                assert_eq!(args.commands, vec!["/rk"]);
                assert!((args.advance_seconds - 0.25).abs() < 1e-9);
            }
            other => panic!("unexpected: {other:?}"),
        }

        // Alias support (`command` + `args`).
        let alias = parse_agent_line(r#"{"command":"selu_logs","args":{"clear":true}}"#);
        assert!(matches!(
            alias,
            LineAction::Dispatch {
                request: AgentRequest::Logs { clear: true },
                ..
            }
        ));

        let ok_line = format_agent_reply(json!(7), &AgentReply::ok(json!({ "ok": true })));
        assert_eq!(ok_line["id"], 7);
        assert_eq!(ok_line["ok"], true);

        let mcp_line = format_mcp_tool_reply(json!(8), &AgentReply::ok(json!({ "ok": true })));
        assert_eq!(mcp_line["result"]["isError"], false);
        assert_eq!(mcp_line["result"]["content"][0]["type"], "text");
    }

    #[test]
    fn frame_name_center_resolution_handles_visible_hidden_and_offsets() {
        let snap = sample_snapshot();
        let center = resolve_frame_center(&snap, "MinimapTestButton", 0.0, 0.0).unwrap();
        assert_eq!(center, (1716.0, 916.0));

        // Case-insensitive match + offset.
        let offset = resolve_frame_center(&snap, "minimaptestbutton", -4.0, 2.5).unwrap();
        assert_eq!(offset, (1712.0, 918.5));

        let hidden_err = resolve_frame_center(&snap, "HiddenPanel", 0.0, 0.0).unwrap_err();
        assert!(hidden_err.contains("not visible"), "{hidden_err}");

        let no_rect_err = resolve_frame_center(&snap, "UnplacedFrame", 0.0, 0.0).unwrap_err();
        assert!(no_rect_err.contains("layout rect"), "{no_rect_err}");

        let missing_err = resolve_frame_center(&snap, "DoesNotExist", 0.0, 0.0).unwrap_err();
        assert!(missing_err.contains("not found"), "{missing_err}");
    }

    #[test]
    fn snapshot_filtering_honors_visibility_filter_and_limit() {
        let snap = sample_snapshot();
        let vis = format_snapshot_result(
            &snap,
            &SnapshotArgs {
                filter: None,
                visible_only: true,
                limit: 100,
            },
        );
        assert_eq!(vis["total_regions"], 3);
        assert_eq!(vis["matched_regions"], 2);
        assert_eq!(vis["regions"].as_array().unwrap().len(), 2);

        let all_secret = format_snapshot_result(
            &snap,
            &SnapshotArgs {
                filter: Some("secret".into()),
                visible_only: false,
                limit: 100,
            },
        );
        assert_eq!(all_secret["matched_regions"], 1);
        assert_eq!(all_secret["regions"][0]["name"], "HiddenPanel");
        assert_eq!(all_secret["regions"][0]["strata"], "MEDIUM");
        assert_eq!(all_secret["regions"][0]["level"], 8);
    }

    #[test]
    fn game_rect_cropping_and_png_roundtrip() {
        // 4x4 synthetic RGBA image where the inner 2x2 rect (1..3, 1..3) is pure green
        // and the outer border is pure red.
        let mut rgba = vec![0u8; 4 * 4 * 4];
        for y in 0..4 {
            for x in 0..4 {
                let idx = (y * 4 + x) * 4;
                let inside = (1..3).contains(&x) && (1..3).contains(&y);
                rgba[idx] = if inside { 0 } else { 255 };
                rgba[idx + 1] = if inside { 255 } else { 0 };
                rgba[idx + 2] = 0;
                rgba[idx + 3] = 255;
            }
        }
        // Logical viewport 2.0x2.0 at 2.0 DPI scale -> 4x4 physical image.
        let crop = compute_crop_rect(
            ERect::from_min_max(egui::pos2(0.5, 0.5), egui::pos2(1.5, 1.5)),
            Vec2::new(2.0, 2.0),
            4,
            4,
        )
        .expect("crop rect");
        assert_eq!(
            crop,
            PixelRect {
                x: 1,
                y: 1,
                width: 2,
                height: 2,
            }
        );
        let (w, h, png) = crop_and_encode_png(&rgba, 4, 4, Some(crop)).unwrap();
        assert_eq!((w, h), (2, 2));
        let decoded = image::load_from_memory(&png).unwrap().to_rgba8();
        assert_eq!(decoded.dimensions(), (2, 2));
        for px in decoded.pixels() {
            assert_eq!(px.0, [0, 255, 0, 255]);
        }
    }

    #[test]
    fn logs_cursor_tracks_deltas_when_cleared() {
        let mut cursor = LogsCursor::default();
        let errors = vec!["e1".into()];
        let prints = vec!["p1".into(), "p2".into()];
        let logs = vec!["l1".into()];

        // Peek without clearing.
        let (e, p, l) = cursor.slice_and_maybe_clear(&errors, &prints, &logs, false);
        assert_eq!((e.len(), p.len(), l.len()), (1, 2, 1));
        assert_eq!(cursor, LogsCursor::default());

        // Read and clear.
        let (e, p, l) = cursor.slice_and_maybe_clear(&errors, &prints, &logs, true);
        assert_eq!((e.len(), p.len(), l.len()), (1, 2, 1));

        // Subsequent read with new entries returns only delta.
        let errors2 = vec!["e1".into(), "e2".into()];
        let (e, p, l) = cursor.slice_and_maybe_clear(&errors2, &prints, &logs, false);
        assert_eq!(e, vec!["e2".to_string()]);
        assert!(p.is_empty());
        assert!(l.is_empty());
    }
}

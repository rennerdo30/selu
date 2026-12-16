//! Unified `selu sim` runner for both Selu projects and plain Lua `.toc` addons.

use crate::{RunOptions, TestUi};
use mlua::Value;
use selu_manifest::{Manifest, TargetSpec};
use selu_sim::{Session, SessionConfig};
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

#[derive(Debug, Clone)]
pub struct SimOptions {
    pub path: PathBuf,
    pub build: bool,
    pub target: Option<String>,
    pub manifest_dir: Option<PathBuf>,
    pub ui: TestUi,
    pub client_install: Option<PathBuf>,
    pub no_client_assets: bool,
    pub scenario: Option<PathBuf>,
    pub slash: Vec<String>,
    pub eval: Option<String>,
    pub advance: f64,
    pub post_slash_advance: Option<f64>,
    pub screenshot: Option<PathBuf>,
    pub assert_clean: bool,
    pub json: bool,
    pub studio_exe: Option<PathBuf>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MissingNative {
    pub name: String,
    pub count: u64,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct RegionSummary {
    pub total: usize,
    pub visible: usize,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SimReport {
    pub ok: bool,
    pub addon: String,
    pub kind: String,
    pub target: Option<String>,
    pub ui_mode: String,
    pub load_errors: Vec<String>,
    pub startup_errors: Vec<String>,
    pub ui_errors: Vec<String>,
    pub prints: Vec<String>,
    pub logs: Vec<String>,
    pub eval_result: Option<serde_json::Value>,
    pub missing_natives: Vec<MissingNative>,
    pub regions: RegionSummary,
    pub screenshot: Option<String>,
}

impl SimReport {
    pub fn to_json(&self) -> String {
        serde_json::to_string_pretty(self).expect("sim reports always serialize")
    }

    pub fn to_human(&self) -> String {
        let mut out = String::new();
        let status = if self.ok { "OK" } else { "FAILED" };
        let target = self.target.as_deref().unwrap_or("none");
        out.push_str(&format!(
            "sim {} ({}, target={}, ui={}): {status}\n",
            self.addon, self.kind, target, self.ui_mode
        ));
        out.push_str(&format!(
            "  regions: {}/{} visible | prints: {} | errors: {} load, {} startup, {} ui\n",
            self.regions.visible,
            self.regions.total,
            self.prints.len(),
            self.load_errors.len(),
            self.startup_errors.len(),
            self.ui_errors.len()
        ));
        if let Some(val) = &self.eval_result {
            out.push_str(&format!("  eval: {val}\n"));
        }
        if let Some(shot) = &self.screenshot {
            out.push_str(&format!("  screenshot: {shot}\n"));
        }
        for line in &self.prints {
            out.push_str(&format!("  print: {line}\n"));
        }
        for err in &self.load_errors {
            out.push_str(&format!("  load error: {err}\n"));
        }
        for err in &self.startup_errors {
            out.push_str(&format!("  startup error: {err}\n"));
        }
        for err in &self.ui_errors {
            if !self.startup_errors.contains(err) {
                out.push_str(&format!("  ui error: {err}\n"));
            }
        }
        for native in self.missing_natives.iter().take(10) {
            out.push_str(&format!(
                "  missing native: {} ({} calls)\n",
                native.name, native.count
            ));
        }
        out
    }
}

fn ui_mode_str(ui: TestUi) -> &'static str {
    match ui {
        TestUi::Core => "core",
        TestUi::Full => "full",
        TestUi::None => "none",
    }
}

fn empty_report(addon: String, kind: &str, target: Option<String>, ui: TestUi) -> SimReport {
    SimReport {
        ok: false,
        addon,
        kind: kind.to_string(),
        target,
        ui_mode: ui_mode_str(ui).to_string(),
        load_errors: Vec::new(),
        startup_errors: Vec::new(),
        ui_errors: Vec::new(),
        prints: Vec::new(),
        logs: Vec::new(),
        eval_result: None,
        missing_natives: Vec::new(),
        regions: RegionSummary::default(),
        screenshot: None,
    }
}

fn has_toc_file(dir: &Path) -> bool {
    std::fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .any(|e| {
            e.path().is_file()
                && e.path()
                    .extension()
                    .is_some_and(|ext| ext.eq_ignore_ascii_case("toc"))
        })
}

fn built_addon_dir(project_dir: &Path, target: Option<&str>) -> Result<PathBuf, String> {
    let dist = project_dir.join("dist");
    let mut found: Vec<PathBuf> = std::fs::read_dir(&dist)
        .map_err(|_| {
            format!(
                "no built addon folder under {}; run `selu build` first or pass `--build`",
                dist.display()
            )
        })?
        .filter_map(Result::ok)
        .map(|e| e.path())
        .filter(|p| {
            p.file_name()
                .and_then(|n| n.to_str())
                .is_some_and(|n| !n.starts_with('.') && p.join(format!("{n}.toc")).is_file())
        })
        .collect();
    found.sort();
    if let Some(flavour) = target
        .and_then(|t| t.split('@').next())
        .map(selu_manifest::product)
        && found.len() > 1
    {
        found.retain(|p| {
            p.file_name()
                .and_then(|n| n.to_str())
                .is_some_and(|n| n.ends_with(&format!("-{flavour}")))
        });
    }
    match found.len() {
        1 => Ok(found.remove(0)),
        0 => Err(format!(
            "no built addon folder under {}; run `selu build` first or pass `--build`",
            dist.display()
        )),
        _ => {
            let names: Vec<_> = found
                .iter()
                .filter_map(|p| p.file_name()?.to_str())
                .collect();
            Err(format!(
                "several built targets under {} ({}); select one with `--target`",
                dist.display(),
                names.join(", ")
            ))
        }
    }
}

fn read_selu_project_meta(project_dir: &Path) -> Result<(String, Vec<String>), String> {
    let text = std::fs::read_to_string(project_dir.join("selu.toml"))
        .map_err(|e| format!("cannot read selu.toml: {e}"))?;
    let val: toml::Value = toml::from_str(&text).map_err(|e| format!("invalid selu.toml: {e}"))?;
    let addon = val
        .get("addon")
        .and_then(|a| a.as_table())
        .ok_or_else(|| "selu.toml is missing [addon]".to_string())?;
    let name = addon
        .get("name")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_string();
    let targets = addon
        .get("targets")
        .and_then(|v| v.as_array())
        .map(|arr| {
            arr.iter()
                .filter_map(|v| v.as_str().map(str::to_string))
                .collect()
        })
        .unwrap_or_default();
    Ok((name, targets))
}

/// Extract `## Interface*:` numbers and TOC file suffixes from all `.toc` files
/// in `addon_dir`.
fn scan_lua_toc_hints(addon_dir: &Path) -> (Vec<u32>, Vec<String>) {
    let mut interfaces = Vec::new();
    let mut suffixes = Vec::new();
    let mut tocs: Vec<PathBuf> = std::fs::read_dir(addon_dir)
        .into_iter()
        .flatten()
        .flatten()
        .map(|e| e.path())
        .filter(|p| {
            p.is_file()
                && p.extension()
                    .is_some_and(|ext| ext.eq_ignore_ascii_case("toc"))
        })
        .collect();
    tocs.sort();
    for path in tocs {
        if let Some(stem) = path.file_stem().and_then(|s| s.to_str())
            && let Some((_, suffix)) = stem.rsplit_once(['_', '-'])
            && !suffix.is_empty()
        {
            suffixes.push(suffix.to_string());
        }
        let Ok(text) = std::fs::read_to_string(&path) else {
            continue;
        };
        for raw_line in text.lines() {
            let line = raw_line.trim().trim_start_matches('\u{feff}');
            let Some(rest) = line.strip_prefix("##") else {
                continue;
            };
            let Some((key, value)) = rest.split_once(':') else {
                continue;
            };
            let key = key.trim();
            if key.eq_ignore_ascii_case("Interface")
                || key
                    .get(..10)
                    .is_some_and(|p| p.eq_ignore_ascii_case("Interface-"))
            {
                for token in value.split(|c: char| c == ',' || c.is_whitespace()) {
                    if let Ok(num) = token.trim().parse::<u32>()
                        && !interfaces.contains(&num)
                    {
                        interfaces.push(num);
                    }
                }
            }
        }
    }
    (interfaces, suffixes)
}

fn infer_lua_manifest(
    addon_dir: &Path,
    manifests: &[Manifest],
    ui_probe: &RunOptions,
) -> Option<Manifest> {
    if manifests.is_empty() {
        return None;
    }
    let (interfaces, suffixes) = scan_lua_toc_hints(addon_dir);
    let has_ui_source = |m: &Manifest| -> bool {
        if ui_probe.ui == TestUi::None {
            return true;
        }
        crate::client_assets::ui_source(ui_probe, &m.target_string())
            .ok()
            .flatten()
            .is_some()
    };
    let is_base = |m: &Manifest| -> bool {
        let p = selu_manifest::product(&m.flavour);
        selu_manifest::base_product(p) == p
    };

    // Tier 1: exact interface match.
    let exact: Vec<&Manifest> = manifests
        .iter()
        .filter(|m| interfaces.contains(&m.interface))
        .collect();
    if !exact.is_empty() {
        return exact
            .into_iter()
            .max_by_key(|m| {
                (
                    !m.fixture,
                    has_ui_source(m),
                    is_base(m),
                    m.interface,
                    m.build,
                )
            })
            .cloned();
    }

    // Tier 2: closest interface within the same major version.
    let same_major: Vec<(&Manifest, u32)> = manifests
        .iter()
        .filter_map(|m| {
            let min_diff = interfaces
                .iter()
                .filter(|&&i| i / 10000 == m.interface / 10000)
                .map(|&i| i.abs_diff(m.interface))
                .min()?;
            Some((m, min_diff))
        })
        .collect();
    if !same_major.is_empty() {
        return same_major
            .into_iter()
            .max_by_key(|(m, diff)| {
                (
                    !m.fixture,
                    has_ui_source(m),
                    is_base(m),
                    std::cmp::Reverse(*diff),
                    m.interface,
                    m.build,
                )
            })
            .map(|(m, _)| m.clone());
    }

    // Tier 3: TOC suffix match via ClientUi table (covers every WoW product).
    if !suffixes.is_empty() {
        let suffix_matches: Vec<&Manifest> = manifests
            .iter()
            .filter(|m| {
                selu_manifest::client_ui_for_target(&m.target_string()).is_some_and(|ui| {
                    ui.toc_suffixes
                        .iter()
                        .any(|s| suffixes.iter().any(|t| t.eq_ignore_ascii_case(s)))
                })
            })
            .collect();
        if !suffix_matches.is_empty() {
            return suffix_matches
                .into_iter()
                .max_by_key(|m| {
                    (
                        !m.fixture,
                        has_ui_source(m),
                        is_base(m),
                        m.interface,
                        m.build,
                    )
                })
                .cloned();
        }
    }

    // Tier 4: no interface or suffix hints matched; pick best available manifest
    // (preferring non-fixture, locally available UI, base product, newest build).
    manifests
        .iter()
        .max_by_key(|m| {
            (
                !m.fixture,
                has_ui_source(m),
                is_base(m),
                m.interface,
                m.build,
            )
        })
        .cloned()
}

fn lua_value_to_json(value: &Value, depth: usize) -> serde_json::Value {
    match value {
        Value::Nil => serde_json::Value::Null,
        Value::Boolean(b) => serde_json::Value::Bool(*b),
        Value::Integer(i) => serde_json::Value::Number((*i).into()),
        Value::Number(n) => serde_json::Number::from_f64(*n)
            .map(serde_json::Value::Number)
            .unwrap_or_else(|| serde_json::Value::String(n.to_string())),
        Value::String(s) => serde_json::Value::String(s.to_string_lossy()),
        Value::Table(t) => {
            if depth >= 16 {
                return serde_json::Value::String("<table: max depth>".to_string());
            }
            let mut int_keys = Vec::new();
            let mut has_non_int = false;
            let mut entries = Vec::new();
            for pair in t.clone().pairs::<Value, Value>() {
                let Ok((k, v)) = pair else { continue };
                match &k {
                    Value::Integer(i) if *i >= 1 => int_keys.push(*i),
                    Value::Number(n) if n.fract() == 0.0 && *n >= 1.0 && *n <= i64::MAX as f64 => {
                        int_keys.push(*n as i64);
                    }
                    _ => has_non_int = true,
                }
                entries.push((k, v));
            }
            int_keys.sort_unstable();
            let is_array = !has_non_int
                && !int_keys.is_empty()
                && int_keys
                    .iter()
                    .enumerate()
                    .all(|(idx, &k)| k == (idx as i64) + 1);
            if is_array {
                let mut arr = Vec::with_capacity(int_keys.len());
                for idx in 1..=int_keys.len() {
                    let v = t.raw_get::<Value>(idx).unwrap_or(Value::Nil);
                    arr.push(lua_value_to_json(&v, depth + 1));
                }
                serde_json::Value::Array(arr)
            } else {
                let mut map = serde_json::Map::new();
                for (k, v) in entries {
                    let key_str = match k {
                        Value::String(s) => s.to_string_lossy(),
                        Value::Integer(i) => i.to_string(),
                        Value::Number(n) => n.to_string(),
                        Value::Boolean(b) => b.to_string(),
                        other => format!("<{}>", other.type_name()),
                    };
                    map.insert(key_str, lua_value_to_json(&v, depth + 1));
                }
                serde_json::Value::Object(map)
            }
        }
        Value::Function(_) => serde_json::Value::String("<function>".to_string()),
        Value::Thread(_) => serde_json::Value::String("<thread>".to_string()),
        Value::UserData(_) | Value::LightUserData(_) => {
            serde_json::Value::String("<userdata>".to_string())
        }
        other => serde_json::Value::String(format!("<{}>", other.type_name())),
    }
}

fn eval_with_result(session: &Session, code: &str) -> Result<serde_json::Value, String> {
    let lua = session.sim().lua();
    let expr = format!("return {code}\n");
    let body = if lua.load(&expr).into_function().is_ok() {
        expr
    } else {
        format!("{code}\n")
    };
    let wrapped = format!(
        "local function __selu_cli_pack(...)\n\
           return {{ n = select('#', ...), ... }}\n\
         end\n\
         __selu_cli_eval_result = __selu_cli_pack((function()\n\
         {body}\
         end)())"
    );
    session.eval(&wrapped).map_err(|e| e.to_string())?;
    let globals = lua.globals();
    let packed = globals
        .raw_get::<Value>("__selu_cli_eval_result")
        .map_err(|e| e.to_string())?;
    let _ = globals.raw_set("__selu_cli_eval_result", Value::Nil);
    let Value::Table(tbl) = packed else {
        return Ok(serde_json::Value::Null);
    };
    let n = tbl.raw_get::<usize>("n").unwrap_or(0);
    if n == 0 {
        Ok(serde_json::Value::Null)
    } else if n == 1 {
        let v = tbl.raw_get::<Value>(1).unwrap_or(Value::Nil);
        Ok(lua_value_to_json(&v, 0))
    } else {
        let mut arr = Vec::with_capacity(n);
        for i in 1..=n {
            let v = tbl.raw_get::<Value>(i).unwrap_or(Value::Nil);
            arr.push(lua_value_to_json(&v, 0));
        }
        Ok(serde_json::Value::Array(arr))
    }
}

fn collect_slash_commands(raw: &[String]) -> Vec<String> {
    raw.iter()
        .flat_map(|item| item.split(';'))
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .collect()
}

struct ScreenshotRequest<'a> {
    studio_exe: &'a Path,
    addon_dir: &'a Path,
    png_path: &'a Path,
    compiled_manifest: Option<&'a Path>,
    manifest_dir: Option<&'a Path>,
    target: Option<&'a str>,
    client_install: Option<&'a Path>,
    no_client_assets: bool,
    scenario: Option<&'a Path>,
    slash_cmds: &'a [String],
}

fn capture_screenshot_via_studio(req: &ScreenshotRequest<'_>) -> Result<String, String> {
    if let Some(parent) = req.png_path.parent()
        && !parent.as_os_str().is_empty()
    {
        std::fs::create_dir_all(parent)
            .map_err(|e| format!("cannot create screenshot directory: {e}"))?;
    }
    if req.png_path.exists() {
        let _ = std::fs::remove_file(req.png_path);
    }

    let mut cmd = std::process::Command::new(req.studio_exe);
    if let Some(m) = req.compiled_manifest {
        cmd.arg("--manifest").arg(m);
    } else if let Some(dir) = req.manifest_dir {
        cmd.arg("--manifest-dir").arg(dir);
    }
    if let Some(t) = req.target {
        cmd.arg("--target").arg(t);
    }
    if req.no_client_assets {
        cmd.arg("--no-client-assets");
    } else if let Some(root) = req.client_install {
        cmd.arg("--client-install").arg(root);
    }
    cmd.arg(req.addon_dir);
    cmd.env("SELU_STUDIO_SCREENSHOT", req.png_path);
    if !req.slash_cmds.is_empty() {
        cmd.env("SELU_STUDIO_SLASH", req.slash_cmds.join(";"));
    }
    if let Some(sc) = req.scenario {
        cmd.env("SELU_STUDIO_SCENARIO_FILE", sc);
    }
    cmd.stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped());

    let mut child = cmd
        .spawn()
        .map_err(|e| format!("cannot start {}: {e}", req.studio_exe.display()))?;
    let mut stdout_pipe = child.stdout.take();
    let mut stderr_pipe = child.stderr.take();
    let out_reader = std::thread::spawn(move || {
        use std::io::Read;
        let mut buf = Vec::new();
        if let Some(mut s) = stdout_pipe.take() {
            let _ = s.read_to_end(&mut buf);
        }
        buf
    });
    let err_reader = std::thread::spawn(move || {
        use std::io::Read;
        let mut buf = Vec::new();
        if let Some(mut s) = stderr_pipe.take() {
            let _ = s.read_to_end(&mut buf);
        }
        buf
    });

    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(120);
    let status = loop {
        match child.try_wait() {
            Ok(Some(st)) => break st,
            Ok(None) if std::time::Instant::now() < deadline => {
                std::thread::sleep(std::time::Duration::from_millis(50));
            }
            Ok(None) => {
                let _ = child.kill();
                let _ = child.wait();
                let _ = out_reader.join();
                let _ = err_reader.join();
                return Err("selu-studio timed out after 120s while capturing screenshot".into());
            }
            Err(e) => {
                let _ = child.kill();
                let _ = child.wait();
                let _ = out_reader.join();
                let _ = err_reader.join();
                return Err(format!("failed waiting on selu-studio: {e}"));
            }
        }
    };
    let _ = out_reader.join();
    let stderr_bytes = err_reader.join().unwrap_or_default();
    if !status.success() {
        let stderr = String::from_utf8_lossy(&stderr_bytes);
        return Err(format!(
            "selu-studio exited with status {:?}: {}",
            status.code(),
            stderr.trim()
        ));
    }
    if !req.png_path.is_file() {
        let stderr = String::from_utf8_lossy(&stderr_bytes);
        return Err(format!(
            "selu-studio exited 0 but did not write {}: {}",
            req.png_path.display(),
            stderr.trim()
        ));
    }
    Ok(req.png_path.to_string_lossy().replace('\\', "/"))
}

pub fn run_sim(options: &SimOptions) -> SimReport {
    let input_path = if options.path.is_file()
        && options
            .path
            .extension()
            .is_some_and(|e| e.eq_ignore_ascii_case("toc"))
    {
        options
            .path
            .parent()
            .map(Path::to_path_buf)
            .unwrap_or_else(|| PathBuf::from("."))
    } else {
        options.path.clone()
    };

    if !input_path.is_dir() {
        let mut r = empty_report(
            input_path
                .file_name()
                .and_then(|n| n.to_str())
                .unwrap_or("")
                .to_string(),
            "lua",
            options.target.clone(),
            options.ui,
        );
        r.load_errors.push(format!(
            "addon path does not exist or is not a directory: {}",
            input_path.display()
        ));
        return r;
    }

    let is_selu = input_path.join("selu.toml").is_file();
    let is_lua = !is_selu && has_toc_file(&input_path);
    if !is_selu && !is_lua {
        let mut r = empty_report(
            input_path
                .file_name()
                .and_then(|n| n.to_str())
                .unwrap_or("")
                .to_string(),
            "lua",
            options.target.clone(),
            options.ui,
        );
        r.load_errors.push(format!(
            "{} is neither a Selu project (no selu.toml) nor a Lua addon folder (no *.toc)",
            input_path.display()
        ));
        return r;
    }

    let kind = if is_selu { "selu" } else { "lua" };
    let ui_probe = RunOptions {
        client_install: options.client_install.clone(),
        no_client_assets: options.no_client_assets,
        manifest_dir: options.manifest_dir.clone(),
        project_dir: input_path.clone(),
        target: options.target.clone(),
        filter: None,
        ui: options.ui,
        jobs: 1,
    };

    let (addon_dir, addon_name, manifest, resolved_target, compiled_manifest_path) = if is_selu {
        let (proj_name, proj_targets) = match read_selu_project_meta(&input_path) {
            Ok(meta) => meta,
            Err(e) => {
                let mut r = empty_report(String::new(), kind, options.target.clone(), options.ui);
                r.load_errors.push(e);
                return r;
            }
        };
        if options.build {
            let build_rep = crate::project::build_report(
                &input_path,
                options.target.as_deref(),
                options.manifest_dir.as_deref(),
            );
            if !build_rep.ok {
                let mut r = empty_report(proj_name, kind, options.target.clone(), options.ui);
                for d in build_rep.diagnostics {
                    if d.severity == "error" {
                        let loc = match (&d.file, d.line) {
                            (Some(f), Some(l)) => format!("{f}:{l}: "),
                            (Some(f), None) => format!("{f}: "),
                            _ => String::new(),
                        };
                        let code = d
                            .code
                            .as_deref()
                            .map(|c| format!("[{c}] "))
                            .unwrap_or_default();
                        r.load_errors.push(format!("{loc}{code}{}", d.message));
                    }
                }
                if r.load_errors.is_empty() {
                    r.load_errors.push("selu build failed".to_string());
                }
                return r;
            }
        }
        let addon_dir = match built_addon_dir(&input_path, options.target.as_deref()) {
            Ok(dir) => dir,
            Err(e) => {
                let mut r = empty_report(proj_name, kind, options.target.clone(), options.ui);
                r.load_errors.push(e);
                return r;
            }
        };
        let compiled_path = selu_manifest::resolution::compiled_manifest_path(&addon_dir);
        let compiled_manifest_file = compiled_path.is_file().then_some(compiled_path);
        let mut manifest: Option<Manifest> = None;
        if compiled_manifest_file.is_some() {
            match selu_manifest::resolution::compiled_manifest_for_target(
                &addon_dir,
                options.target.as_deref(),
            ) {
                Ok(Some(m)) => manifest = Some(m),
                Ok(None) => {}
                Err(e) => {
                    let mut r = empty_report(proj_name, kind, options.target.clone(), options.ui);
                    r.load_errors.push(e.to_string());
                    return r;
                }
            }
        }
        if manifest.is_none() {
            let requested: Vec<String> = match &options.target {
                Some(t) => vec![t.clone()],
                None => proj_targets.clone(),
            };
            if let Ok(mut lock) = selu_manifest::lock::Lock::read(&input_path)
                && !requested.is_empty()
            {
                let discovery = lock.discovery_targets(&requested).ok();
                if let Ok(all) = selu_manifest::resolution::discover(
                    options.manifest_dir.as_deref(),
                    &input_path,
                    discovery.as_deref(),
                ) {
                    match lock.resolve(&requested, &all) {
                        Ok(mut sel) if !sel.is_empty() => manifest = Some(sel.remove(0)),
                        Ok(_) => {}
                        Err(e) => {
                            let mut r =
                                empty_report(proj_name, kind, options.target.clone(), options.ui);
                            r.load_errors.push(e.to_string());
                            return r;
                        }
                    }
                }
            }
        }
        let resolved_target = manifest
            .as_ref()
            .map(Manifest::target_string)
            .or_else(|| options.target.clone())
            .or_else(|| proj_targets.first().cloned());
        let name = if proj_name.is_empty() {
            addon_dir
                .file_name()
                .and_then(|n| n.to_str())
                .unwrap_or("")
                .to_string()
        } else {
            proj_name
        };
        (
            addon_dir,
            name,
            manifest,
            resolved_target,
            compiled_manifest_file,
        )
    } else {
        let canon = std::fs::canonicalize(&input_path).unwrap_or_else(|_| input_path.clone());
        let name = canon
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("")
            .to_string();
        let manifest = if let Some(target_str) = options.target.as_deref() {
            let spec = match TargetSpec::parse(target_str) {
                Ok(s) => s,
                Err(d) => {
                    let mut r = empty_report(name, kind, options.target.clone(), options.ui);
                    r.load_errors.push(d.to_string());
                    return r;
                }
            };
            let flavour = selu_manifest::product(&spec.flavour).to_string();
            let flavours = [flavour];
            match selu_manifest::resolution::discover(
                options.manifest_dir.as_deref(),
                &input_path,
                Some(&flavours),
            ) {
                Ok(all) => match selu_manifest::resolve(&spec, &all) {
                    Ok(m) => Some(m.clone()),
                    Err(d) => {
                        let mut r = empty_report(name, kind, options.target.clone(), options.ui);
                        r.load_errors.push(d.to_string());
                        return r;
                    }
                },
                Err(d) if options.manifest_dir.is_some() => {
                    let mut r = empty_report(name, kind, options.target.clone(), options.ui);
                    r.load_errors.push(d.to_string());
                    return r;
                }
                Err(_) => None,
            }
        } else {
            match selu_manifest::resolution::discover(
                options.manifest_dir.as_deref(),
                &input_path,
                None,
            ) {
                Ok(all) => infer_lua_manifest(&input_path, &all, &ui_probe),
                Err(d) if options.manifest_dir.is_some() => {
                    let mut r = empty_report(name, kind, None, options.ui);
                    r.load_errors.push(d.to_string());
                    return r;
                }
                Err(_) => None,
            }
        };
        let resolved_target = manifest
            .as_ref()
            .map(Manifest::target_string)
            .or_else(|| options.target.clone());
        (input_path.clone(), name, manifest, resolved_target, None)
    };

    let mut report = empty_report(addon_name, kind, resolved_target.clone(), options.ui);
    let mut fatal_error = false;

    let client_install = resolved_target
        .as_deref()
        .and_then(|t| crate::client_assets::resolve(&ui_probe, t));
    let text_install = if client_install.is_some() {
        None
    } else {
        resolved_target
            .as_deref()
            .and_then(|t| crate::client_assets::resolve_text_install(&ui_probe, t))
    };

    let mut session = match Session::new(SessionConfig {
        client_install: client_install.clone(),
        text_install,
        target: resolved_target.clone(),
        manifest,
        ..SessionConfig::default()
    }) {
        Ok(s) => s,
        Err(e) => {
            report.load_errors.push(format!("session init failed: {e}"));
            return report;
        }
    };

    // Load optional Scenario before Blizzard UI / addon login (matching Studio).
    if let Some(scenario_path) = &options.scenario {
        match selu_sim::world::Scenario::load(scenario_path) {
            Ok(state) => {
                if let Err(e) = state.apply(session.sim()) {
                    report
                        .load_errors
                        .push(format!("failed to apply scenario: {e}"));
                    fatal_error = true;
                }
            }
            Err(e) => {
                report.load_errors.push(format!(
                    "cannot load scenario {}: {e}",
                    scenario_path.display()
                ));
                fatal_error = true;
            }
        }
    }

    // Load Blizzard UI if requested and available.
    if !fatal_error && options.ui != TestUi::None {
        if let Some(target_str) = resolved_target.as_deref() {
            match crate::client_assets::ui_source(&ui_probe, target_str) {
                Ok(Some((source, roots))) => {
                    match session.load_blizzard_ui(&source, roots.as_deref(), |_| {}) {
                        Ok(ui_report) => {
                            report.load_errors.extend(ui_report.errors);
                        }
                        Err(e) => {
                            report
                                .load_errors
                                .push(format!("Blizzard UI did not load: {e}"));
                        }
                    }
                }
                Ok(None) => {}
                Err(why) => {
                    if !options.json {
                        eprintln!("selu sim: running without Blizzard's UI: {why}");
                    }
                    report
                        .logs
                        .push(format!("note: running without Blizzard's UI: {why}"));
                }
            }
        } else {
            let note = "running without Blizzard's UI: no target resolved".to_string();
            if !options.json {
                eprintln!("selu sim: {note}");
            }
            report.logs.push(format!("note: {note}"));
        }
    }

    // Load addon folder.
    if !fatal_error {
        match session.load_addon_dir(&addon_dir) {
            Ok(loaded_name) => {
                report.addon = loaded_name;
            }
            Err(e) => {
                report.load_errors.push(e.to_string());
                fatal_error = true;
            }
        }
    }

    // Login + settle.
    if !fatal_error {
        if let Err(e) = session.login() {
            report.startup_errors.push(e.to_string());
            fatal_error = true;
        } else if options.advance > 0.0 {
            session.advance_time(options.advance);
        }
    }

    // Slash commands + post-slash settle.
    let slash_cmds = collect_slash_commands(&options.slash);
    if !fatal_error && !slash_cmds.is_empty() {
        for cmd in &slash_cmds {
            if let Err(e) = session.slash(cmd) {
                report.ui_errors.push(format!("slash `{cmd}` failed: {e}"));
                fatal_error = true;
            }
        }
        let settle = options.post_slash_advance.unwrap_or(0.5);
        if settle > 0.0 {
            session.advance_time(settle);
        }
    }

    // Optional Lua eval.
    if !fatal_error && let Some(code) = options.eval.as_deref() {
        match eval_with_result(&session, code) {
            Ok(val) => report.eval_result = Some(val),
            Err(e) => {
                report.ui_errors.push(format!("eval failed: {e}"));
                fatal_error = true;
            }
        }
    }

    // Collect telemetry.
    report.prints = session.prints();
    report.logs.extend(session.logs());

    let mut seen_startup: BTreeSet<String> = report.startup_errors.iter().cloned().collect();
    for err in session.default_ui_startup_errors() {
        if seen_startup.insert(err.clone()) {
            report.startup_errors.push(err);
        }
    }
    let mut seen_ui: BTreeSet<String> = report.ui_errors.iter().cloned().collect();
    for err in session.ui_errors() {
        if seen_ui.insert(err.clone()) {
            report.ui_errors.push(err);
        }
    }

    report.missing_natives = session
        .missing_natives()
        .into_iter()
        .map(|(name, count)| MissingNative { name, count })
        .collect();

    if let Ok(snap) = session.snapshot() {
        let visible = snap.regions.iter().filter(|r| r.visible).count();
        report.regions = RegionSummary {
            total: snap.regions.len(),
            visible,
        };
    }

    // Optional screenshot via sibling selu-studio.
    if !fatal_error && let Some(png_path) = options.screenshot.as_deref() {
        match options.studio_exe.as_deref() {
            Some(studio_exe) => {
                match capture_screenshot_via_studio(&ScreenshotRequest {
                    studio_exe,
                    addon_dir: &addon_dir,
                    png_path,
                    compiled_manifest: compiled_manifest_path.as_deref(),
                    manifest_dir: options.manifest_dir.as_deref(),
                    target: resolved_target.as_deref(),
                    client_install: options.client_install.as_deref(),
                    no_client_assets: options.no_client_assets,
                    scenario: options.scenario.as_deref(),
                    slash_cmds: &slash_cmds,
                }) {
                    Ok(path_str) => report.screenshot = Some(path_str),
                    Err(e) => {
                        report.load_errors.push(e);
                        fatal_error = true;
                    }
                }
            }
            None => {
                report.load_errors.push(
                    "selu-studio was not found next to selu or on PATH; build it with `cargo build --release -p selu-debug`".into(),
                );
                fatal_error = true;
            }
        }
    }

    let has_any_errors = !report.load_errors.is_empty()
        || !report.startup_errors.is_empty()
        || !report.ui_errors.is_empty();
    report.ok = !fatal_error && (!options.assert_clean || !has_any_errors);
    report
}

//! Selu Studio's engine side (docs/SIMULATOR.md decisions 2, 6 and 17).
//! Owner: package S5 (round 9); the debugger commands are S6 (round 10).
//!
//! Groundwork (round 8): the command/update protocol and the worker thread
//! that owns the [`selu_sim::Session`]. The GUI never touches Lua: it sends
//! [`Command`]s and draws from [`Update`]s. `selu-studio --headless` drives
//! the same worker from JSON lines, which is also how the protocol is
//! tested.

use selu_sim::{Session, SessionConfig, SimValue, Snapshot, TraceRecord};
use serde::{Deserialize, Serialize};
use std::path::PathBuf;
use std::sync::mpsc::{Receiver, Sender, channel};
use std::thread::JoinHandle;

/// An event or command argument, as a front end can write it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum Arg {
    Bool(bool),
    Number(f64),
    String(String),
    Nil(()),
}

/// Front end to worker.
#[allow(clippy::large_enum_variant)]
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "command", rename_all = "snake_case")]
pub enum Command {
    Input {
        events: Vec<PreviewInput>,
    },
    LoadDefaultUi {
        source: PathBuf,
    },
    LoadCoreUi {
        source: PathBuf,
        roots: Vec<String>,
    },
    SeedSaved {
        dir: PathBuf,
        values: std::collections::BTreeMap<String, selu_sim::saved::SavedValue>,
    },
    LoadAddon {
        dir: PathBuf,
    },
    Login,
    Reload,
    Fire {
        event: String,
        #[serde(default)]
        args: Vec<Arg>,
    },
    Slash {
        line: String,
    },
    AdvanceTime {
        seconds: f64,
    },
    MouseButton {
        x: f64,
        y: f64,
        button: String,
        down: bool,
    },
    Key {
        key: String,
        down: bool,
    },
    /// Run Lua in the session (Studio's console).
    Eval {
        code: String,
    },
    /// Run Lua in the session and return the evaluated JSON result.
    EvalValue {
        code: String,
    },
    /// Return authoritative session diagnostics (errors, prints, logs, missing natives).
    Diagnostics,
    Scenario {
        state: selu_sim::world::Scenario,
    },
    Snapshot,
    /// Snapshot for Studio's live preview: visible regions only unless `include_hidden`.
    PreviewSnapshot {
        #[serde(default)]
        include_hidden: bool,
    },
    /// Batched Studio preview input + conditional snapshot in one round-trip.
    /// No-op hovers that leave hover target, drag, layout, and logs unchanged skip snapshot.
    PreviewInput {
        events: Vec<PreviewInput>,
        #[serde(default)]
        include_hidden: bool,
    },
    /// Studio play-loop tick + preview snapshot in one round-trip.
    PreviewTick {
        seconds: f64,
        #[serde(default)]
        include_hidden: bool,
    },
    // Round 10 (S6) adds: SetBreakpoints, Pause, Resume, StepIn/Over/Out,
    // Stack, Locals. While paused the worker serves only those and
    // Snapshot (decision 17).
    Shutdown,
}

/// Native preview input; widget scripts and binding XML own UI policy.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum PreviewInput {
    Hover {
        x: f64,
        y: f64,
    },
    MouseButton {
        x: f64,
        y: f64,
        button: String,
        down: bool,
    },
    Wheel {
        x: f64,
        y: f64,
        delta: f64,
    },
    Drag {
        from: (f64, f64),
        to: (f64, f64),
    },
    Key {
        key: String,
        down: bool,
    },
    Text(String),
}

/// Worker to front end. After every command the worker sends the new
/// prints, logs and trace records it produced, then `Done`.
#[allow(clippy::large_enum_variant)]
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "update", rename_all = "snake_case")]
pub enum Update {
    Scenario {
        state: selu_sim::world::Scenario,
        #[serde(default)]
        edit_mode_available: bool,
    },
    Prints {
        lines: Vec<String>,
    },
    Logs {
        lines: Vec<String>,
    },
    Trace {
        records: Vec<TraceRecord>,
    },
    Snapshot {
        snapshot: Box<Snapshot>,
    },
    /// Evaluated result from `Command::EvalValue`.
    EvalResult {
        value: serde_json::Value,
    },
    /// Authoritative session diagnostics from `Command::Diagnostics`.
    Diagnostics {
        load_errors: Vec<String>,
        startup_errors: Vec<String>,
        ui_errors: Vec<String>,
        prints: Vec<String>,
        logs: Vec<String>,
        missing_natives: Vec<(String, u64)>,
    },
    /// A command failed; the session keeps running.
    Error {
        message: String,
    },
    /// The session generation changed (`reload()`): drop stale selections.
    Generation {
        generation: u64,
    },
    Done {
        seq: u64,
    },
}

pub struct Worker {
    commands: Sender<Command>,
    pub updates: Receiver<Update>,
    thread: Option<JoinHandle<()>>,
}

impl Worker {
    /// Start a session on its own thread. The `Lua` VM is created on that
    /// thread and never leaves it.
    pub fn spawn(config: SessionConfig) -> Worker {
        Self::spawn_inner(config, None)
    }

    /// Start a session with a wakeup callback invoked whenever the worker
    /// publishes updates (used by Studio to repaint immediately without polling).
    pub fn spawn_with_wakeup(config: SessionConfig, wakeup: impl Fn() + Send + 'static) -> Worker {
        Self::spawn_inner(config, Some(Box::new(wakeup)))
    }

    fn spawn_inner(config: SessionConfig, wakeup: Option<Box<dyn Fn() + Send>>) -> Worker {
        let (commands, inbox) = channel::<Command>();
        let (outbox, updates) = channel::<Update>();
        let thread = std::thread::spawn(move || run(config, inbox, outbox, wakeup));
        Worker {
            commands,
            updates,
            thread: Some(thread),
        }
    }

    pub fn send(&self, command: Command) {
        let _ = self.commands.send(command);
    }

    /// Send a command and collect its updates up to and including `Done`.
    pub fn call(&self, command: Command) -> Vec<Update> {
        self.send(command);
        let mut out = Vec::new();
        while let Ok(update) = self.updates.recv() {
            let done = matches!(update, Update::Done { .. });
            out.push(update);
            if done {
                break;
            }
        }
        out
    }
}

impl Drop for Worker {
    fn drop(&mut self) {
        let _ = self.commands.send(Command::Shutdown);
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

fn to_value(session: &Session, arg: &Arg) -> Result<SimValue, String> {
    Ok(match arg {
        Arg::Nil(()) => SimValue::Nil,
        Arg::Bool(b) => SimValue::Boolean(*b),
        Arg::Number(n) => SimValue::Number(*n),
        Arg::String(s) => SimValue::String(
            session
                .sim()
                .lua()
                .create_string(s)
                .map_err(|e| e.to_string())?,
        ),
    })
}

fn lua_value_to_json(val: &SimValue, depth: usize) -> serde_json::Value {
    if depth >= 8 {
        return serde_json::Value::String("<max depth>".into());
    }
    match val {
        SimValue::Nil => serde_json::Value::Null,
        SimValue::Boolean(b) => serde_json::Value::Bool(*b),
        SimValue::Integer(i) => serde_json::Value::Number((*i).into()),
        SimValue::Number(n) => serde_json::Number::from_f64(*n)
            .map(serde_json::Value::Number)
            .unwrap_or_else(|| serde_json::Value::String(n.to_string())),
        SimValue::String(s) => {
            serde_json::Value::String(String::from_utf8_lossy(&s.as_bytes()).into_owned())
        }
        SimValue::Table(tbl) => {
            const MAX_ENTRIES: usize = 256;
            let mut pairs = Vec::new();
            for item in tbl.pairs::<SimValue, SimValue>().take(MAX_ENTRIES) {
                let Ok((k, v)) = item else { continue };
                pairs.push((k, v));
            }
            if pairs.is_empty() {
                return serde_json::Value::Array(Vec::new());
            }
            // Check if keys form a contiguous 1..=N integer sequence.
            let mut int_items: Vec<(usize, &SimValue)> = Vec::with_capacity(pairs.len());
            let mut is_seq = true;
            for (k, v) in &pairs {
                let idx = match k {
                    SimValue::Integer(i) if *i >= 1 => Some(*i as usize),
                    SimValue::Number(n) if n.is_finite() && *n >= 1.0 && (*n).fract() == 0.0 => {
                        Some(*n as usize)
                    }
                    _ => None,
                };
                if let Some(i) = idx {
                    int_items.push((i, v));
                } else {
                    is_seq = false;
                    break;
                }
            }
            if is_seq {
                int_items.sort_by_key(|(i, _)| *i);
                if int_items
                    .iter()
                    .enumerate()
                    .all(|(pos, (idx, _))| *idx == pos + 1)
                {
                    return serde_json::Value::Array(
                        int_items
                            .into_iter()
                            .map(|(_, v)| lua_value_to_json(v, depth + 1))
                            .collect(),
                    );
                }
            }
            let mut map = serde_json::Map::new();
            for (k, v) in pairs {
                let key = match k {
                    SimValue::String(s) => String::from_utf8_lossy(&s.as_bytes()).into_owned(),
                    SimValue::Integer(i) => i.to_string(),
                    SimValue::Number(n) => n.to_string(),
                    SimValue::Boolean(b) => b.to_string(),
                    other => format!("{other:?}"),
                };
                map.insert(key, lua_value_to_json(&v, depth + 1));
            }
            serde_json::Value::Object(map)
        }
        SimValue::Function(_) => serde_json::Value::String("<function>".into()),
        SimValue::Thread(_) => serde_json::Value::String("<thread>".into()),
        _ => serde_json::Value::String("<userdata>".into()),
    }
}

fn eval_with_result(session: &Session, code: &str) -> Result<serde_json::Value, String> {
    if code.trim().is_empty() {
        return Ok(serde_json::Value::Null);
    }
    const RESULT_GLOBAL: &str = "__selu_agent_eval_ret";
    let lua = session.sim().lua();
    let expr_src = format!("return {code}");
    let wrapped = if lua.load(&expr_src).into_function().is_ok() {
        format!(
            "{RESULT_GLOBAL} = (function(...) return {{ n = select('#', ...), ... }} end)((function() return {code}\nend)())"
        )
    } else if lua.load(code).into_function().is_ok() {
        format!(
            "{RESULT_GLOBAL} = (function(...) return {{ n = select('#', ...), ... }} end)((function()\n{code}\nend)())"
        )
    } else {
        return session
            .eval(code)
            .map(|()| serde_json::Value::Null)
            .map_err(|e| e.to_string());
    };
    let eval_res = session.eval(&wrapped).map_err(|e| e.to_string());
    let globals = lua.globals();
    let captured = globals.get::<SimValue>(RESULT_GLOBAL).ok();
    let _ = globals.set(RESULT_GLOBAL, SimValue::Nil);
    eval_res?;
    let Some(SimValue::Table(tbl)) = captured else {
        return Ok(serde_json::Value::Null);
    };
    let count: usize = tbl.raw_get::<usize>("n").unwrap_or(0);
    if count == 0 {
        return Ok(serde_json::Value::Null);
    }
    if count == 1 {
        let v: SimValue = tbl.raw_get(1).unwrap_or(SimValue::Nil);
        return Ok(lua_value_to_json(&v, 0));
    }
    let mut items = Vec::with_capacity(count);
    for idx in 1..=count {
        let v: SimValue = tbl.raw_get(idx).unwrap_or(SimValue::Nil);
        items.push(lua_value_to_json(&v, 0));
    }
    Ok(serde_json::Value::Array(items))
}

/// Release-safe opt-in profiling gate (`SELU_STUDIO_PROFILE=1`).
pub fn studio_profile_enabled() -> bool {
    static ENABLED: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ENABLED.get_or_init(|| {
        let on = std::env::var_os("SELU_STUDIO_PROFILE").is_some();
        if on {
            eprintln!("SELU_STUDIO_PROFILE active (selu-debug)");
        }
        on
    })
}

fn command_tag(command: &Command) -> &'static str {
    match command {
        Command::Input { .. } => "input",
        Command::LoadDefaultUi { .. } => "load_default_ui",
        Command::LoadCoreUi { .. } => "load_core_ui",
        Command::SeedSaved { .. } => "seed_saved",
        Command::LoadAddon { .. } => "load_addon",
        Command::Login => "login",
        Command::Reload => "reload",
        Command::Fire { .. } => "fire",
        Command::Slash { .. } => "slash",
        Command::AdvanceTime { .. } => "advance_time",
        Command::MouseButton { .. } => "mouse_button",
        Command::Key { .. } => "key",
        Command::Eval { .. } => "eval",
        Command::EvalValue { .. } => "eval_value",
        Command::Diagnostics => "diagnostics",
        Command::Scenario { .. } => "scenario",
        Command::Snapshot => "snapshot",
        Command::PreviewSnapshot { .. } => "preview_snapshot",
        Command::PreviewInput { .. } => "preview_input",
        Command::PreviewTick { .. } => "preview_tick",
        Command::Shutdown => "shutdown",
    }
}

fn dispatch_preview_inputs(session: &Session, events: Vec<PreviewInput>) -> Result<(), String> {
    events.into_iter().try_for_each(|event| {
        match event {
            PreviewInput::Hover { x, y } => session.hover(x, y).map(|_| ()),
            PreviewInput::MouseButton { x, y, button, down } => {
                if down {
                    session.mouse_down(x, y, &button).map(|_| ())
                } else {
                    session.mouse_up(x, y, &button).map(|_| ())
                }
            }
            PreviewInput::Wheel { x, y, delta } => session.wheel(x, y, delta),
            PreviewInput::Drag { from, to } => session.drag(from, to),
            PreviewInput::Key { key, down } => session.key(&key, down),
            PreviewInput::Text(text) => session.type_text(&text),
        }
        .map_err(|error| error.to_string())
    })
}

fn take_preview_snapshot(
    session: &Session,
    include_hidden: bool,
) -> Result<Option<Update>, String> {
    let snap = if include_hidden {
        session.snapshot()
    } else {
        session.snapshot_visible()
    };
    snap.map(|s| {
        Some(Update::Snapshot {
            snapshot: Box::new(s),
        })
    })
    .map_err(|e| e.to_string())
}

fn run(
    config: SessionConfig,
    inbox: Receiver<Command>,
    outbox: Sender<Update>,
    wakeup: Option<Box<dyn Fn() + Send>>,
) {
    let wake = || {
        if let Some(cb) = &wakeup {
            cb();
        }
    };
    let profile = studio_profile_enabled();
    let session_start = std::time::Instant::now();
    let mut session = match Session::new(config) {
        Ok(s) => s,
        Err(e) => {
            let _ = outbox.send(Update::Error {
                message: format!("cannot start the session: {e}"),
            });
            return;
        }
    };
    let session_creation = session_start.elapsed();
    if profile {
        eprintln!(
            "STUDIO_PROFILE worker.session_new elapsed={:.2}ms",
            session_creation.as_secs_f64() * 1e3
        );
    }
    let (mut prints_seen, mut logs_seen, mut trace_seen) = (0, 0, 0);
    let mut seq = 0;
    let mut manifest_seen = String::new();
    let mut default_ui_start = None;
    while let Ok(command) = inbox.recv() {
        if command == Command::Shutdown {
            break;
        }
        let cmd_tag = command_tag(&command);
        let t_cmd = profile.then(std::time::Instant::now);
        let before = session.generation();
        let result: Result<Option<Update>, String> = match command {
            command @ (Command::LoadDefaultUi { .. } | Command::LoadCoreUi { .. }) => {
                let (source, roots) = match command {
                    Command::LoadDefaultUi { source } => (source, None),
                    Command::LoadCoreUi { source, roots } => (source, Some(roots)),
                    _ => unreachable!(),
                };
                default_ui_start = std::time::Instant::now().checked_sub(session_creation);
                session
                    .load_blizzard_ui(&source, roots.as_deref(), |name| {
                        eprintln!("Default UI: loading {name}");
                        let _ = outbox.send(Update::Logs {
                            lines: vec![format!("Default UI: loading {name}")],
                        });
                    })
                    .map(|report| {
                        let _profile = selu_sim::profile::Span::new("studio.load_receipt");
                        let mut lines = vec![format!(
                            "Default UI: {} addons, {} errors, {:.2}s",
                            report.addons_loaded,
                            report.errors.len(),
                            report.elapsed.as_secs_f64()
                        )];
                        let reported: std::collections::HashSet<_> =
                            report.errors.iter().chain(&report.notes).cloned().collect();
                        lines.extend(report.errors.into_iter().map(|s| {
                            if s.starts_with("error:") {
                                s
                            } else {
                                format!("error: {s}")
                            }
                        }));
                        lines.extend(report.notes);
                        let logs = session.logs();
                        lines.extend(logs.iter().filter(|s| !reported.contains(*s)).cloned());
                        logs_seen = logs.len();
                        // Thousands of diagnostics otherwise make thousands of
                        // unbuffered writes before login can continue. Preserve
                        // every line in both the receipt and the UI update.
                        eprintln!("{}", lines.join("\n"));
                        let _ = outbox.send(Update::Logs { lines });
                        None
                    })
                    .map_err(|e| e.to_string())
            }
            Command::SeedSaved { dir, values } => session
                .seed_saved(&dir, &values)
                .map(|_| None)
                .map_err(|e| e.to_string()),
            Command::LoadAddon { dir } => session
                .load_addon_dir(&dir)
                .map(|_| None)
                .map_err(|e| e.to_string()),
            Command::Login => session
                .login()
                .map(|_| {
                    if default_ui_start.is_some() {
                        finish_default_ui_startup(&session, &outbox, default_ui_start.take());
                    }
                    None
                })
                .map_err(|e| e.to_string()),
            Command::Reload => {
                default_ui_start = Some(std::time::Instant::now());
                session
                    .reload()
                    .map(|_| {
                        finish_default_ui_startup(&session, &outbox, default_ui_start.take());
                        None
                    })
                    .map_err(|e| e.to_string())
            }
            Command::Fire { event, args } => args
                .iter()
                .map(|a| to_value(&session, a))
                .collect::<Result<Vec<_>, _>>()
                .and_then(|args| {
                    session
                        .fire(&event, args)
                        .map(|_| None)
                        .map_err(|e| e.to_string())
                }),
            Command::Slash { line } => session
                .slash(&line)
                .map(|_| None)
                .map_err(|e| e.to_string()),
            Command::AdvanceTime { seconds } => {
                session.advance_time(seconds);
                Ok(None)
            }
            Command::Eval { code } => session.eval(&code).map(|_| None).map_err(|e| e.to_string()),
            Command::EvalValue { code } => {
                eval_with_result(&session, &code).map(|value| Some(Update::EvalResult { value }))
            }
            Command::Diagnostics => {
                let load_errors = session
                    .default_ui_report()
                    .map(|r| r.errors.clone())
                    .unwrap_or_default();
                let startup_errors = session.default_ui_startup_errors();
                let ui_errors = session.ui_errors();
                let prints = session.prints();
                let logs = session.logs();
                let missing_natives = session.missing_natives();
                Ok(Some(Update::Diagnostics {
                    load_errors,
                    startup_errors,
                    ui_errors,
                    prints,
                    logs,
                    missing_natives,
                }))
            }
            Command::Scenario { state } => (|| -> selu_sim::SimResult<Option<Update>> {
                let before = session.sim().bag_slot_counts()?;
                let before_preset = session.sim().edit_mode_preset()?;
                state.apply(session.sim())?;
                if (before != session.sim().bag_slot_counts()?
                    || (session.sim().edit_mode_available()
                        && before_preset != state.edit_mode_preset))
                    && session.default_ui_report().is_some()
                {
                    // Blizzard caches container topology and applies Edit Mode at login.
                    // Re-run the source with the new world, never patch UI globals.
                    session.reload()?;
                }
                Ok(None)
            })()
            .map_err(|e| e.to_string()),
            Command::Snapshot => session
                .snapshot()
                .map(|s| {
                    Some(Update::Snapshot {
                        snapshot: Box::new(s),
                    })
                })
                .map_err(|e| e.to_string()),
            Command::PreviewSnapshot { include_hidden } => {
                take_preview_snapshot(&session, include_hidden)
            }
            Command::PreviewInput {
                events,
                include_hidden,
            } => {
                let hover_only = events
                    .iter()
                    .all(|e| matches!(e, PreviewInput::Hover { .. }));
                let state_before = hover_only.then(|| {
                    (
                        session.preview_input_state(),
                        session.prints().len(),
                        session.logs().len(),
                    )
                });
                match dispatch_preview_inputs(&session, events) {
                    Ok(()) => {
                        let unchanged = state_before.is_some_and(|(s0, p0, l0)| {
                            let s1 = session.preview_input_state();
                            // Hover target, drag, moving, capture, layout dirty, and output all unchanged.
                            s0 == s1
                                && !s1.1
                                && s1.2.is_none()
                                && s1.3.is_none()
                                && !s1.4
                                && session.prints().len() == p0
                                && session.logs().len() == l0
                        });
                        if unchanged {
                            Ok(None)
                        } else {
                            take_preview_snapshot(&session, include_hidden)
                        }
                    }
                    Err(e) => Err(e),
                }
            }
            Command::PreviewTick {
                seconds,
                include_hidden,
            } => {
                session.advance_time(seconds);
                take_preview_snapshot(&session, include_hidden)
            }
            Command::MouseButton { x, y, button, down } => {
                let result = if down {
                    session.mouse_down(x, y, &button)
                } else {
                    session.mouse_up(x, y, &button)
                };
                result.map(|_| None).map_err(|e| e.to_string())
            }
            Command::Input { events } => dispatch_preview_inputs(&session, events).map(|_| None),
            Command::Key { key, down } => session
                .key(&key, down)
                .map(|_| None)
                .map_err(|e| e.to_string()),
            Command::Shutdown => unreachable!(),
        };
        let d_exec = t_cmd.map(|t| t.elapsed());
        let t_obs = profile.then(std::time::Instant::now);
        let _observation = selu_sim::profile::Span::new("studio.command_observation");
        if session.generation() != before {
            // A new VM starts its buffers from zero.
            (prints_seen, logs_seen, trace_seen) = (0, 0, 0);
            let _ = outbox.send(Update::Generation {
                generation: session.generation().0,
            });
        }
        let prints = session.prints();
        if prints.len() > prints_seen {
            let _ = outbox.send(Update::Prints {
                lines: prints[prints_seen..].to_vec(),
            });
            prints_seen = prints.len();
        }
        let identities = session.manifest_identities();
        let identity = if identities.is_empty() {
            "manifest: none loaded".into()
        } else {
            format!("manifest loaded: {}", identities.join(", "))
        };
        if identity != manifest_seen {
            let _ = outbox.send(Update::Logs {
                lines: vec![identity.clone()],
            });
            manifest_seen = identity;
        }
        let logs = session.logs();
        if logs.len() > logs_seen {
            let _ = outbox.send(Update::Logs {
                lines: logs[logs_seen..].to_vec(),
            });
            logs_seen = logs.len();
        }
        let records = session.trace_since(trace_seen);
        if let Some(last) = records.last() {
            trace_seen = last.seq + 1;
            let _ = outbox.send(Update::Trace { records });
        }
        match result {
            Ok(Some(update)) => {
                let _ = outbox.send(update);
            }
            Ok(None) => {}
            Err(message) => {
                let _ = outbox.send(Update::Error { message });
            }
        }
        let d_obs = t_obs.map(|t| t.elapsed());
        let t_scen = profile.then(std::time::Instant::now);
        if let Ok(state) = selu_sim::world::Scenario::capture(session.sim()) {
            let _ = outbox.send(Update::Scenario {
                state,
                edit_mode_available: session.sim().edit_mode_available(),
            });
        }
        let d_scen = t_scen.map(|t| t.elapsed());
        let _ = outbox.send(Update::Done { seq });
        wake();
        if let Some(t_cmd) = t_cmd {
            let total = t_cmd.elapsed();
            let exec = d_exec.unwrap_or_default();
            let obs = d_obs.unwrap_or_default();
            let scen = d_scen.unwrap_or_default();
            let unattr = total.saturating_sub(exec + obs + scen);
            eprintln!(
                "STUDIO_PROFILE worker cmd={cmd_tag} total={:.2}ms exec={:.2}ms observe={:.2}ms scenario={:.2}ms unattr={:.2}ms",
                total.as_secs_f64() * 1e3,
                exec.as_secs_f64() * 1e3,
                obs.as_secs_f64() * 1e3,
                scen.as_secs_f64() * 1e3,
                unattr.as_secs_f64() * 1e3,
            );
        }
        seq += 1;
    }
}

fn finish_default_ui_startup(
    session: &Session,
    outbox: &Sender<Update>,
    start: Option<std::time::Instant>,
) {
    let Some(report) = session.default_ui_report() else {
        return;
    };
    // Blizzard layout frames propagate dirty child sizes to their parents on
    // OnUpdate. Let the initial preview settle through four bounded frames.
    for _ in 0..4 {
        session.advance_time(1.0 / 60.0);
    }
    let errors = session.default_ui_startup_errors();
    let summary = format!(
        "Default UI startup completed: {} addons, {} load errors, {} startup errors, {:.2}s total",
        report.addons_loaded,
        report.errors.len(),
        errors.len(),
        start
            .map(|s| s.elapsed().as_secs_f64())
            .unwrap_or(report.elapsed.as_secs_f64())
    );
    eprintln!("{summary}");
    selu_sim::profile::report();
    for error in &errors {
        eprintln!("{error}");
    }
    let mut lines = vec![summary];
    for (name, count) in session.missing_natives().into_iter().take(15) {
        let line = format!("Missing native: {name} ({count} calls)");
        eprintln!("{line}");
        lines.push(line);
    }
    let _ = outbox.send(Update::Logs { lines });
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn default_ui_bootstrap_runs_initial_timers_and_preserves_world_apis() {
        let worker = Worker::spawn(SessionConfig::default());
        worker.call(Command::Eval {
            code: "UnitRace=function() return 'ScenarioRace' end".into(),
        });
        worker.call(Command::LoadDefaultUi {
            source: PathBuf::from(env!("CARGO_MANIFEST_DIR"))
                .join("../selu-sim/tests/fixtures/default-ui"),
        });
        worker.call(Command::Eval {code:"assert(UnitRace()=='ScenarioRace'); C_Timer.After(0,function() BootstrapTimerRan=true end)".into()});
        worker.call(Command::Login);
        let updates = worker.call(Command::Eval {
            code: "assert(BootstrapTimerRan); assert(GetTime()>0)".into(),
        });
        assert!(
            !updates.iter().any(|u| matches!(u, Update::Error { .. })),
            "{updates:?}"
        );
    }

    fn hello() -> PathBuf {
        PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../selu-sim/tests/addons/Hello")
    }

    #[test]
    fn worker_runs_a_session_on_its_own_thread() {
        let worker = Worker::spawn(SessionConfig {
            trace: true,
            ..SessionConfig::default()
        });
        let updates = worker.call(Command::LoadAddon { dir: hello() });
        assert!(
            updates.contains(&Update::Prints {
                lines: vec!["Hello loaded".into()]
            }),
            "{updates:?}"
        );
        worker.call(Command::Login);
        let updates = worker.call(Command::Snapshot);
        let Some(Update::Snapshot { snapshot }) = updates
            .iter()
            .find(|u| matches!(u, Update::Snapshot { .. }))
        else {
            panic!("{updates:?}")
        };
        assert!(snapshot.regions.len() >= 2);

        let updates = worker.call(Command::Reload);
        assert!(
            updates.contains(&Update::Generation { generation: 1 }),
            "{updates:?}"
        );
        let updates = worker.call(Command::Eval {
            code: "error('boom')".into(),
        });
        assert!(
            updates
                .iter()
                .any(|u| matches!(u, Update::Error { message } if message.contains("boom"))),
            "{updates:?}"
        );
    }

    #[test]
    fn preview_snapshot_filters_hidden_and_skips_noop_hover() {
        let worker = Worker::spawn(SessionConfig::default());
        worker.call(Command::Eval {
            code: r#"
                local vis = CreateFrame("Button", "VisBtn", UIParent)
                vis:SetSize(100, 50)
                vis:SetPoint("BOTTOMLEFT", UIParent, "BOTTOMLEFT", 10, 10)
                vis:EnableMouse(true)
                local hid = CreateFrame("Frame", "HidFrame", UIParent)
                hid:SetSize(100, 50)
                hid:SetPoint("BOTTOMLEFT", UIParent, "BOTTOMLEFT", 200, 10)
                hid:Hide()
            "#
            .into(),
        });
        let vis_updates = worker.call(Command::PreviewSnapshot {
            include_hidden: false,
        });
        let Some(Update::Snapshot { snapshot }) = vis_updates
            .iter()
            .find(|u| matches!(u, Update::Snapshot { .. }))
        else {
            panic!("expected visible snapshot: {vis_updates:?}");
        };
        assert!(
            snapshot
                .regions
                .iter()
                .any(|r| r.name.as_deref() == Some("VisBtn"))
        );
        assert!(
            !snapshot
                .regions
                .iter()
                .any(|r| r.name.as_deref() == Some("HidFrame"))
        );

        // Full snapshot still includes hidden regions.
        let full_updates = worker.call(Command::PreviewSnapshot {
            include_hidden: true,
        });
        let Some(Update::Snapshot { snapshot: full }) = full_updates
            .iter()
            .find(|u| matches!(u, Update::Snapshot { .. }))
        else {
            panic!("expected full snapshot");
        };
        assert!(
            full.regions
                .iter()
                .any(|r| r.name.as_deref() == Some("HidFrame"))
        );

        // Hover over empty space twice: second with same hover target skips snapshot.
        let _ = worker.call(Command::PreviewInput {
            events: vec![PreviewInput::Hover { x: 900.0, y: 900.0 }],
            include_hidden: false,
        });
        let noop = worker.call(Command::PreviewInput {
            events: vec![PreviewInput::Hover { x: 910.0, y: 910.0 }],
            include_hidden: false,
        });
        assert!(
            !noop.iter().any(|u| matches!(u, Update::Snapshot { .. })),
            "no-op hover should skip redundant snapshot: {noop:?}"
        );

        // Moving onto the button changes hover target -> emits a fresh visible snapshot.
        let entered = worker.call(Command::PreviewInput {
            events: vec![PreviewInput::Hover { x: 50.0, y: 30.0 }],
            include_hidden: false,
        });
        assert!(
            entered.iter().any(|u| matches!(u, Update::Snapshot { .. })),
            "hover enter must emit snapshot: {entered:?}"
        );

        // PreviewTick advances time and emits a snapshot in one round-trip.
        let ticked = worker.call(Command::PreviewTick {
            seconds: 0.25,
            include_hidden: false,
        });
        let Some(Update::Snapshot { snapshot: after }) =
            ticked.iter().find(|u| matches!(u, Update::Snapshot { .. }))
        else {
            panic!("expected tick snapshot: {ticked:?}");
        };
        assert!(after.time >= 0.25);
    }

    #[test]
    fn eval_value_and_diagnostics_return_structured_results() {
        let worker = Worker::spawn(SessionConfig::default());
        let updates = worker.call(Command::EvalValue {
            code: "1 + 2 -- trailing comment".into(),
        });
        assert!(
            updates.contains(&Update::EvalResult {
                value: serde_json::json!(3)
            }),
            "{updates:?}"
        );

        let updates = worker.call(Command::EvalValue {
            code: "print('hi'); return { ok = true, items = { 10, 20 } }".into(),
        });
        assert!(
            updates.contains(&Update::Prints {
                lines: vec!["hi".into()]
            }),
            "{updates:?}"
        );
        assert!(
            updates.contains(&Update::EvalResult {
                value: serde_json::json!({ "ok": true, "items": [10, 20] })
            }),
            "{updates:?}"
        );

        let diag = worker.call(Command::Diagnostics);
        let Some(Update::Diagnostics { prints, .. }) = diag
            .iter()
            .find(|u| matches!(u, Update::Diagnostics { .. }))
        else {
            panic!("expected diagnostics update: {diag:?}");
        };
        assert_eq!(prints, &vec!["hi".to_string()]);
    }

    #[test]
    fn commands_read_from_json_lines() {
        let c: Command = serde_json::from_str(
            r#"{"command":"fire","event":"UNIT_HEALTH","args":["player", 3, true, null]}"#,
        )
        .unwrap();
        assert_eq!(
            c,
            Command::Fire {
                event: "UNIT_HEALTH".into(),
                args: vec![
                    Arg::String("player".into()),
                    Arg::Number(3.0),
                    Arg::Bool(true),
                    Arg::Nil(())
                ]
            }
        );
    }
}

#[cfg(test)]
mod scenario_tests {
    #[test]
    fn bag_capacity_edit_reloads_source_with_the_new_world() {
        use super::{Command, Update, Worker};
        let root =
            std::env::temp_dir().join(format!("selu-studio-bag-world-{}", std::process::id()));
        let addon = root.join("Interface/AddOns/Fixture");
        std::fs::create_dir_all(&addon).unwrap();
        std::fs::write(
            root.join("Interface/ui-toc-list.txt"),
            "Interface/AddOns/Fixture/Fixture.toc\n",
        )
        .unwrap();
        std::fs::write(addon.join("Fixture.toc"), "Fixture.lua\n").unwrap();
        std::fs::write(
            addon.join("Fixture.lua"),
            "CountAtLoad=Constants.InventoryConstants.NumBagSlots",
        )
        .unwrap();
        let worker = Worker::spawn(selu_sim::SessionConfig {
            target: Some("wow_classic_era@fixture".into()),
            ..Default::default()
        });
        worker.call(Command::LoadDefaultUi { source: root });
        let initial = worker.call(Command::Eval {
            code: "assert(CountAtLoad==4)".into(),
        });
        assert!(
            !initial.iter().any(|u| matches!(u, Update::Error { .. })),
            "{initial:?}"
        );
        let updates = worker.call(Command::Scenario {
            state: selu_sim::world::Scenario {
                bag_slots: Some(2),
                reagent_bag_slots: Some(0),
                ..Default::default()
            },
        });
        assert!(
            !updates.iter().any(|u| matches!(u, Update::Error { .. })),
            "{updates:?}"
        );
        let result = worker.call(Command::Eval {
            code: "assert(CountAtLoad==2 and Constants.InventoryConstants.NumBagSlots==2)".into(),
        });
        assert!(
            !result.iter().any(|u| matches!(u, Update::Error { .. })),
            "{result:?}"
        );
    }
    #[test]
    fn studio_scenario_round_trip() {
        let mut state = selu_sim::world::Scenario::default();
        state.units.insert(
            "target".into(),
            selu_sim::world::Unit {
                classification: "rare".into(),
                ..Default::default()
            },
        );
        state.bags.insert(0, vec![6948]);
        let path =
            std::env::temp_dir().join(format!("selu-studio-scenario-{}.toml", std::process::id()));
        assert!(!path.exists());
        state.save(&path).unwrap();
        let loaded = selu_sim::world::Scenario::load(&path).unwrap();
        assert_eq!(state, loaded);
        let worker = super::Worker::spawn(Default::default());
        let updates = worker.call(super::Command::Scenario { state: loaded });
        assert!(
            !updates
                .iter()
                .any(|u| matches!(u, super::Update::Error { .. })),
            "{updates:?}"
        );
        let updates = worker.call(super::Command::Eval {
            code: "assert(UnitClassification('target')=='rare')".into(),
        });
        assert!(
            !updates
                .iter()
                .any(|u| matches!(u, super::Update::Error { .. })),
            "{updates:?}"
        );
        std::fs::remove_file(path).unwrap();
    }
}

#[cfg(test)]
mod edit_mode_tests {
    #[test]
    fn preset_edit_reloads_source_and_reports_client_capability() {
        use super::{Command, Update, Worker};
        let root = std::env::temp_dir().join(format!(
            "selu-self-written-edit-mode-{}",
            std::process::id()
        ));
        let addon = root.join("Interface/AddOns/Blizzard_EditMode");
        std::fs::create_dir_all(&addon).unwrap();
        std::fs::write(
            root.join("Interface/ui-toc-list.txt"),
            "Interface/AddOns/Blizzard_EditMode/Blizzard_EditMode.toc\n",
        )
        .unwrap();
        std::fs::write(addon.join("Blizzard_EditMode.toc"), "Fixture.lua\n").unwrap();
        std::fs::write(addon.join("Fixture.lua"),"Enum.EditModePresetLayouts={Modern=17,Classic=42};AtLoad=C_EditMode.GetLayouts().activeLayout;DefaultAtLoad=C_EditMode.GetEditModeDefaultLayout()").unwrap();
        let worker = Worker::spawn(Default::default());
        let updates = worker.call(Command::LoadDefaultUi { source: root });
        assert!(updates.iter().any(|u| matches!(
            u,
            Update::Scenario {
                edit_mode_available: true,
                ..
            }
        )));
        let before = worker.call(Command::Eval {
            code: "assert(AtLoad==1 and DefaultAtLoad==17)".into(),
        });
        assert!(
            !before.iter().any(|u| matches!(u, Update::Error { .. })),
            "{before:?}"
        );
        let updated = worker.call(Command::Scenario {
            state: selu_sim::world::Scenario {
                edit_mode_preset: selu_sim::world::EditModePreset::Classic,
                ..Default::default()
            },
        });
        assert!(
            !updated.iter().any(|u| matches!(u, Update::Error { .. })),
            "{updated:?}"
        );
        let after = worker.call(Command::Eval {
            code: "assert(AtLoad==2 and DefaultAtLoad==42)".into(),
        });
        assert!(
            !after.iter().any(|u| matches!(u, Update::Error { .. })),
            "{after:?}"
        );
    }
}

//! `selu` command line: compiler (`check`, `build`, `fmt`), simulator
//! (`sim`, `test`, `debug`), scaffolding (`init`), diagnostics (`doctor`),
//! target management (`targets`), and local game asset inspection (`gamedata`).

use clap::{Parser, Subcommand};
use serde::Serialize;

use selu_test::project::{build, find_manifests};
use std::path::{Path, PathBuf};
use std::process::ExitCode;

#[derive(Parser)]
#[command(
    name = "selu",
    version,
    about = "Selu: a language that compiles to World of Warcraft addon Lua"
)]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Read assets from local game storage (never downloads).
    Gamedata {
        #[arg(long)]
        install: PathBuf,
        /// TACT product code of the client to read, e.g. `wow` or `wow_classic_era`.
        #[arg(long)]
        product: String,
        #[arg(long)]
        listfile: Option<PathBuf>,
        /// info or cat
        action: String,
        file: Option<String>,
    },
    /// Compile a Selu project to `dist/<Name>/`.
    Build {
        /// Project folder holding `selu.toml` (default: current folder).
        path: Option<PathBuf>,
        /// Override the project targets, e.g. `wow@12.1.5.70783` (comma-separated).
        #[arg(long)]
        target: Option<String>,
        /// Folder holding target manifests (default: search upwards for `manifests/`).
        #[arg(long)]
        manifest_dir: Option<PathBuf>,
        /// Emit a single structured JSON report to stdout.
        #[arg(long)]
        json: bool,
    },
    /// Check a project without generating Lua or build artifacts.
    Check {
        /// Project folder holding `selu.toml` (default: current folder).
        path: Option<PathBuf>,
        /// Override the project targets, e.g. `wow@12.1.5.70783` (comma-separated).
        #[arg(long)]
        target: Option<String>,
        /// Folder holding target manifests (default: search upwards for `manifests/`).
        #[arg(long)]
        manifest_dir: Option<PathBuf>,
        /// Emit a single structured JSON report to stdout.
        #[arg(long)]
        json: bool,
    },
    /// Run a Selu project or plain Lua addon in the simulator.
    Sim {
        /// Selu project folder (`selu.toml`) or plain Lua addon folder (`*.toc`) (default: current folder).
        path: Option<PathBuf>,
        /// Compile a Selu project before simulating (ignored for plain Lua addons).
        #[arg(long)]
        build: bool,
        /// Target product or exact pin, e.g. `wow` or `wow_classic_era@1.15.9.70576`.
        #[arg(long)]
        target: Option<String>,
        /// Folder holding target manifests (default: search upwards for `manifests/`).
        #[arg(long)]
        manifest_dir: Option<PathBuf>,
        /// Blizzard's UI from the installed client: core (default), full or none.
        #[arg(long, value_enum, default_value = "core")]
        ui: TestUiArg,
        /// Explicit WoW client installation root containing `.build.info`.
        #[arg(long)]
        client_install: Option<PathBuf>,
        /// Disable reading local WoW client assets.
        #[arg(long)]
        no_client_assets: bool,
        /// Optional simulator Scenario TOML file applied before login.
        #[arg(long)]
        scenario: Option<PathBuf>,
        /// Slash command(s) to run after login (repeatable or `;`-separated).
        #[arg(long)]
        slash: Vec<String>,
        /// Optional Lua snippet evaluated after slash commands.
        #[arg(long)]
        eval: Option<String>,
        /// Simulated seconds to advance after login (default: 1.0).
        #[arg(long, default_value_t = 1.0)]
        advance: f64,
        /// Simulated seconds to advance after slash commands (default: 0.5 when --slash is used).
        #[arg(long)]
        post_slash_advance: Option<f64>,
        /// Capture a rendered PNG screenshot via sibling `selu-studio`.
        #[arg(long)]
        screenshot: Option<PathBuf>,
        /// Exit non-zero if any load error, startup error, Lua error, or UI error occurred.
        #[arg(long)]
        assert_clean: bool,
        /// Emit a single structured JSON report to stdout.
        #[arg(long)]
        json: bool,
    },
    /// Scaffold a new Selu addon project.
    Init {
        /// Directory to create or populate (default: current folder).
        dir: Option<PathBuf>,
        /// Addon name (default: derived from folder name).
        #[arg(long)]
        name: Option<String>,
        /// Initial target product or pin, e.g. `wow`, `wow_classic_era`, or `wowf`.
        #[arg(long)]
        target: Option<String>,
        /// Folder holding target manifests (used to pick a default target when `--target` is omitted).
        #[arg(long)]
        manifest_dir: Option<PathBuf>,
    },
    /// Check manifests, local WoW installations, Blizzard UI sources, and Studio availability.
    Doctor {
        /// Emit a single structured JSON report to stdout.
        #[arg(long)]
        json: bool,
        /// Folder holding target manifests (default: search upwards for `manifests/`).
        #[arg(long)]
        manifest_dir: Option<PathBuf>,
    },
    /// Run *.test.selu scenarios in the simulator.
    Test {
        #[arg(long)]
        client_install: Option<PathBuf>,
        #[arg(long)]
        no_client_assets: bool,
        path: Option<PathBuf>,
        #[arg(long)]
        manifest_dir: Option<PathBuf>,
        #[arg(long)]
        target: Option<String>,
        /// Only tests whose name contains this text.
        #[arg(long)]
        filter: Option<String>,
        /// Require nonempty scenarios and refuse simulator gaps (port CI).
        #[arg(long)]
        strict: bool,
        #[arg(long)]
        json: bool,
        /// Blizzard's UI from the installed client: core (default), full or none.
        #[arg(long, value_enum, default_value = "core")]
        ui: TestUiArg,
        /// Test files run at once, each in its own session (default: half the cores, at most 4).
        #[arg(long, short = 'j')]
        jobs: Option<usize>,
    },
    /// Build, then start Selu Studio, the virtual WoW simulator.
    Debug {
        path: Option<PathBuf>,
        #[arg(long)]
        target: Option<String>,
        #[arg(long)]
        manifest_dir: Option<PathBuf>,
    },
    /// Format `.selu` files (default: the project in the current folder).
    Fmt {
        /// Files or folders; a project folder formats its `src/` and `tests/`.
        paths: Vec<PathBuf>,
        /// Change nothing; list the files that aren't formatted and fail if any.
        #[arg(long)]
        check: bool,
    },
    /// List stored products and builds.
    Targets {
        /// Move the project lock to newest stored builds (optionally select products).
        #[arg(long, num_args = 0..)]
        update: Option<Vec<String>>,
        #[arg(long)]
        yes: bool,
        #[arg(long)]
        manifest_dir: Option<PathBuf>,
    },
    /// Build a probe addon to verify a manifest in game (not implemented yet).
    Probe {
        #[arg(long)]
        target: Option<String>,
    },
}

fn main() -> ExitCode {
    let cli = Cli::parse();
    let result = match &cli.command {
        Command::Gamedata {
            install,
            product,
            listfile,
            action,
            file,
        } => gamedata(
            install,
            product,
            listfile.as_deref(),
            action,
            file.as_deref(),
        ),
        Command::Build {
            path,
            target,
            manifest_dir,
            json,
        } => {
            let dir = path.as_deref().unwrap_or(Path::new("."));
            if *json {
                let report = selu_test::project::build_report(
                    dir,
                    target.as_deref(),
                    manifest_dir.as_deref(),
                );
                println!("{}", report.to_json());
                if report.ok {
                    Ok(())
                } else {
                    Err(ExitCode::FAILURE)
                }
            } else {
                build(dir, target.as_deref(), manifest_dir.as_deref())
            }
        }
        Command::Check {
            path,
            target,
            manifest_dir,
            json,
        } => {
            let dir = path.as_deref().unwrap_or(Path::new("."));
            if *json {
                let report = selu_test::project::check_report(
                    dir,
                    target.as_deref(),
                    manifest_dir.as_deref(),
                );
                println!("{}", report.to_json());
                if report.ok {
                    Ok(())
                } else {
                    Err(ExitCode::FAILURE)
                }
            } else {
                selu_test::project::check_project(dir, target.as_deref(), manifest_dir.as_deref())
            }
        }
        Command::Sim {
            path,
            build: do_build,
            target,
            manifest_dir,
            ui,
            client_install,
            no_client_assets,
            scenario,
            slash,
            eval,
            advance,
            post_slash_advance,
            screenshot,
            assert_clean,
            json,
        } => sim_cmd(selu_test::sim_run::SimOptions {
            path: path.clone().unwrap_or_else(|| PathBuf::from(".")),
            build: *do_build,
            target: target.clone(),
            manifest_dir: manifest_dir.clone(),
            ui: ui.to_test_ui(),
            client_install: client_install.clone(),
            no_client_assets: *no_client_assets,
            scenario: scenario.clone(),
            slash: slash.clone(),
            eval: eval.clone(),
            advance: *advance,
            post_slash_advance: *post_slash_advance,
            screenshot: screenshot.clone(),
            assert_clean: *assert_clean,
            json: *json,
            studio_exe: find_studio(),
        }),
        Command::Init {
            dir,
            name,
            target,
            manifest_dir,
        } => init_cmd(
            dir.as_deref().unwrap_or(Path::new(".")),
            name.as_deref(),
            target.as_deref(),
            manifest_dir.as_deref(),
        ),
        Command::Doctor { json, manifest_dir } => doctor_cmd(*json, manifest_dir.as_deref()),
        Command::Targets {
            manifest_dir,
            update,
            yes,
        } => {
            if let Some(products) = update {
                update_targets(manifest_dir.as_deref(), products, *yes)
            } else {
                targets(manifest_dir.as_deref())
            }
        }
        Command::Fmt { paths, check } => fmt(paths, *check),
        Command::Test {
            client_install,
            no_client_assets,
            path,
            manifest_dir,
            target,
            filter,
            strict,
            json,
            ui,
            jobs,
        } => test(
            *ui,
            jobs.unwrap_or(0),
            client_install.clone(),
            *no_client_assets,
            path.as_deref().unwrap_or(Path::new(".")),
            target.clone(),
            filter.clone(),
            *strict,
            *json,
            manifest_dir.clone(),
        ),
        Command::Debug {
            path,
            target,
            manifest_dir,
        } => debug(
            path.as_deref().unwrap_or(Path::new(".")),
            target.as_deref(),
            manifest_dir.as_deref(),
        ),
        Command::Probe { .. } => Err(not_yet("selu probe", "in-game manifest probing")),
    };
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(code) => code,
    }
}

fn gamedata(
    install: &Path,
    product: &str,
    listfile: Option<&Path>,
    action: &str,
    file: Option<&str>,
) -> Result<(), ExitCode> {
    let run = || -> selu_gamedata::Result<()> {
        let storage = selu_gamedata::Storage::open(install, product, listfile)?;
        match action {
            "info" => println!(
                "{} {}: {} root entries",
                storage.build.product,
                storage.build.version,
                storage.entry_count()
            ),
            "atlas" => {
                println!(
                    "{:#?}",
                    storage.atlas(file.ok_or("atlas requires a name")?)?
                );
            }
            "cat" => {
                use std::io::Write;
                let file = file.ok_or("cat requires a path or FileDataID")?;
                let bytes = match file.parse() {
                    Ok(id) => storage.read(id)?,
                    Err(_) => storage.read_path(file)?,
                };
                std::io::stdout().lock().write_all(&bytes)?;
            }
            _ => return Err("expected info, cat or atlas".into()),
        }
        Ok(())
    };
    run().map_err(|error| {
        eprintln!("gamedata: {error}");
        ExitCode::FAILURE
    })
}

/// The `.selu` files `selu fmt` works on for one argument.
fn fmt_files(path: &Path, out: &mut Vec<PathBuf>) {
    fn walk(dir: &Path, out: &mut Vec<PathBuf>) {
        let Ok(entries) = std::fs::read_dir(dir) else {
            return;
        };
        let mut entries: Vec<PathBuf> = entries.flatten().map(|e| e.path()).collect();
        entries.sort();
        for p in entries {
            let name = p.file_name().and_then(|n| n.to_str()).unwrap_or("");
            if p.is_dir() {
                if !matches!(name, "dist" | "target" | ".git" | "node_modules") {
                    walk(&p, out);
                }
            } else if name.ends_with(".selu") {
                out.push(p);
            }
        }
    }
    if path.is_file() {
        out.push(path.to_path_buf());
    } else if path.join("selu.toml").is_file() {
        walk(&path.join("src"), out);
        walk(&path.join("tests"), out);
    } else {
        walk(path, out);
    }
}

/// Formatter options from the nearest `selu.toml` above `file`.
fn fmt_options(file: &Path) -> selu_fmt::Options {
    let mut dir = file.parent();
    while let Some(d) = dir {
        if let Ok(text) = std::fs::read_to_string(d.join("selu.toml")) {
            let value = toml::from_str::<toml::Value>(&text).ok();
            let get = |key: &str| {
                value
                    .as_ref()
                    .and_then(|v| v.get("format")?.get(key)?.as_integer())
            };
            let defaults = selu_fmt::Options::default();
            return selu_fmt::Options {
                indent: get("indent")
                    .filter(|n| (1..=8).contains(n))
                    .map_or(defaults.indent, |n| n as usize),
                width: get("width")
                    .filter(|n| (40..=400).contains(n))
                    .map_or(defaults.width, |n| n as usize),
            };
        }
        dir = d.parent();
    }
    selu_fmt::Options::default()
}

/// `selu fmt`: format files in place, or check them with `--check`.
fn fmt(paths: &[PathBuf], check: bool) -> Result<(), ExitCode> {
    let mut files = Vec::new();
    if paths.is_empty() {
        fmt_files(Path::new("."), &mut files);
    }
    for p in paths {
        if !p.exists() {
            eprintln!("selu fmt: {} does not exist", p.display());
            return Err(ExitCode::FAILURE);
        }
        fmt_files(p, &mut files);
    }
    let (mut changed, mut failed) = (0, 0);
    for file in &files {
        let text = match std::fs::read_to_string(file) {
            Ok(t) => t,
            Err(e) => {
                eprintln!("selu fmt: cannot read {}: {e}", file.display());
                failed += 1;
                continue;
            }
        };
        match selu_fmt::format(&text, &fmt_options(file)) {
            Ok(out) if out == text => {}
            Ok(out) => {
                changed += 1;
                if check {
                    println!("not formatted: {}", file.display());
                } else if let Err(e) = std::fs::write(file, out) {
                    eprintln!("selu fmt: cannot write {}: {e}", file.display());
                    failed += 1;
                } else {
                    println!("formatted {}", file.display());
                }
            }
            Err(e) => {
                eprintln!("selu fmt: {}: {e}; left unchanged", file.display());
                failed += 1;
            }
        }
    }
    if failed > 0 || (check && changed > 0) {
        return Err(ExitCode::FAILURE);
    }
    if !check && changed == 0 {
        println!("{} file(s) already formatted", files.len());
    }
    Ok(())
}

fn not_yet(cmd: &str, what: &str) -> ExitCode {
    eprintln!("{cmd}: not implemented yet ({what} is planned; see DESIGN.md)");
    ExitCode::from(2)
}

#[derive(Debug, Clone, Copy, clap::ValueEnum)]
enum TestUiArg {
    None,
    Core,
    Full,
}

impl TestUiArg {
    fn to_test_ui(self) -> selu_test::TestUi {
        match self {
            TestUiArg::None => selu_test::TestUi::None,
            TestUiArg::Core => selu_test::TestUi::Core,
            TestUiArg::Full => selu_test::TestUi::Full,
        }
    }
}

fn sim_cmd(options: selu_test::sim_run::SimOptions) -> Result<(), ExitCode> {
    let report = selu_test::sim_run::run_sim(&options);
    if options.json {
        println!("{}", report.to_json());
    } else {
        print!("{}", report.to_human());
    }
    if report.ok {
        Ok(())
    } else {
        Err(ExitCode::FAILURE)
    }
}

fn derive_addon_name(dir: &Path) -> String {
    let resolved = if dir == Path::new(".") {
        std::env::current_dir().unwrap_or_else(|_| dir.to_path_buf())
    } else {
        dir.to_path_buf()
    };
    let raw = resolved
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("MyAddon");
    let mut out = String::new();
    let mut cap_next = true;
    for ch in raw.chars() {
        if ch.is_ascii_alphanumeric() {
            if cap_next {
                out.push(ch.to_ascii_uppercase());
                cap_next = false;
            } else {
                out.push(ch);
            }
        } else if ch == '_' && !out.is_empty() {
            out.push('_');
            cap_next = true;
        } else {
            cap_next = true;
        }
    }
    if out.is_empty() || out.chars().next().is_some_and(|c| c.is_ascii_digit()) {
        format!("Addon{out}")
    } else {
        out
    }
}

fn choose_default_target(dir: &Path, manifest_dir: Option<&Path>) -> String {
    let Ok(manifests) = selu_manifest::resolution::discover(manifest_dir, dir, None) else {
        return "wow".to_string();
    };
    let env = selu_test::client_assets::inspect_environment();
    let installed_products: Vec<&str> = env
        .installs
        .iter()
        .flat_map(|i| i.builds.iter().map(|b| b.product.as_str()))
        .collect();
    for prod in &installed_products {
        if manifests
            .iter()
            .any(|m| !m.fixture && selu_manifest::product(&m.flavour) == *prod)
        {
            return (*prod).to_string();
        }
    }
    let mut non_fixture_products: Vec<&str> = manifests
        .iter()
        .filter(|m| !m.fixture)
        .map(|m| selu_manifest::product(&m.flavour))
        .collect();
    non_fixture_products.sort_unstable();
    non_fixture_products.dedup();
    if non_fixture_products.contains(&"wow") {
        return "wow".to_string();
    }
    if let Some(base) = non_fixture_products
        .iter()
        .copied()
        .find(|p| selu_manifest::base_product(p) == *p)
    {
        return base.to_string();
    }
    if let Some(first) = non_fixture_products.first() {
        return (*first).to_string();
    }
    if let Some(fixture) = manifests.first() {
        return fixture.target_string();
    }
    "wow".to_string()
}

fn init_cmd(
    dir: &Path,
    name_override: Option<&str>,
    target_override: Option<&str>,
    manifest_dir: Option<&Path>,
) -> Result<(), ExitCode> {
    let config_path = dir.join("selu.toml");
    if config_path.exists() {
        eprintln!(
            "selu init: {} already exists; refusing to overwrite",
            config_path.display()
        );
        return Err(ExitCode::FAILURE);
    }
    let name = match name_override {
        Some(n) if !n.trim().is_empty() => n.trim().to_string(),
        Some(_) => {
            eprintln!("selu init: --name must not be empty");
            return Err(ExitCode::FAILURE);
        }
        None => derive_addon_name(dir),
    };
    if !name
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-'))
    {
        eprintln!(
            "selu init: addon name `{name}` must contain only ASCII letters, digits, `_`, or `-`"
        );
        return Err(ExitCode::FAILURE);
    }
    let target = match target_override {
        Some(t) if !t.trim().is_empty() => t.trim().to_string(),
        Some(_) => {
            eprintln!("selu init: --target must not be empty");
            return Err(ExitCode::FAILURE);
        }
        None => choose_default_target(dir, manifest_dir),
    };

    for sub in ["src", "tests"] {
        let p = dir.join(sub);
        std::fs::create_dir_all(&p).map_err(|e| {
            eprintln!("selu init: cannot create {}: {e}", p.display());
            ExitCode::FAILURE
        })?;
    }

    let selu_toml = format!(
        "[addon]\n\
         name = \"{name}\"\n\
         title = \"{name}\"\n\
         notes = \"A World of Warcraft addon written in Selu.\"\n\
         version = \"0.1.0\"\n\
         targets = [\"{target}\"]\n"
    );
    let main_selu = "\
export function greeting(playerName: string = \"adventurer\"): string {\n\
  return `Welcome, ${playerName}!`;\n\
}\n\
\n\
on PLAYER_LOGIN() {\n\
  print(greeting());\n\
}\n";
    let test_selu = "\
import { greeting } from \"../src/main\";\n\
\n\
describe(\"main\", () => {\n\
  test(\"formats the default greeting\", () => {\n\
    expect(greeting()).toBe(\"Welcome, adventurer!\");\n\
    expect(greeting(\"Thrall\")).toBe(\"Welcome, Thrall!\");\n\
  });\n\
\n\
  test(\"prints greeting on login\", () => {\n\
    expect(sim.prints()).toContain(\"Welcome, adventurer!\");\n\
  });\n\
});\n";

    let files = [
        (dir.join("selu.toml"), selu_toml),
        (dir.join("src/main.selu"), main_selu.to_string()),
        (dir.join("tests/main.test.selu"), test_selu.to_string()),
    ];
    for (path, content) in &files {
        std::fs::write(path, content).map_err(|e| {
            eprintln!("selu init: cannot write {}: {e}", path.display());
            ExitCode::FAILURE
        })?;
    }
    println!(
        "initialized Selu project `{name}` in {} (target: {target})",
        dir.display()
    );
    println!("  selu.toml");
    println!("  src/main.selu");
    println!("  tests/main.test.selu");
    println!("next steps: selu check && selu test && selu build");
    Ok(())
}

#[derive(Debug, Serialize)]
struct DoctorProduct {
    product: String,
    display_name: String,
    builds: usize,
    latest_build: String,
    interface: u32,
    fixture: bool,
}

#[derive(Debug, Serialize)]
struct DoctorManifests {
    found: bool,
    dir: Option<String>,
    total_builds: usize,
    products: Vec<DoctorProduct>,
    error: Option<String>,
}

#[derive(Debug, Serialize)]
struct DoctorStudio {
    found: bool,
    path: Option<String>,
    source: Option<String>,
}

#[derive(Debug, Serialize)]
struct DoctorReport {
    ok: bool,
    manifests: DoctorManifests,
    client: selu_test::client_assets::ClientEnvironment,
    studio: DoctorStudio,
    hints: Vec<String>,
}

fn locate_manifest_dir(explicit: Option<&Path>) -> Option<PathBuf> {
    if let Some(p) = explicit {
        return p.is_dir().then(|| p.to_path_buf());
    }
    if let Ok(p) = std::env::var("SELU_MANIFEST_DIR") {
        let p = PathBuf::from(p);
        if p.is_dir() {
            return Some(p);
        }
    }
    let mut dir = std::fs::canonicalize(".").ok();
    while let Some(d) = dir {
        let candidate = d.join("manifests");
        if candidate.is_dir() {
            return Some(candidate);
        }
        dir = d.parent().map(Path::to_path_buf);
    }
    None
}

fn find_studio_with_source() -> Option<(PathBuf, &'static str)> {
    if let Some(path) = std::env::var_os("SELU_STUDIO") {
        let path = PathBuf::from(path);
        return path.is_file().then_some((path, "SELU_STUDIO"));
    }
    let name = format!("selu-studio{}", std::env::consts::EXE_SUFFIX);
    if let Ok(exe) = std::env::current_exe() {
        let beside = exe.with_file_name(&name);
        if beside.is_file() {
            return Some((beside, "sibling"));
        }
    }
    std::env::split_paths(&std::env::var_os("PATH")?)
        .map(|dir| dir.join(&name))
        .find(|p| p.is_file())
        .map(|p| (p, "PATH"))
}

fn norm_display_path(p: &Path) -> String {
    let text = p.to_string_lossy().replace('\\', "/");
    if text.get(..2).is_some_and(|d| d.eq_ignore_ascii_case("D:")) {
        format!("E:{}", &text[2..])
    } else {
        text
    }
}

fn doctor_cmd(json: bool, manifest_dir: Option<&Path>) -> Result<(), ExitCode> {
    let discovered_dir = locate_manifest_dir(manifest_dir);
    let manifests = match selu_manifest::resolution::discover(manifest_dir, Path::new("."), None) {
        Ok(all) => {
            let mut by_product: std::collections::BTreeMap<
                (String, bool),
                Vec<&selu_manifest::Manifest>,
            > = std::collections::BTreeMap::new();
            for m in &all {
                by_product
                    .entry((selu_manifest::product(&m.flavour).to_string(), m.fixture))
                    .or_default()
                    .push(m);
            }
            let products: Vec<DoctorProduct> = by_product
                .into_iter()
                .map(|((product, fixture), list)| {
                    let latest = list
                        .iter()
                        .max_by_key(|m| (m.build.build, m.build))
                        .copied()
                        .expect("non-empty product group");
                    DoctorProduct {
                        display_name: selu_manifest::display_name(&product, &latest.build),
                        product,
                        builds: list.len(),
                        latest_build: latest.build.to_string(),
                        interface: latest.interface,
                        fixture,
                    }
                })
                .collect();
            DoctorManifests {
                found: true,
                dir: discovered_dir.as_deref().map(norm_display_path),
                total_builds: all.len(),
                products,
                error: None,
            }
        }
        Err(d) => DoctorManifests {
            found: false,
            dir: discovered_dir.as_deref().map(norm_display_path),
            total_builds: 0,
            products: Vec::new(),
            error: Some(d.message.clone()),
        },
    };

    let client = selu_test::client_assets::inspect_environment();
    let studio = match find_studio_with_source() {
        Some((path, source)) => DoctorStudio {
            found: true,
            path: Some(norm_display_path(&path)),
            source: Some(source.to_string()),
        },
        None => DoctorStudio {
            found: false,
            path: None,
            source: None,
        },
    };

    let mut hints = Vec::new();
    if !manifests.found {
        hints.push(
            "Pass `--manifest-dir <dir>` or set `SELU_MANIFEST_DIR` to a folder containing target manifests."
                .to_string(),
        );
    }
    if client.installs.is_empty() && !client.ui_source.valid {
        hints.push(
            "No WoW client installation (`.build.info`) or valid Blizzard UI source checkout found; `--ui core` / `--ui full` will fall back to `--ui none`. Set `SELU_UI_SOURCE` or configure Studio's `default_ui_source`."
                .to_string(),
        );
    } else if client.ui_source.configured_path.is_some() && !client.ui_source.valid {
        hints.push(
            "Configured Blizzard UI source is missing `Interface/ui-toc-list.txt`; check `SELU_UI_SOURCE` or `studio.toml`."
                .to_string(),
        );
    }
    if !studio.found {
        hints.push(
            "`selu-studio` not found next to `selu` or on PATH; build it with `cargo build --release -p selu-debug` for `selu debug` and `selu sim --screenshot`."
                .to_string(),
        );
    }

    let report = DoctorReport {
        ok: manifests.found,
        manifests,
        client,
        studio,
        hints,
    };

    if json {
        println!(
            "{}",
            serde_json::to_string_pretty(&report).expect("doctor report always serializes")
        );
    } else {
        if report.manifests.found {
            println!(
                "Manifests: OK ({} builds across {} products{})",
                report.manifests.total_builds,
                report.manifests.products.len(),
                report
                    .manifests
                    .dir
                    .as_deref()
                    .map(|d| format!(" in {d}"))
                    .unwrap_or_default()
            );
            for p in &report.manifests.products {
                println!(
                    "  - {:<20} {} ({} build{}, interface {}{})",
                    p.product,
                    p.latest_build,
                    p.builds,
                    if p.builds == 1 { "" } else { "s" },
                    p.interface,
                    if p.fixture { ", fixture" } else { "" }
                );
            }
        } else {
            println!(
                "Manifests: MISSING ({})",
                report.manifests.error.as_deref().unwrap_or("not found")
            );
        }

        if report.client.installs.is_empty() {
            println!("WoW Installs: none detected");
        } else {
            println!("WoW Installs: {} detected", report.client.installs.len());
            for inst in &report.client.installs {
                let products: Vec<String> = inst
                    .builds
                    .iter()
                    .map(|b| format!("{}@{}", b.product, b.version))
                    .collect();
                println!("  - {} ({})", inst.path, products.join(", "));
            }
        }

        match &report.client.ui_source.configured_path {
            Some(path) => {
                let status = if report.client.ui_source.valid {
                    "OK"
                } else {
                    "INVALID"
                };
                let origin = report
                    .client
                    .ui_source
                    .source
                    .as_deref()
                    .unwrap_or("configured");
                let branch = report
                    .client
                    .ui_source
                    .branch
                    .as_deref()
                    .map(|b| format!(", branch={b}"))
                    .unwrap_or_default();
                println!("Blizzard UI Source: {status} ({path}, via {origin}{branch})");
            }
            None => println!("Blizzard UI Source: not configured (uses installed client CASC)"),
        }

        if report.studio.found {
            println!(
                "Selu Studio: OK ({}, via {})",
                report.studio.path.as_deref().unwrap_or(""),
                report.studio.source.as_deref().unwrap_or("")
            );
        } else {
            println!("Selu Studio: not found");
        }

        if !report.hints.is_empty() {
            println!("Hints:");
            for h in &report.hints {
                println!("  * {h}");
            }
        }
    }

    if report.ok {
        Ok(())
    } else {
        Err(ExitCode::FAILURE)
    }
}

/// `selu test` (docs/SIMULATOR.md decision 11). The runner lives in the
/// `selu-test` crate; until package S4 lands it discovers test files and
/// says that it can't run them yet.
#[allow(clippy::too_many_arguments)]
fn test(
    ui: TestUiArg,
    jobs: usize,
    client_install: Option<PathBuf>,
    no_client_assets: bool,
    project_dir: &Path,
    target: Option<String>,
    filter: Option<String>,
    strict: bool,
    json: bool,
    manifest_dir: Option<PathBuf>,
) -> Result<(), ExitCode> {
    let options = selu_test::RunOptions {
        client_install,
        no_client_assets,
        manifest_dir,
        project_dir: project_dir.to_path_buf(),
        target,
        filter,
        ui: ui.to_test_ui(),
        jobs,
    };
    match selu_test::run(&options) {
        Ok(report) => {
            println!(
                "{}",
                if json {
                    report.to_json()
                } else {
                    report.to_human()
                }
            );
            match if strict {
                report.strict_exit_code()
            } else {
                report.exit_code()
            } {
                0 => Ok(()),
                code => Err(ExitCode::from(code)),
            }
        }
        Err(e) => {
            eprintln!("selu test: {e}");
            Err(ExitCode::from(2))
        }
    }
}

/// `selu debug` (docs/SIMULATOR.md decision 2): build, then start
/// `selu-studio` with the built addon folder. Studio is a separate binary so
/// the compiler doesn't carry GUI dependencies. A failed build still opens
/// the project: Studio shows the errors and loads the addon once it builds.
fn debug(
    project_dir: &Path,
    target: Option<&str>,
    manifest_dir: Option<&Path>,
) -> Result<(), ExitCode> {
    let addon = match build(project_dir, target, manifest_dir) {
        Ok(()) => Some(built_addon(project_dir, target)?),
        Err(_) => {
            eprintln!("selu debug: the build failed; opening the project in Studio anyway");
            None
        }
    };
    let studio = find_studio().ok_or_else(|| {
        eprintln!(
            "selu debug: selu-studio was not found next to selu or on the PATH; \
             build it with `cargo build --release -p selu-debug` and put it beside selu"
        );
        ExitCode::FAILURE
    })?;
    let mut cmd = std::process::Command::new(&studio);
    if let Some(addon) = &addon {
        cmd.arg("--manifest")
            .arg(selu_manifest::resolution::compiled_manifest_path(addon));
    }
    if let Some(dir) = manifest_dir {
        cmd.arg("--manifest-dir").arg(dir);
    }
    if let Some(t) = target {
        cmd.arg("--target").arg(t);
    }
    // Lets Studio rebuild on save with this same compiler.
    cmd.arg("--project").arg(project_dir);
    if let Ok(selu) = std::env::current_exe() {
        cmd.arg("--selu").arg(selu);
    }
    if let Some(addon) = &addon {
        cmd.arg(addon);
    }
    let status = cmd.status().map_err(|e| {
        eprintln!("selu debug: cannot start {}: {e}", studio.display());
        ExitCode::FAILURE
    })?;
    match status.code() {
        Some(0) => Ok(()),
        Some(code) => Err(ExitCode::from(u8::try_from(code).unwrap_or(1))),
        None => Err(ExitCode::FAILURE),
    }
}

/// The built addon folder under `dist/`: the only one, or the one for the
/// `--target` flavour when the project builds several.
fn built_addon(project_dir: &Path, target: Option<&str>) -> Result<PathBuf, ExitCode> {
    let dist = project_dir.join("dist");
    let mut found: Vec<PathBuf> = std::fs::read_dir(&dist)
        .map_err(|e| {
            eprintln!("selu debug: cannot read {}: {e}", dist.display());
            ExitCode::FAILURE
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
    if let Some(flavour) = target.and_then(|t| t.split('@').next())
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
        0 => {
            eprintln!("selu debug: no built addon folder under {}", dist.display());
            Err(ExitCode::FAILURE)
        }
        _ => {
            let names: Vec<_> = found
                .iter()
                .filter_map(|p| p.file_name()?.to_str())
                .collect();
            eprintln!(
                "selu debug: several built targets ({}); pick one with --target",
                names.join(", ")
            );
            Err(ExitCode::FAILURE)
        }
    }
}

/// `$SELU_STUDIO` if set (it must exist), else `selu-studio` beside `selu`,
/// else on the path.
fn find_studio() -> Option<PathBuf> {
    if let Some(path) = std::env::var_os("SELU_STUDIO") {
        let path = PathBuf::from(path);
        return path.is_file().then_some(path);
    }
    let name = format!("selu-studio{}", std::env::consts::EXE_SUFFIX);
    let beside = std::env::current_exe().ok()?.with_file_name(&name);
    if beside.is_file() {
        return Some(beside);
    }
    std::env::split_paths(&std::env::var_os("PATH")?)
        .map(|dir| dir.join(&name))
        .find(|p| p.is_file())
}

/// Manifest discovery: `--manifest-dir`, `$SELU_MANIFEST_DIR`, then the
/// nearest `manifests/` folder walking up from the project and the cwd.
///
/// With `flavours`, only the folders those flavours need are read
/// (`<dir>/<flavour>/` plus the small `fixtures/`), instead of every
/// client's manifest (tens of MB of JSON). If a flavour has no folder of its
/// own, everything is read, so "unknown target" errors still list every
/// known flavour.
fn targets(manifest_dir: Option<&Path>) -> Result<(), ExitCode> {
    let manifests = find_manifests(manifest_dir, Path::new("."), None)?;
    for m in &manifests {
        println!(
            "{}  -  {} (interface {}{})",
            m.target_string(),
            selu_manifest::display_name(&m.flavour, &m.build),
            m.interface,
            if m.fixture { ", test fixture" } else { "" }
        );
    }
    Ok(())
}

fn update_targets(
    manifest_dir: Option<&Path>,
    products: &[String],
    yes: bool,
) -> Result<(), ExitCode> {
    let project = Path::new(".");
    let manifests = find_manifests(manifest_dir, project, None)?;
    let result = selu_manifest::lock::Lock::read(project)
        .and_then(|mut lock| lock.update(project, &manifests, products, yes));
    match result {
        Ok(report) => {
            print!("{report}");
            Ok(())
        }
        Err(e) => {
            eprintln!("selu: {e}");
            Err(ExitCode::FAILURE)
        }
    }
}

//! Integration tests for AI-agent CLI commands (`check --json`, `build --json`,
//! `sim`, `init`, `doctor`, and `--help`).

mod common;
use common::BoundedCommand;
use serde_json::Value;
use std::path::{Path, PathBuf};
use std::process::Command;

fn repo() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

fn temp_dir(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("selu-agent-cli-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

fn hello_copy(tag: &str) -> PathBuf {
    let dir = temp_dir(tag);
    std::fs::create_dir_all(dir.join("src")).unwrap();
    let example = repo().join("examples/hello");
    std::fs::copy(example.join("selu.toml"), dir.join("selu.toml")).unwrap();
    for entry in std::fs::read_dir(example.join("src")).unwrap() {
        let path = entry.unwrap().path();
        std::fs::copy(&path, dir.join("src").join(path.file_name().unwrap())).unwrap();
    }
    dir
}

fn run_selu(args: &[&str]) -> std::process::Output {
    Command::new(env!("CARGO_BIN_EXE_selu"))
        .args(args)
        .bounded_output()
        .unwrap()
}

#[test]
fn check_json_emits_structured_diagnostics_for_clean_and_broken_projects() {
    let dir = hello_copy("check-json");
    let manifests = repo().join("manifests");

    let out = run_selu(&[
        "check",
        dir.to_str().unwrap(),
        "--manifest-dir",
        manifests.to_str().unwrap(),
        "--json",
    ]);
    assert!(
        out.status.success(),
        "stdout={} stderr={}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    let json: Value = serde_json::from_slice(&out.stdout).expect("valid JSON on stdout");
    assert_eq!(json["ok"], true);
    assert_eq!(json["command"], "check");
    assert_eq!(json["project"], "Hello");
    assert_eq!(json["error_count"], 0);
    assert!(json.get("outputs").is_none());
    assert!(
        json["targets"]
            .as_array()
            .is_some_and(|t| t.iter().any(|v| v == "wowf@1.0.0.1000")),
        "{json}"
    );

    // Introduce a type error and verify structured diagnostic fields.
    std::fs::write(
        dir.join("src/main.selu"),
        "const x: number = \"not a number\";\n",
    )
    .unwrap();
    let out = run_selu(&[
        "check",
        dir.to_str().unwrap(),
        "--manifest-dir",
        manifests.to_str().unwrap(),
        "--json",
    ]);
    assert!(!out.status.success());
    let json: Value = serde_json::from_slice(&out.stdout).expect("valid JSON on error");
    assert_eq!(json["ok"], false);
    assert_eq!(json["command"], "check");
    assert!(json["error_count"].as_u64().unwrap_or(0) >= 1, "{json}");
    let diags = json["diagnostics"].as_array().unwrap();
    let err = diags
        .iter()
        .find(|d| d["severity"] == "error")
        .expect("at least one error diagnostic");
    assert!(err["code"].as_str().is_some(), "{err}");
    assert_eq!(err["file"], "main.selu");
    assert_eq!(err["line"], 1);
    assert!(err["column"].as_u64().unwrap_or(0) >= 1, "{err}");
    assert_eq!(err["target"], "wowf@1.0.0.1000");

    // Missing selu.toml still emits valid JSON.
    let empty = temp_dir("check-json-missing");
    let out = run_selu(&["check", empty.to_str().unwrap(), "--json"]);
    assert!(!out.status.success());
    let json: Value = serde_json::from_slice(&out.stdout).expect("valid JSON when missing toml");
    assert_eq!(json["ok"], false);
    assert_eq!(json["error_count"], 1);
    let _ = std::fs::remove_dir_all(&dir);
    let _ = std::fs::remove_dir_all(&empty);
}

#[test]
fn build_json_emits_outputs_and_warnings_without_mixing_human_text() {
    let dir = hello_copy("build-json");
    let manifests = repo().join("manifests");
    let mut main = std::fs::read_to_string(dir.join("src/main.selu")).unwrap();
    main.push_str(
        "\nexport const missingSound = \"Interface\\\\AddOns\\\\Hello\\\\Sounds\\\\Ping.ogg\";\n",
    );
    std::fs::write(dir.join("src/main.selu"), main).unwrap();

    let out = run_selu(&[
        "build",
        dir.to_str().unwrap(),
        "--manifest-dir",
        manifests.to_str().unwrap(),
        "--json",
    ]);
    assert!(
        out.status.success(),
        "stdout={} stderr={}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    let stdout = String::from_utf8_lossy(&out.stdout);
    let json: Value = serde_json::from_str(&stdout).expect("pure JSON stdout");
    assert_eq!(json["ok"], true);
    assert_eq!(json["command"], "build");
    assert_eq!(json["project"], "Hello");
    assert_eq!(json["error_count"], 0);
    assert_eq!(json["warning_count"], 1, "{json}");
    let outputs = json["outputs"].as_array().expect("outputs array");
    assert_eq!(outputs.len(), 1);
    assert_eq!(outputs[0]["target"], "wowf@1.0.0.1000");
    assert!(
        outputs[0]["dir"]
            .as_str()
            .is_some_and(|d| d.ends_with("/dist/Hello")),
        "{outputs:?}"
    );
    assert!(
        json["diagnostics"]
            .as_array()
            .unwrap()
            .iter()
            .any(|d| d["severity"] == "warning" && d["code"] == "SELU0504"),
        "{json}"
    );
    assert!(dir.join("dist/Hello/Hello.toc").is_file());

    // Non-JSON mode keeps human output intact.
    let human = run_selu(&[
        "build",
        dir.to_str().unwrap(),
        "--manifest-dir",
        manifests.to_str().unwrap(),
    ]);
    assert!(human.status.success());
    let human_stdout = String::from_utf8_lossy(&human.stdout);
    assert!(
        human_stdout.contains("target wowf@1.0.0.1000"),
        "{human_stdout}"
    );
    assert!(human_stdout.contains("built Hello ->"), "{human_stdout}");

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn sim_runs_plain_lua_addon_with_slash_eval_scenario_and_error_detection() {
    let root = temp_dir("sim-lua");
    let addon = root.join("SynthLua");
    std::fs::create_dir_all(&addon).unwrap();
    std::fs::write(
        addon.join("SynthLua.toc"),
        "## Interface: 11509\n\
         ## Title: SynthLua\n\
         main.lua\n",
    )
    .unwrap();
    std::fs::write(
        addon.join("main.lua"),
        r#"
PingCount = 0
LastPing = ""
local frame = CreateFrame("Frame", "SynthLuaFrame", UIParent)
frame:SetSize(120, 40)
frame:SetPoint("CENTER")
frame:Show()
frame:RegisterEvent("PLAYER_LOGIN")
frame:SetScript("OnEvent", function(self, event)
  if event == "PLAYER_LOGIN" then
    print("SynthLua booted in " .. (GetRealZoneText() or ""))
  end
end)
SLASH_SYNTHPING1 = "/ping"
SlashCmdList["SYNTHPING"] = function(msg)
  PingCount = PingCount + 1
  LastPing = msg
  print("pong:" .. msg)
  if msg == "boom" then
    error("synthetic slash failure")
  end
end
"#,
    )
    .unwrap();
    let scenario = root.join("scenario.toml");
    std::fs::write(&scenario, "zone = \"Elwynn Forest\"\nmoney = 12345\n").unwrap();
    let manifests = repo().join("manifests");

    // Clean run with --scenario, repeatable + `;`-separated --slash, --eval, --assert-clean, --json.
    let out = run_selu(&[
        "sim",
        addon.to_str().unwrap(),
        "--manifest-dir",
        manifests.to_str().unwrap(),
        "--ui",
        "none",
        "--scenario",
        scenario.to_str().unwrap(),
        "--slash",
        "/ping alpha",
        "--slash",
        "/ping beta;/ping gamma",
        "--eval",
        "{ count = PingCount, last = LastPing, money = GetMoney(), shown = SynthLuaFrame:IsShown() }",
        "--assert-clean",
        "--json",
    ]);
    assert!(
        out.status.success(),
        "stdout={} stderr={}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    let json: Value = serde_json::from_slice(&out.stdout).expect("valid sim JSON");
    assert_eq!(json["ok"], true, "{json}");
    assert_eq!(json["addon"], "SynthLua");
    assert_eq!(json["kind"], "lua");
    assert_eq!(json["ui_mode"], "none");
    assert!(
        json["target"]
            .as_str()
            .is_some_and(|t| t.starts_with("wow_classic_era@")),
        "expected Interface 11509 to infer wow_classic_era, got: {json}"
    );
    assert_eq!(json["load_errors"].as_array().unwrap().len(), 0);
    assert_eq!(json["startup_errors"].as_array().unwrap().len(), 0);
    assert_eq!(json["ui_errors"].as_array().unwrap().len(), 0);
    let prints = json["prints"].as_array().unwrap();
    assert!(
        prints
            .iter()
            .any(|p| p == "SynthLua booted in Elwynn Forest"),
        "{prints:?}"
    );
    assert!(prints.iter().any(|p| p == "pong:alpha"), "{prints:?}");
    assert!(prints.iter().any(|p| p == "pong:beta"), "{prints:?}");
    assert!(prints.iter().any(|p| p == "pong:gamma"), "{prints:?}");
    assert_eq!(json["eval_result"]["count"], 3);
    assert_eq!(json["eval_result"]["last"], "gamma");
    assert_eq!(json["eval_result"]["money"], 12345);
    assert_eq!(json["eval_result"]["shown"], true);
    assert!(json["regions"]["total"].as_u64().unwrap_or(0) >= 1);
    assert!(json["screenshot"].is_null());

    // Error detection: trigger a Lua error inside a slash command with --assert-clean.
    let err_out = run_selu(&[
        "sim",
        addon.to_str().unwrap(),
        "--manifest-dir",
        manifests.to_str().unwrap(),
        "--ui",
        "none",
        "--slash",
        "/ping boom",
        "--assert-clean",
        "--json",
    ]);
    assert!(
        !err_out.status.success(),
        "expected non-zero exit on Lua error"
    );
    let err_json: Value = serde_json::from_slice(&err_out.stdout).expect("valid error JSON");
    assert_eq!(err_json["ok"], false, "{err_json}");
    assert!(
        err_json["ui_errors"].as_array().unwrap().iter().any(|e| e
            .as_str()
            .is_some_and(|s| s.contains("synthetic slash failure"))),
        "{err_json}"
    );

    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn sim_builds_and_runs_selu_project() {
    let dir = hello_copy("sim-selu");
    let manifests = repo().join("manifests");
    let out = run_selu(&[
        "sim",
        dir.to_str().unwrap(),
        "--build",
        "--manifest-dir",
        manifests.to_str().unwrap(),
        "--ui",
        "none",
        "--assert-clean",
        "--json",
    ]);
    assert!(
        out.status.success(),
        "stdout={} stderr={}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    let json: Value = serde_json::from_slice(&out.stdout).expect("valid selu sim JSON");
    assert_eq!(json["ok"], true, "{json}");
    assert_eq!(json["addon"], "Hello");
    assert_eq!(json["kind"], "selu");
    assert_eq!(json["target"], "wowf@1.0.0.1000");
    assert!(
        json["prints"]
            .as_array()
            .unwrap()
            .iter()
            .any(|p| p == "Welcome, adventurer!"),
        "{json}"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn init_scaffolds_project_that_checks_builds_and_tests_and_refuses_overwrite() {
    let dir = temp_dir("init-project");
    let manifests = repo().join("manifests");

    let out = run_selu(&[
        "init",
        dir.to_str().unwrap(),
        "--name",
        "ScaffoldDemo",
        "--target",
        "wowf@1.0.0.1000",
        "--manifest-dir",
        manifests.to_str().unwrap(),
    ]);
    assert!(
        out.status.success(),
        "stdout={} stderr={}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(dir.join("selu.toml").is_file());
    assert!(dir.join("src/main.selu").is_file());
    assert!(dir.join("tests/main.test.selu").is_file());

    // Refuses to overwrite existing selu.toml.
    let second = run_selu(&["init", dir.to_str().unwrap()]);
    assert!(!second.status.success());
    assert!(
        String::from_utf8_lossy(&second.stderr).contains("already exists"),
        "{}",
        String::from_utf8_lossy(&second.stderr)
    );

    // Check, build, and test the scaffolded project.
    let check_out = run_selu(&[
        "check",
        dir.to_str().unwrap(),
        "--manifest-dir",
        manifests.to_str().unwrap(),
        "--json",
    ]);
    assert!(
        check_out.status.success(),
        "{}",
        String::from_utf8_lossy(&check_out.stdout)
    );
    let check_json: Value = serde_json::from_slice(&check_out.stdout).unwrap();
    assert_eq!(check_json["ok"], true);
    assert_eq!(check_json["project"], "ScaffoldDemo");

    let build_out = run_selu(&[
        "build",
        dir.to_str().unwrap(),
        "--manifest-dir",
        manifests.to_str().unwrap(),
        "--json",
    ]);
    assert!(
        build_out.status.success(),
        "{}",
        String::from_utf8_lossy(&build_out.stdout)
    );
    let build_json: Value = serde_json::from_slice(&build_out.stdout).unwrap();
    assert_eq!(build_json["ok"], true);
    assert!(dir.join("dist/ScaffoldDemo/ScaffoldDemo.toc").is_file());

    let test_out = run_selu(&[
        "test",
        "--ui",
        "none",
        dir.to_str().unwrap(),
        "--manifest-dir",
        manifests.to_str().unwrap(),
        "--json",
    ]);
    assert!(
        test_out.status.success(),
        "stdout={} stderr={}",
        String::from_utf8_lossy(&test_out.stdout),
        String::from_utf8_lossy(&test_out.stderr)
    );
    let test_report: selu_test::Report = serde_json::from_slice(&test_out.stdout).unwrap();
    assert_eq!(test_report.failed(), 0);
    assert_eq!(test_report.results.len(), 2);

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn doctor_json_and_help_text_are_clean() {
    let manifests = repo().join("manifests");
    let out = run_selu(&[
        "doctor",
        "--manifest-dir",
        manifests.to_str().unwrap(),
        "--json",
    ]);
    assert!(
        out.status.success(),
        "stdout={} stderr={}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    let json: Value = serde_json::from_slice(&out.stdout).expect("valid doctor JSON");
    assert_eq!(json["ok"], true);
    assert_eq!(json["manifests"]["found"], true);
    assert!(
        json["manifests"]["products"]
            .as_array()
            .is_some_and(|p| !p.is_empty()),
        "{json}"
    );
    assert!(json["client"]["installs"].is_array());
    assert!(json["studio"]["found"].is_boolean());
    assert!(json["hints"].is_array());

    // Help text must not contain stale `(window not implemented yet)`.
    let help = run_selu(&["--help"]);
    assert!(help.status.success());
    let help_text = String::from_utf8_lossy(&help.stdout);
    assert!(
        !help_text.contains("window not implemented yet"),
        "stale help text still present:\n{help_text}"
    );
    assert!(help_text.contains("sim"), "{help_text}");
    assert!(help_text.contains("init"), "{help_text}");
    assert!(help_text.contains("doctor"), "{help_text}");
}

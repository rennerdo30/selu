# AI-Agent Workflow Guide

This guide covers the fast, deterministic CLI and visual-automation workflows for
AI agents developing or validating World of Warcraft addons with Selu — both
**Selu projects** (`selu.toml`) and **plain Lua addons** (`*.toc`).

Every tool in this guide supports all World of Warcraft products (`wow`, `wowf`,
`wow_classic`, `wow_classic_era`, `wow_anniversary`, `wow_classic_titan`, and
their PTR/beta channels) and reads Blizzard UI/assets at runtime from a local
client install rather than bundling game files.

---

## 1. Environment Check (`selu doctor --json`)

Run `selu doctor --json` once at the start of a session to verify manifests,
local client installs, UI source overrides, and the sibling `selu-studio` binary:

```bash
selu doctor --json
# Or point explicitly to a manifest store:
selu doctor --manifest-dir path/to/manifests --json
```

### `selu doctor --json` output

```json
{
  "ok": true,
  "manifests": {
    "found": true,
    "dir": "/path/to/manifests",
    "total_builds": 17,
    "products": [
      {
        "product": "wow",
        "display_name": "World of Warcraft 12.1.5",
        "builds": 2,
        "latest_build": "12.1.5.70783",
        "interface": 120105,
        "fixture": false
      }
    ],
    "error": null
  },
  "client": {
    "disable_client_assets": false,
    "no_client_env": false,
    "studio_settings_found": false,
    "studio_client_install": null,
    "installs": [
      {
        "path": "/path/to/World of Warcraft",
        "builds": [
          { "product": "wow", "version": "12.1.5.70783", "active": true }
        ]
      }
    ],
    "ui_source": {
      "configured_path": null,
      "source": null,
      "valid": false,
      "branch": null
    }
  },
  "studio": {
    "found": true,
    "path": "/path/to/selu-studio",
    "source": "sibling"
  },
  "hints": []
}
```

### Troubleshooting checklist

| Symptom in `selu doctor --json` | Fix |
|---|---|
| `manifests.found: false` | Pass `--manifest-dir <dir>` or set `SELU_MANIFEST_DIR` to the folder holding your manifest store (`manifests/`). |
| `client.installs: []` | Pass `--client-install <root>` (the folder containing `.build.info`) or run pure logic checks with `--ui none --no-client-assets`. |
| `client.ui_source.valid: false` | When using a local `wow-ui-source` checkout instead of an installed client, set `SELU_UI_SOURCE` (or Studio's `default_ui_source`) to the checkout root and ensure its branch matches the target product. |
| `studio.found: false` | Build `selu-studio` beside `selu`, add it to `PATH`, or set `SELU_STUDIO=/path/to/selu-studio`. Required for `selu sim --screenshot`, `selu debug`, and `selu-studio --mcp` / `--agent`. |

---

## 2. Selu Project Inner Loop

For a typed Selu addon (`selu.toml`), keep feedback tight and machine-readable:

```bash
# 1. Scaffold a new project (refuses to overwrite an existing selu.toml)
selu init my-addon --name MyAddon --target wow

# 2. Type-check & target-check without emitting Lua
selu check my-addon --json

# 3. Run focused simulator unit tests (use --ui none for fast pure-logic loops)
selu test my-addon --filter "prices" --ui none --json
selu test my-addon --ui core --json

# 4. Build dist/<Addon>/ (Lua 5.1, .toc, source maps)
selu build my-addon --json

# 5. Headless simulator smoke test (or add --screenshot shot.png for one-shot render)
selu sim my-addon --ui core --slash "/myaddon" --assert-clean --json

# 6. Interactive visual verification (hover, click, drag, repeated screenshots)
#    Drive selu-studio --mcp (recommended) or selu-studio --agent (see Section 4).
```

### `selu init`

```bash
selu init [dir] [--name <AddonName>] [--target <product>] [--manifest-dir <dir>]
```

- Creates `selu.toml`, `src/main.selu`, and `tests/main.test.selu` that pass
  `selu check`, `selu test`, and `selu build` immediately.
- Refuses to overwrite an existing `selu.toml` (exits `1`).
- When `--target` is omitted, selects from installed client products matching
  stored manifests, else stored non-fixture products, else fixture/retail.

### `selu check --json` and `selu build --json`

```bash
selu check [path] [--target <spec>] [--manifest-dir <dir>] [--json]
selu build [path] [--target <spec>] [--manifest-dir <dir>] [--json]
```

With `--json`, stdout receives one JSON object (no mixed human output); exit
code is `0` when `ok` is `true`, `1` otherwise.

```json
{
  "ok": false,
  "command": "check",
  "project": "MyAddon",
  "targets": ["wow@12.1.5.70783"],
  "diagnostics": [
    {
      "severity": "error",
      "code": "SELU0101",
      "message": "expected `;`",
      "file": "src/main.selu",
      "line": 12,
      "column": 24,
      "help": "Selu requires semicolons at the end of statements",
      "target": "wow@12.1.5.70783"
    }
  ],
  "error_count": 1,
  "warning_count": 0
}
```

On `selu build --json`, an `outputs` array is also included:

```json
{
  "ok": true,
  "command": "build",
  "project": "MyAddon",
  "targets": ["wow@12.1.5.70783"],
  "diagnostics": [],
  "error_count": 0,
  "warning_count": 0,
  "outputs": [
    { "target": "wow@12.1.5.70783", "dir": "/path/to/my-addon/dist/MyAddon" }
  ]
}
```

- `outputs` is present on `build` and omitted on `check`.
- `severity` is `"error"`, `"warning"`, or `"note"`. `code`, `file`, `line`,
  `column`, `help`, and `target` may be `null`.

### `selu test --json`

```bash
selu test [path] [--target <spec>] [--manifest-dir <dir>] [--filter <text>] \
  [--ui core|full|none] [--jobs <n>] [--strict] \
  [--client-install <root>] [--no-client-assets] [--json]
```

Emits `selu_test::Report` on stdout:

```json
{
  "target": "wow@12.1.5.70783",
  "results": [
    {
      "file": "tests/main.test.selu",
      "path": ["prices", "adds prices"],
      "status": "passed",
      "not_simulated": [],
      "replay": null
    }
  ]
}
```

- `status` is `"passed"`, `"failed"` (adds `message` and source-mapped
  `location`), or `"skipped"`.
- Exit codes: `0` all passed, `1` test failure (or `--strict` gap/empty
  selection), `2` usage, config, discovery, or build error.
- See [docs/lang/testing.md](lang/testing.md) for all `sim.*` helpers and
  scenario fixtures.

### Language boundary reminders for Selu projects

- Never add plain `.lua` files, `*.d.selu` files, `declare global`, or
  `_G[dynamicName]` to a Selu project. Every WoW API comes from the target
  manifest.
- To talk to another Lua addon (for example LibStub or Questie), use the
  checked other-addon boundary documented in [docs/lang/addons.md](lang/addons.md).

---

## 3. Plain Lua Addon Validation Loop (`selu sim`)

`selu sim` works on **both** plain Lua addon folders (`*.toc`) and Selu project
folders (`selu.toml`):

```bash
# Validate a plain Lua addon against Blizzard's real Core UI
selu sim path/to/MyLuaAddon --ui core --assert-clean --json

# Run slash commands and inspect live Lua state in-process (fast, no GUI)
selu sim path/to/MyLuaAddon --ui core \
  --slash "/myaddon" --eval "MyAddonFrame:IsShown()" \
  --assert-clean --json

# Compile a Selu project first, then simulate and capture a one-shot screenshot
selu sim path/to/my-selu-project --build --ui core \
  --slash "/myaddon" --screenshot /tmp/myaddon.png --assert-clean --json
```

### `selu sim` flags

| Flag | Description |
|---|---|
| `[path]` | Addon or Selu project folder (default: `.`). Auto-detects `selu.toml` (`kind: "selu"`) vs `*.toc` (`kind: "lua"`). |
| `--build` | Compile a Selu project before simulating (ignored for plain Lua addons). |
| `--target <product[@build]>` | Override target manifest. If omitted, inferred from `selu.lock`/`selu.toml`/compiled snapshot (Selu) or `## Interface:` + TOC suffixes against stored manifests across all WoW products (plain Lua). |
| `--manifest-dir <dir>` | Manifest store directory (auto-discovered if omitted). |
| `--ui core\|full\|none` | Blizzard UI mode (default: `core`). |
| `--client-install <root>` | WoW install root containing `.build.info`. |
| `--no-client-assets` | Disable local client asset discovery and CASC loading. |
| `--scenario <toml>` | World `Scenario` TOML applied before login (see [docs/SIMULATOR.md](SIMULATOR.md)). |
| `--slash <cmd>` | Slash command(s) run after login (repeatable or `;`-separated). |
| `--eval <lua>` | Lua expression or statement chunk evaluated after slash commands. |
| `--advance <seconds>` | Simulated seconds to advance after login (default: `1.0`). |
| `--post-slash-advance <seconds>` | Simulated seconds to advance after `--slash` (default: `0.5` when `--slash` is used). |
| `--screenshot <png>` | Capture a rendered PNG via sibling `selu-studio` (one-shot). For multiple interactive screenshots, use `selu-studio --mcp` or `--agent` instead. |
| `--assert-clean` | Exit non-zero if any `load_errors`, `startup_errors`, `ui_errors`, or Lua errors occurred. |
| `--json` | Emit one pure JSON report object on stdout. |

### `selu sim --json` output

```json
{
  "ok": true,
  "addon": "MyAddon",
  "kind": "lua",
  "target": "wowf@1.60.1.70790",
  "ui_mode": "core",
  "load_errors": [],
  "startup_errors": [],
  "ui_errors": [],
  "prints": [],
  "logs": [],
  "eval_result": "true",
  "missing_natives": [
    { "name": "SomeUnmodeledApi", "count": 1 }
  ],
  "regions": { "total": 42854, "visible": 637 },
  "screenshot": null
}
```

When `--screenshot` is omitted, `selu sim` runs entirely in-process via
`selu-sim` with zero GUI overhead.

---

## 4. Persistent Interactive Visual Driver (`selu-studio --mcp` & `--agent`)

When you need to hover buttons, click tabs, drag frames, inspect the live frame
tree, or take multiple GPU-rendered screenshots without paying a cold boot each
time, run `selu-studio` in persistent off-screen mode.

### CLI syntax

```bash
selu-studio \
  [--target product@build] \
  [--manifest-dir dir | --manifest snapshot] \
  [--project dir --selu exe] \
  [--ui core|full|none] \
  [--scenario toml] \
  [--headless | --agent | --mcp] \
  [--no-client-assets | --client-install root] \
  [<addon folder>...]
```

- `--headless`, `--agent`, and `--mcp` are mutually exclusive.
- `--agent` and `--mcp` run Studio's real off-screen GPU renderer (1600×980) in
  a persistent process, can start with zero addon arguments, and load or switch
  addons dynamically via `selu_launch`.
- **Stdout hygiene:** in `--mcp` and `--agent` modes, all logs and diagnostics
  go to `stderr`; `stdout` carries strictly protocol JSON.

### MCP server configuration (`selu-studio --mcp`)

`selu-studio --mcp` speaks stdio JSON-RPC 2.0 (`initialize`,
`notifications/initialized`, `ping`, `tools/list`, `tools/call`) with zero
external dependencies.

#### Claude Code

Add via CLI:

```bash
claude mcp add selu-studio -- selu-studio --mcp
```

Or in `.mcp.json` (project root):

```json
{
  "mcpServers": {
    "selu-studio": {
      "command": "selu-studio",
      "args": ["--mcp"]
    }
  }
}
```

#### Codex (`~/.codex/config.toml`)

```toml
[mcp_servers.selu-studio]
command = "selu-studio"
args = ["--mcp"]
```

#### Antigravity / T3 Code / generic MCP client config

```json
{
  "mcpServers": {
    "selu-studio": {
      "command": "/path/to/selu-studio",
      "args": ["--mcp", "--manifest-dir", "/path/to/manifests"]
    }
  }
}
```

> **Tip:** Passing `--manifest-dir` or `--client-install` in `args` is optional;
> you can also pass `manifest_dir` and `client_install` per call in
> `selu_launch`.

### `--agent` JSON-lines protocol

For shell scripts or agents without an MCP client, pipe newline-delimited JSON
to `selu-studio --agent`:

**Request envelope** (`method`/`command` are accepted aliases for `tool`;
`params`/`args` are accepted aliases for `arguments`; `id` is optional):

```json
{"id": 1, "tool": "selu_launch", "arguments": {"path": "path/to/MyAddon", "ui_mode": "core"}}
```

**Response envelope:**

```json
{"id": 1, "ok": true, "result": {"ok": true, "addon": "MyAddon", "kind": "lua", "target": "wowf@1.60.1.70790", "ui_mode": "core", "load_errors": [], "startup_errors": [], "regions_count": 637}}
```

On failure:

```json
{"id": 1, "ok": false, "error": "frame not found: MissingButton", "result": {"ok": false}}
```

**Example multi-step `--agent` session (hover, screenshot, slash, screenshot, close):**

```bash
cat <<'EOF' | selu-studio --agent
{"id":1,"tool":"selu_launch","arguments":{"path":"path/to/MyAddon","ui_mode":"core"}}
{"id":2,"tool":"selu_input","arguments":{"action":"hover","frame":"MyAddonMinimapButton"}}
{"id":3,"tool":"selu_screenshot","arguments":{"path":"/tmp/hover.png"}}
{"id":4,"tool":"selu_slash","arguments":{"commands":["/myaddon"],"advance_seconds":0.3}}
{"id":5,"tool":"selu_screenshot","arguments":{"path":"/tmp/panel.png"}}
{"id":6,"tool":"selu_logs","arguments":{"clear":true}}
{"id":7,"tool":"selu_close","arguments":{}}
EOF
```

---

## 5. Tool Reference (`--mcp` & `--agent`)

All 11 tools share identical names, input schemas, and return shapes across
`selu-studio --mcp` and `selu-studio --agent`.

### `selu_launch`

Load or switch an addon and UI mode, run login, and settle the initial snapshot.
Accepts plain `.toc` Lua addon folders, built `dist/<Addon>` folders, or Selu
project roots (auto-resolves `dist/<Addon>` or invokes sibling `selu build`
when `build: true` or unbuilt).

- **Arguments:**
  - `path` (string, required): Path to the addon folder or Selu project root.
  - `target` (string, optional): Target product or pin, e.g. `wowf@1.60.1.70790` (inferred if omitted).
  - `ui_mode` (string, optional): `"core"` (default), `"full"`, or `"none"`.
  - `manifest_dir` (string, optional): Manifest store directory.
  - `client_install` (string, optional): WoW install root containing `.build.info`.
  - `no_client_assets` (boolean, optional, default `false`): Disable client assets.
  - `scenario_file` (string, optional): Scenario TOML file applied before login.
  - `build` (boolean, optional, default `false`): Force `selu build` for Selu projects before loading.
  - `advance_seconds` (number, optional, default `0.5`): Post-login settle time.
- **Returns:**
  `{ ok, addon, addon_dir, kind: "selu" | "lua", target, ui_mode, load_errors, startup_errors, regions_count }`

### `selu_slash`

Execute one or more registered slash commands in order.

- **Arguments:**
  - `commands` (string[], required): Slash commands, e.g. `["/myaddon"]`.
  - `advance_seconds` (number, optional, default `0.2`): Settle time after commands.
- **Returns:**
  `{ ok, commands_run, time, errors, prints, regions_count }`

### `selu_input`

Drive real mouse, wheel, drag, and keyboard input through the simulator's
native hit-testing and focus rules. Prefer `frame` / `to_frame` over hardcoded
pixel coordinates whenever a frame has a name — the driver resolves its live
snapshot center automatically.

- **Arguments:**
  - `action` (string, required): `"hover"`, `"click"`, `"mouse_down"`, `"mouse_up"`, `"drag"`, `"wheel"`, `"key"`, or `"type_text"`.
  - `frame` (string, optional): Named frame to target (resolves live center).
  - `x`, `y` (number, optional): Explicit UIParent coordinates.
  - `offset_x`, `offset_y` (number, optional, default `0`): Offset added to the resolved point.
  - `to_frame` (string, optional): Destination named frame for `"drag"`.
  - `to_x`, `to_y` (number, optional): Explicit destination coordinates for `"drag"`.
  - `dx`, `dy` (number, optional): Relative delta for `"drag"`.
  - `button` (string, optional, default `"LeftButton"`): Mouse button (`"LeftButton"`, `"RightButton"`, `"MiddleButton"`, etc.).
  - `delta` (number, optional, default `1.0`): Scroll wheel delta for `"wheel"`.
  - `key` (string, optional): Key name for `"key"`.
  - `down` (boolean, optional): Key press/release state for `"key"`.
  - `text` (string, optional): Text payload for `"type_text"`.
  - `advance_seconds` (number, optional, default `0.05`): Settle time after input.
- **Returns:**
  `{ ok, action, resolved_point, frame, errors, prints, regions_count }`

### `selu_fire`

Dispatch a WoW event into the live session.

- **Arguments:**
  - `event` (string, required): Event name, e.g. `"PLAYER_REGEN_DISABLED"`.
  - `args` (`(string | number | boolean | null)[]`, optional): Event payload arguments.
  - `advance_seconds` (number, optional, default `0.0`): Settle time after dispatch.
- **Returns:**
  `{ ok, event, errors, prints, regions_count }`

### `selu_advance_time`

Advance the simulated game clock (triggers `OnUpdate`, `C_Timer`, animations).

- **Arguments:**
  - `seconds` (number, required): Simulated seconds to advance.
- **Returns:**
  `{ ok, time, errors, prints, regions_count }`

### `selu_eval`

Evaluate a Lua expression or statement chunk in the session and flush queued
callbacks.

- **Arguments:**
  - `code` (string, required): Lua snippet, e.g. `"GetTime()"` or `"return MyAddonFrame:GetWidth()"`.
- **Returns:**
  `{ ok, result, prints, errors }`

### `selu_snapshot`

Query the live frame/region tree without taking a screenshot.

- **Arguments:**
  - `filter` (string, optional): Substring match on frame name or text.
  - `visible_only` (boolean, optional, default `true`): Include only visible regions.
  - `limit` (number, optional, default `100`): Maximum regions returned.
- **Returns:**
  `{ ok, time, ui_width, ui_height, total_regions, matched_regions, regions: [{ id, name, widget, visible, rect, text, strata, level }] }`

### `selu_screenshot`

Capture a DPI-aware PNG of the live GPU-rendered game preview. Fast and
repeatable inside the same session after `selu_input`, `selu_slash`, or
`selu_advance_time`.

- **Arguments:**
  - `path` (string, required): Absolute output PNG path.
  - `crop_game` (boolean, optional, default `true`): Crop cleanly to the exact game preview rect with zero Studio chrome.
- **Returns:**
  `{ ok, path, width, height, cropped }`

> Always inspect captured PNGs directly — a clean `ok: true` JSON response does
> not replace visually checking alignment, overlap, clipping, and text legibility.
> Keep screenshots containing Blizzard client art local; never commit them to
> a repository.

### `selu_logs`

Read accumulated UI errors, prints, simulator logs, and missing-native counts.

- **Arguments:**
  - `clear` (boolean, optional, default `false`): Advance delta cursors so subsequent calls return only new entries.
- **Returns:**
  `{ ok, ui_errors, prints, logs, missing_natives: [{ name, calls }] }`

### `selu_reload`

Perform a `/reload` in the current session (saves SavedVariables, recreates the
VM, reloads default UI and addon, logs in).

- **Arguments:**
  - `advance_seconds` (number, optional, default `0.5`): Post-reload settle time.
- **Returns:**
  `{ ok, generation, startup_errors, errors, regions_count }`

### `selu_close`

Shut down the persistent `selu-studio` session cleanly (exits `0`).

- **Arguments:** `{}`
- **Returns:** `{ ok: true, closed: true }`

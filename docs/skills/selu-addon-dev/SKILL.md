---
name: selu-addon-dev
description: Develop, test, simulate, and visually verify World of Warcraft addons (both typed Selu projects and plain Lua .toc addons) using the Selu CLI (`selu check/test/build/sim/init/doctor`) and persistent visual MCP/agent driver (`selu-studio --mcp` / `--agent`).
---

# Selu Addon Development Workflow

Use this skill whenever working in a Selu addon project (`selu.toml`) or
validating a plain World of Warcraft Lua addon (`*.toc`) with Selu.

## Turn-1 Checklist

1. **Check the environment once:**
   ```bash
   selu doctor --json
   ```
   Verify `manifests.found`, `client.installs` (for `--ui core`/`full`), and
   `studio.found` (for screenshots and `--mcp`/`--agent`). Follow any `hints`
   (e.g. pass `--manifest-dir <dir>` or `--client-install <root>`).
2. **Identify project kind:**
   - Has `selu.toml` → **Selu project** (compile + type-check + test + sim).
   - Has `*.toc` without `selu.toml` → **Plain Lua addon** (`selu sim` + `selu-studio`).

## Fast Inner Loop — Selu Projects (`selu.toml`)

Run the cheapest check that proves your change, always with `--json` for
structured diagnostics:

1. **Scaffold (new project only):**
   `selu init <dir> --name <AddonName> --target <product>`
2. **Type-check & target API check (no codegen):**
   `selu check <dir> --json`
3. **Focused simulator tests:**
   - Pure logic (fast, no Blizzard UI startup):
     `selu test <dir> --filter "<name>" --ui none --json`
   - Blizzard UI / frame integration:
     `selu test <dir> --filter "<name>" --ui core --json`
   - Strict port CI (fails on empty selection or simulator gaps):
     `selu test <dir> --strict --ui core --json`
4. **Build Lua 5.1 output (`dist/<Addon>/`):**
   `selu build <dir> --json`
5. **Headless boot + slash smoke test:**
   `selu sim <dir> --ui core --slash "/myaddon" --assert-clean --json`
   (Add `--build` to rebuild before simulating.)

## Validation Loop — Plain Lua Addons (`*.toc`)

1. **Headless load, login, slash, and Lua assertions (fast, in-process):**
   ```bash
   selu sim <addon-dir> --ui core --assert-clean --json
   selu sim <addon-dir> --ui core --slash "/cmd" --eval "MyFrame:IsShown()" --assert-clean --json
   ```
   Target is inferred automatically from `## Interface:` and TOC suffixes
   against stored manifests across all WoW products; pass `--target <product[@build]>`
   to override.
2. **One-shot screenshot (only when you need a single static frame):**
   ```bash
   selu sim <addon-dir> --ui core --slash "/cmd" --screenshot /path/to/out.png --assert-clean --json
   ```

## Interactive Visual Verification (`selu-studio --mcp` / `--agent`)

For hover states, clicks, drags, multi-panel tours, or inspecting frame
geometry, use a **single persistent** `selu-studio --mcp` (preferred) or
`selu-studio --agent` session instead of cold-booting per screenshot:

1. `selu_launch` — `{ path, ui_mode: "core", target?, build? }` (accepts plain
   `.toc` dir, `dist/<Addon>`, or Selu project root).
2. `selu_snapshot` — `{ filter: "MyButton", visible_only: true }` to confirm
   frame names, visibility, text, and rects.
3. `selu_input` — drive `hover`, `click`, `mouse_down`, `mouse_up`, `drag`,
   `wheel`, `key`, `type_text`. **Prefer `frame: "<FrameName>"`** (and
   `to_frame` for drags) so the driver resolves live center coordinates
   automatically instead of guessing pixels.
4. `selu_slash` / `selu_fire` / `selu_advance_time` / `selu_eval` — trigger
   addon commands, WoW events, timers/animations, or inspect Lua state.
5. `selu_screenshot` — `{ path: "/abs/path/shot.png", crop_game: true }`
   (repeatable in tens of milliseconds inside the same session; cropped cleanly
   to the game preview rect by default). **Always open and visually inspect the
   saved PNG** before signing off.
6. `selu_logs` — `{ clear: true }` to verify `ui_errors` is empty and inspect
   `prints` / `missing_natives`.
7. `selu_reload` after rebuilding (or `selu_launch` with `build: true`), and
   `selu_close` when finished.

## Non-Negotiable Rules

- **No untyped Lua in Selu projects:** never add plain `.lua` files,
  `*.d.selu`, `declare global`, or `_G[...]` to a Selu project. Every WoW
  global/API comes from target manifests. Other-addon interop goes strictly
  through the checked boundary (`addon("Name").global("...")`, `addonFields(...)`,
  or `addons/<Name>.selu` — see `docs/lang/addons.md`).
- **Every WoW product:** support `wow`, `wowf`, `wow_classic`,
  `wow_classic_era`, `wow_anniversary`, `wow_classic_titan` (and PTR/beta).
  Use `has(...)` capability guards for multi-target Selu addons; never hardcode
  a single product in shared tooling.
- **No Blizzard IP in repos:** never commit Blizzard Lua/XML/art/fonts/data,
  decryption keys, or screenshots containing client art. Keep captured
  screenshots local.
- **No personal paths:** never hardcode user-specific absolute paths in code,
  configs, or docs.

## Full Reference

See `docs/AGENT-WORKFLOW.md` for complete CLI flags, JSON schemas, MCP server
configurations, `--agent` JSON-lines envelopes, and all 11 `selu-studio` tool
definitions.

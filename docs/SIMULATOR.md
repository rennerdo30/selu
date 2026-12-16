# Simulator, `selu test` and Selu Studio: architecture

Status: groundwork (2026-11-04). The goals come from DESIGN.md section 7 and
SPEC-V1.md section 8; this document decides how they are built so the work
can be split into packages (`docs/WORK-PACKAGES.md`, rounds 8 to 10).
Everything here can be revised by a package that finds a better way, but the
change goes into this file in the same commit.

## Where we are

`crates/selu-sim` (about 1,000 lines) is a headless core: an mlua Lua 5.1 VM,
captured `print`, a stateful but layout-free region model written in Lua
(`regions.rs`), events fired from Rust, timers and `OnUpdate` on a simulated
clock (`timers.rs`), SavedVariables helpers (`saved.rs`), `not simulated: X`
logging, and round 7's combat and secret-value hooks. Tests drive it through
`Sim::load_addon`, `fire`, `slash`, `eval`, `advance_time`, `prints`, `logs`.

The lowering already writes a simple line map per file
(`dist/.selu/<Addon>/<file>.lua.map.json`, `selu_lower::SourceMap`: one
entry per printed statement); generated Lua keeps descriptive names, and
thrown `Error`s carry `file.selu:line`.

### Code groundwork (2026-11-04, before round 8)

So round 8 starts from compiling, tested code, not from prose:

| Where | What exists | Who continues |
|---|---|---|
| `selu-sim/src/core.rs` | The S0 contract, done: `RegionId`, `Generation`, `Ctx` (install context: prints, logs, `not_simulated`, clock, trace, budget, flush queue), `dispatch` (outermost call resets the budget and flushes queued callbacks), `install_hooks` (count hook; once exhausted it fails on every instruction, so `pcall` can't keep a runaway loop alive), snapshot view types (serde), `RegionModel` trait, `Trace` ring buffer | contract changes go through the parent |
| `selu-sim/src/lib.rs` | `Sim` uses `Ctx`; `eval`, `load_files`, `load_addon`, `slash`, `fire`, `advance_time` go through `dispatch`; `print` and `fire` record trace entries; `Sim::snapshot()` | S2 inverts `Sim`/`Session` |
| `selu-sim/src/frames/` | `LuaTableModel`: `RegionModel` over today's Lua tables (frames, textures and font strings, names, parents, size, a basic layout from points and size, colour and file textures, text, alpha, shown/visible, scripts; no scale, strata or levels) | S1 replaces it with the arena |
| `selu-sim/src/session.rs`, `loader.rs`, `snapshot.rs` | `Session` wraps `Sim`: `SessionConfig`, `load_addon_dir` through `<Folder>.toc` (XML is a visible error), `login`, `reload` (new VM, new generation; no saved data yet), seeded `math.random`, `snapshot`, `trace_since` | S2 |
| `selu-sim/src/world.rs`, `trace.rs` | owner notes only | S2 |
| `selu-sim/tests/addons/Hello/` | plain Lua test addon with a `.toc` | everyone adds addons here |
| `crates/selu-sourcemap` | decision 23's format, reader and writer, both lookups, `map_lua_error` | S3 makes the lowering and `selu build` emit it |
| `crates/selu-test` | discovery, project compilation, test manifest overlay, Rust registrations and hooks, assertions, spies, Session helpers, source-mapped reports and replay; limitations in `docs/lang/testing.md` | S4 |
| `crates/selu-debug` | binary `selu-studio`; `Worker` owns a `Session` on its own thread; JSON `Command`/`Update` protocol; `--headless`, persistent interactive off-screen `--agent` (JSON-lines), and stdio JSON-RPC 2.0 `--mcp` server modes; **the Studio window (S5's first version, built by the parent on the owner's request, 2026-11-04)**: eframe/egui on wgpu, toolbar (/reload, rebuild and rebuild on save by polling `src/`, play/pause, time steps, screenshot), frame tree, game screen drawn from snapshots with hit-testing, inspector, console (Lua and slash commands), event trace with "fire event"; `SELU_STUDIO_SCREENSHOT=file.png` captures a one-shot screenshot and exits, while `--agent` / `--mcp` keep the off-screen renderer alive for interactive input and repeatable cropped screenshots; **the code editor** (owner, 2026-11-04: Studio is the place to write code): file list, tabs, syntax colours, line numbers, errors while typing from the real compiler (a background `selu build` of a mirror under `dist/.selu/check/` with the unsaved text), Problems list, completion and hover from the target manifest and the project, save with rebuild and reload | S5 polishes (strata/level draw order once S1 lands, real textures and fonts, anchors drawn, timeline scrubbing), S6 the debugger |
| `selu test`, `selu sim`, `selu debug`, `selu doctor` | `selu test` calls `selu_test::run` with filtering and JSON reports; `selu sim` simulates Selu projects or plain Lua `.toc` addons in-process (or delegates `--screenshot` to `selu-studio`); `selu debug` builds, finds the built folder, and starts `selu-studio` beside `selu` or on the path; `selu doctor` checks manifests, local installs, `SELU_UI_SOURCE`, and `selu-studio` | S4, S5 |

## Decisions

1. **One core, three front ends.** `selu-sim` is the only place that knows
   how the client behaves. `selu test`, Selu Studio and the existing Rust
   tests all drive the same `Session` API. Nothing client-like is
   implemented in a front end.
2. **Crates.**

   | Crate | Role | Depends on |
   |---|---|---|
   | `selu-sim` | core: VM, world, frames, layout, events, timers, saved data, combat, secrets, trace, snapshots, debug hooks | `mlua`, `selu-manifest` |
   | `selu-sourcemap` (new, small) | the map format, writer and reader | none |
   | `selu-lower` / `selu-cli` | emit `.lua.map` next to each generated file | `selu-sourcemap` |
   | `selu-test` (new) | the `*.test.selu` runner, `expect`, spies, reporters | `selu-sim`, compiler crates |
   | `selu-debug` (new, binary `selu-studio`) | the Studio app | `selu-sim`, `selu-sourcemap`, GUI crates |

   The GUI dependencies live only in `selu-debug`. `selu` stays a lean
   compiler binary; `selu debug` builds the addon, then starts
   `selu-studio` (found next to the `selu` executable, or on the path)
   with the built folder and target. A failed build still opens the
   project: Studio shows the errors and loads the addon once it builds
   (File > Open Project works the same way, in place). If Studio isn't
   installed, the error says how to get it. This keeps rule two for everyone who only compiles.
3. **Frames are Rust data.** The region model moves from Lua tables to a Rust
   arena: each frame, texture and font string is a Rust struct in a
   `Vec<Region>` with a generational id, and the Lua side holds a light
   userdata or a small table with that id, plus a per-object Lua table for
   addon fields (`frame.myField = 1` must keep working, as in the client).
   Methods are Rust functions registered once per widget type, following the
   manifest's widget method lists (`widgets`, `inherits`). The inspector,
   the layout engine and snapshots then read plain Rust state, with no Lua
   calls. A method the manifest lists but the core doesn't model logs `not
   simulated: Frame:Method` once and returns the documented empty value
   (SPEC 8).
4. **Layout** resolves anchors to rectangles in UIParent coordinates, lazily
   when something reads geometry or a snapshot is taken, cached until a
   dirty flag is set. It covers what SPEC 8 lists: points (including
   `SetAllPoints`, two-point stretching), size, scale and effective scale,
   strata, frame level, draw layer and sublevel, alpha, shown and visible
   propagation, mouse enable, hit testing in draw order, click, drag.
   UIParent defaults to 1920 x 1080 at scale 1 and can be changed per
   session. Anchor cycles and unresolvable anchors are logged and the frame
   gets no rectangle, as the client does.
5. **Session API** (the contract between core and front ends; names may
   change, the shape shouldn't):
   - `Session::new(SessionConfig { target, manifest, ui_size, seed })`.
   - `load_addon_dir(path)`: reads the `.toc` (any addon, not only Selu
     output; `## Interface`, `## SavedVariables`, `## SavedVariablesPerCharacter`,
     file list, XML templates and includes), runs the files in
     order with `...` = addon name and table, then the boot sequence
     `ADDON_LOADED` (saved data loaded first), `PLAYER_LOGIN`,
     `PLAYER_ENTERING_WORLD`. Several addons can load into one session.
   - `reload()`: saves SavedVariables as the client does on logout, drops
     the VM, starts a new one and loads everything again (DESIGN `sim.reload()`).
   - World: `set_unit`, `set_combat`, `set_secret(api)`, `set_money`, bags
     and the rest of SPEC 8's units list; each change fires the events the
     client would.
   - Time: `advance_time`, `run_until_idle`.
   - Input: `click(region, button)`, `hover`, `drag`, `type_text`, `slash`.
   - Output: `prints`, `errors` (client-style, with stack), `trace`,
     `snapshot()`.
   - Debugging: `set_breakpoints(file, lines)`, `pause`, `step_in/over/out`,
     `stack()`, `locals(frame)`, `eval_in(frame, code)`.
6. **Threading.** The core is single-threaded and owns its `Lua`. Studio runs
   the session on a worker thread and talks to it through two channels:
   commands in, events/snapshots out. The GUI never touches Lua. This also
   makes pausing at a breakpoint simple: the worker blocks inside the Lua
   hook waiting for the next command.
7. **Trace.** Every event dispatch, script call (`OnEvent`, `OnUpdate`
   aggregated per second, `OnClick`...), hook, timer callback, protected call
   and its deferral, error and print is appended to a bounded ring buffer
   (`TraceRecord { time, frame_no, kind, target, args, source }`), with
   arguments rendered to short strings. Off by default in `selu test`
   (cheap counter only), on in Studio. "Scrub back to see the frame tree at
   an earlier moment" uses snapshots taken at trace marks (one per event
   dispatch by default, bounded), not a full VM rewind.
8. **Snapshots** are plain serialisable data (`serde`): the region tree with
   resolved rectangles, visibility, strata, level, layer, alpha, texture
   path or colour, text and font, scripts present, and the creating source
   location. Studio draws from snapshots only. Tests can compare snapshots
   too (`expect(frame).toMatchSnapshot()` later, not in v1).
9. **Source maps.** `selu build` writes `Name.lua.map` beside each generated
   file: JSON, one entry per generated line range (`gen_line_start`,
   `gen_line_end`, `source`, `line`, `column`), sorted, no VLQ (readable and
   small enough for addon sizes). The lowering already knows each
   statement's span; the printer records the generated line when it emits a
   statement. Maps aren't listed in the `.toc` and the game ignores them.
   Studio and `selu test` map Lua errors, stack frames and breakpoints
   through them; `selu export` (later) leaves them out.
10. **Debugger** uses Lua's `debug.sethook` with a line hook installed only
    while breakpoints exist or stepping is active (no cost otherwise), mapping
    `.selu` lines to generated lines through the source map, and plain `.lua`
    files map to themselves. Variables come from `debug.getlocal`, with
    Selu names (generated names keep the source names, temporaries start
    with `__selu` and are hidden by default). The Debug Adapter Protocol for
    VS Code is a later adapter over the same commands.
11. **`selu test`** finds `*.test.selu` files, compiles each with the
    project's modules for the chosen target, loads the addon into a fresh
    session per test file (per test with `beforeEach` semantics as in Jest:
    the session is fresh per *file*, and `beforeEach` runs in it), and runs
    `describe`/`test`/`expect` from SPEC 8. `sim` and `perf` are
    test-only intrinsics typed through a test manifest overlay, lowered to
    calls into the core's Lua bridge. Output: human by default, `--json`
    for tools; exit code 1 on any failure. A failing test can be opened in
    Studio at the failing moment (`selu debug --test file.test.selu --name "..."`).
12. **Studio GUI:** `eframe`/`egui` on the `wgpu` backend (native, GPU
    drawn, immediate mode, as SPEC 10 says), newest stable versions checked
    on crates.io when the package starts. The game screen is an egui canvas
    painting the snapshot (rectangles, texture images loaded from the addon's
    own TGA/PNG files, text with one bundled open font, labelled placeholders
    for Blizzard textures). Panels: game screen, frame inspector, event
    timeline, world, console, errors, saved data, later memory. Rebuild on
    save watches the project's sources (`notify`) and calls `reload()`.
13. **Determinism.** No wall clock, no OS randomness: `math.random` is
    seeded from `SessionConfig.seed`, `time()`/`date()` come from a simulated
    calendar, and `GetTime` from the simulated clock. The same test gives the
    same trace every run.
14. **Honest limits** stay as DESIGN section 7 says: the core models the
    client from manifests and documented behaviour; anything else is logged
    as not simulated, never invented.

Refinements after Sol's second opinion (2026-11-04):

15. **Frame identity (refines 3).** Each region is a canonical Lua **table**
    (not bare userdata) holding a private key with its arena id; addon fields
    live on that table, missing fields read `nil`, methods come from a shared
    per-widget metatable `__index`, and an addon may override a method on its
    own frame, as in the client. The same region always returns the same
    table. Regions are never freed while Lua can reach them (frames can't be
    destroyed in the client either). Rust never holds an arena borrow across
    a call into Lua.
16. **Layout timing (refines 4).** Reading geometry or taking a snapshot
    resolves layout but never runs addon code. Callbacks that layout causes
    (`OnSizeChanged`, `OnShow` from a parent being shown) are queued and
    flushed at defined dispatch points: after each event dispatch, timer
    callback, script call and input action, before control returns to the
    host.
17. **Hooks and pausing (refines 6 and 10).** A coarse count hook (every N
    instructions) is always installed by the host: it enforces an
    instruction budget per dispatch (a runaway loop becomes a logged error,
    not a hang) and lets `pause` interrupt a busy loop. Line hooks are added
    only while breakpoints exist or stepping is active. While paused, the
    worker serves a restricted command set: read stack, locals, upvalues and
    snapshots, set breakpoints, resume, step, disconnect. Evaluating code and
    firing events while paused are queued and run after resume (Lua 5.1
    disables hooks inside code a hook runs, so it couldn't hit breakpoints
    and could hang); evaluating in the paused frame may come later, behind an
    explicit "may run code" toggle. Simulated time is frozen while paused.
    Snapshot delivery to the GUI is coalesced and bounded in bytes; every
    snapshot carries a session generation number that changes on
    `reload()`, so a stale selection is dropped.
18. **Loading scope.** Loading an addon (files, `ADDON_LOADED`) is separate
    from the once-per-session login sequence (`PLAYER_LOGIN`,
    `PLAYER_ENTERING_WORLD`), which `Session::login()` fires after every
    initially loaded addon. Flavour-specific `.toc` files (`Name_Mainline.toc`,
    `Name_Vanilla.toc`, ...) are chosen per target as the client does;
    `## Dependencies`/`## RequiredDeps` order loading; `## LoadOnDemand`
    addons load through `C_AddOns.LoadAddOn`. **XML files** listed in a
    `.toc` load frames, templates, scripts and includes; unsupported elements
    produce diagnostic notes. See the default UI implementation notes below.
19. **Input and text.** Cursor coordinates are screen pixels with the origin
    at the bottom left, as `GetCursorPosition` returns them; addons divide by
    the effective scale as in the client. Mouse capture and keyboard focus
    (`EditBox`, `SetFocus`, `ClearFocus`, `OnEnterPressed`) are part of S1's
    input model. Text measurement (`GetStringWidth`, wrapping, font sizes)
    uses one bundled open font through one shared measuring function in the
    core, which the Studio renderer also uses, so both agree.
20. **Saved data and isolation.** Saved files are namespaced by session,
    account, realm and character, and target; two sessions never share
    state. `run_until_idle` stops at the next pending timer, or after a
    bounded simulated time when tickers or `OnUpdate` keep work pending.
21. **Secure templates.** Secure templates (`SecureActionButtonTemplate`,
    secure handlers, attribute-driven actions) are not modelled in v1:
    creating one logs `not simulated`, and protected actions fail the way
    round 7's model says. A test that depends on unmodelled behaviour reports
    it in its output, so it can't pass silently.
22. **Test replay.** `reload()` replaces the whole VM; the test runner's own
    state lives in Rust, outside it, and survives. A failing test records its
    seed and the ordered list of host commands; `selu debug --test` replays
    them into a fresh session to reach the failing moment.
23. **Source map details (refines 9).** Each map has a `version`, the chunk
    name the client reports for the generated file, normalised
    project-relative source paths, each source file's content hash, ranges
    sorted by generated line with the innermost range winning, and unmapped
    lines explicitly absent. Lines inside function expressions (callbacks)
    map to their own statements, not to the statement containing the
    function (the printer's current single-line simplification for function
    expressions in `selu-lower/src/lua.rs` has to go).

## Order of work

| Round | Packages | Depends on |
|---|---|---|
| 8a | S0 core contract and wiring (one agent, small); S3 source maps may start alongside | round 7 merged |
| 8b | S1 frames and layout in Rust; S2 sessions, loader, world, trace and snapshots | S0 |
| 9 | S4 `selu test`; S5 Studio shell (game screen, inspector, timeline, console, world panel, rebuild on save) | S1, S2 (S5 also S3 for error links) |
| 10 | S6 debugger (breakpoints, stepping, variables, console in frame); S7 Studio saved-data view, target switch, error panel polish | S3, S5 |

S1 and S2 both touch `selu-sim`, so S0 first fixes the shared contract
(region ids, the install context, script dispatch and flush points, layout
resolution, the immutable snapshot view) and does all wiring in `lib.rs`;
after that S1 and S2 own disjoint files. The existing `Sim` API keeps working
through round 8 as a thin wrapper over `Session`, so no other test has to
change at once.


## SIM2 rendering model (2026-11-06)

Region snapshots preserve arena indexing for selection and references. Studio
sorts a separate drawing view by strata, level, draw layer, sublevel and arena
index (creation order); the simulator uses the same key for input. Raise and
Lower choose an extreme level within the current strata. ScrollFrame owns a
scroll-child relationship and offsets its child's resolved anchor geometry.
Snapshots intersect every clipping ancestor; Studio applies that intersection
to all primitives and both front ends apply it to picking.

`VisualStyle` carries text and texture state. Font metrics and outlines use
ab_glyph 0.2.32 (Apache-2.0); shaping uses Studio's existing harfrust 0.12
(MIT) for OpenType kerning, ligatures and glyph clusters. Requested sizes are
em pixels. Line height is ascent minus descent plus line gap and SetSpacing.
The fallback is Studio's bundled Ubuntu Light, never an OS-dependent font.
Addon fonts resolve beneath roots registered by the single call in
Session::load_into before chunks run; reload and load-on-demand repeat it for
the new VM. Absolute paths, traversal and canonical symlink escapes are refused.

Simulator layout, text getters, wrapping and truncation use one font backend.
Snapshots carry its positioned glyphs and distinct raster masks. Studio draws
those exact masks at the supplied baselines, without a second text engine.
Text layout supports space-based wrapping, long-word splitting via
SetNonSpaceWrap, SetMaxLines, explicit height limits and ellipsis. Inline
colours preserve clusters; |T...|t inserts sandboxed textures with dimensions,
offsets and optional UVs. FontString templates automatically inherit through
the third CreateFontString argument. Font objects retain live font/style
inheritance and region overrides. Client fonts and atlas metadata are not
shipped, so exact native client typography remains an integration limit.

Media reads are canonicalized beneath explicitly loaded addon directories,
including after symlink resolution. Studio caches successful and failed texture
lookups. image 0.25.10 (MIT OR Apache-2.0) decodes PNG/TGA and the DXT blocks in
BLP2; the small BLP2 adapter also supports palette and BGRA mip zero. Reads are
limited to 32 MiB and 4096 pixels per dimension. BLP1, unavailable Blizzard
assets and atlases produce labelled placeholders. Four-value UV crops, tint
and effective alpha are supported; arbitrary eight-value UV transforms and
nonstandard blend modes remain fidelity limits.

Font objects use `sim_globals::create_font(lua, name)`. `fonts::create_font` is
only a re-export. Session stand-ins and CreateFont share the SIM1 constructor;
there is one constructor and one global installer after integration.

Manifest-free sessions resolve six standard GameFont Normal/Highlight templates
through a private native-template cache and the same constructor, without
inventing Lua globals. Named profiles use the Roman 12/10/16 shadow faces from
Blizzard's [FontStyles.xml](https://github.com/Gethe/wow-ui-source/blob/live/Interface/AddOns/Blizzard_Fonts_Shared/Shared/FontStyles.xml)
and [Fonts.xml](https://github.com/Gethe/wow-ui-source/blob/live/Interface/AddOns/Blizzard_Fonts_Shared/Shared/Fonts.xml).
Other missing templates are explicit errors; manifest-declared Font globals
continue through SIM1's typed shape lookup.
The committed visual fixture is `crates/selu-sim/tests/fixtures/rendering`.

## SIM1: loading real addons

### Default UI startup (SL-23)

Studio's Game Installs settings offer None, Core (default), Full, and an
optional source checkout path. Library sessions remain opt-in through
`Session::load_default_ui`.

Every product works the same way (SL-32). The session's own installed client
is the source: Studio passes the product's client folder (`_retail_`,
`_classic_era_`, ...) as the UI root, and the TOC list, TOCs, Lua and XML are
read from that client's CASC storage, so no checkout is needed. Paths that
exist only inside the client are normalized lexically
(`loader::ui_path`/`ui_dir`). A configured checkout is used only when the
product's client is not installed, and only when its branch (read from
`.git/HEAD`, never by running git) is the product's branch in
`selu_manifest::SOURCE_BRANCHES`; otherwise Studio says why it loads no
Blizzard UI. There is no built-in default path.

TOC suffixes, the `AllowLoadGameType` token and the `[Game]`/`[Family]` folder
names come from one table, `selu_manifest::client_ui`, for every product and
its PTR/beta channels. Classic products follow the expansion their build
replays (1 Vanilla, 2 TBC, 3 Wrath, 4 Cata, 5 Mists, each falling back to
`_Classic`), so the session uses its manifest's exact build
(`SessionConfig::toc_target`).

Checked 2026-11-07, headless Core with a probe addon, read-only, on every
installed client: wow (58 Blizzard addons), wowf (62), wow_classic (40),
wow_classic_era (37) and wow_anniversary (37) each provide `Minimap`,
`DEFAULT_CHAT_FRAME` and `GameTooltip` from their own Blizzard code. The
remaining load errors are simulator engine gaps, highest in the Classic
products.

XML parsing uses roxmltree 0.21.2 (MIT OR Apache-2.0). Includes retain source
order and are bounded by canonical addon containment, a 64-file include depth,
a 128-element nesting depth and a 16 MiB input limit. External entities are not
enabled. Templates and intrinsic types belong only to the simulator VM; this
does not add Lua interop or declarations to the Selu language.

The loader promotes LoadFirst roots, traverses required dependencies, excludes
glue-only roots, and leaves LoadOnDemand roots unloaded unless required. Game
filters understand Camelot's Mainline family and Classic family members.
Each Blizzard source chunk has an error boundary; the receipt retains failures
and the worker continues. The user's addon loads afterward, followed by the
existing login sequence. Studio reports progress, counts, errors and wall time
in the console, plus the most frequently called manifest native stand-ins.
Reload rebuilds the default UI before the user's addon.

A load-on-demand Blizzard addon (`C_AddOns.LoadAddOn("Blizzard_...")`, for
example a window's templates) loads from the same source as the default UI,
after those of its dependencies that are not loaded yet, each with its own
`ADDON_LOADED`. An addon in the user's own AddOns folder of that name is
loaded first. File errors are logged as `error:` lines.

The synthetic profile exposes one visible General chat window and selects the
scenario's chosen Blizzard edit-mode preset through `EDIT_MODE_LAYOUTS_UPDATED`.
It never reads the client's saved layouts. XML `relativeKey` anchors can walk
anonymous parents and child members. Textures and font strings run their
own XML OnLoad, before their parent's. Animation groups exist before OnLoad;
Alpha and Translation use the existing simulator animation clock. Other
animation types remain diagnostic notes. Initial XML visibility does not fire
the instance's inherited visibility script before OnLoad.

Persistent arena tables and method-lookup tables use owning registry keys with
weak VM references, rather than Lua 5.1's bounded mlua auxiliary stack. Region
clones share ownership; the final owner removes the registry key. Session
replacement releases the old VM. No region destruction API is introduced.

This remains an incomplete fidelity implementation: unsupported XML elements,
missing templates/mixins and native APIs are reported. Roman FontFamily members
are selected for the synthetic enUS world. Typed native stand-ins preserve
primitive return shapes; record contents and native widget behavior need more
simulation. A successful tolerant load is not proof that every Blizzard chunk
initialized successfully or that the default UI matches the client.

Missing Lua files listed in a TOC produce `missing TOC file: <path>
(continuing)` and loading proceeds. Existing files still undergo canonical
sandbox validation; permission failures and malformed XML remain errors.
Historical addon-author reports describe missing TOC entries as logged load
failures that do not stop loading ([Excessive load times](https://wowinterface.com/forums/archive/index.php/t-36339.html)).
A [BfA beta report](https://www.wowinterface.com/forums/archive/index.php/https-/index.php/t-56283.html)
describes a regression from that behaviour. This is the simulator's chosen
compatibility behaviour, not native verification of every modern client.

Unknown globals remain nil and record `not simulated: X` once. Only manifest
function entries receive callable stand-ins. Manifest Font, table and widget
globals get the declared shape; `sim_globals::create_font` is the single Font
constructor boundary for SIM2. Native error handler routing from SB remains
unchanged. `debugprofilestop` returns simulated milliseconds; texture file IDs
are numeric IDs only, with nil for paths/atlases rather than invented IDs.

`StaticPopup_Show` retains the latest 16 popup records in `__selu_popups`
(text, two button labels and data), and emits their text to Studio's console.
Button actions and visual popup rendering are not implemented by SIM1.

Use `--manifest-dir <repository>/manifests --target wowf@1.60.1.70790` for external
Lua addon copies. `--manifest` instead takes a checked SELUMAN snapshot;
SELUSEG `.selus` history packs are rejected with an actionable explanation.
Session logs identify the resolved target/build or explicitly report none.

`debugstack(start?, count1?, count2?)` returns newline-separated Lua frame
locations and function names from the current coroutine, using defaults
1, 12 and 10 as described in the [client API documentation](https://warcraft.wiki.gg/wiki/API:debugstack).
It truncates the middle with `...` and bounds inspection at 1024 frames.
Addresses are excluded for deterministic tests. The optional explicit
coroutine overload is not implemented; current-coroutine calls are supported.

The SIM1 screen model uses `SessionConfig.ui_size` as physical resolution
(default 1920x1080). `GetPhysicalScreenSize` returns that pair;
`GetScreenWidth`/`GetScreenHeight` return resolution divided by UIParent's
effective scale. Scaling UIParent preserves its physical viewport by updating
its logical size. Children multiply their scales through their ancestors.
Non-positive and non-finite scales are rejected without mutation.
The screen signatures come from Blizzard's
[ScreenDocumentation.lua](https://github.com/Gethe/wow-ui-source/blob/live/Interface/AddOns/Blizzard_APIDocumentationGenerated/ScreenDocumentation.lua);
[GetScreenWidth](https://warcraft.wiki.gg/wiki/API_GetScreenWidth) describes
UIParent units, and a [native client error report](https://us.forums.blizzard.com/en/wow/t/disabled-all-addons-and-still-getting-this-lua-error/449049)
shows the positive-scale validation. No native-client NaN experiment was run.
UI.lua in the assessment copy does not read the UI scale CVars.

The actual Toolkit scale failure was caused by returning an invented callable
for its absent `RA_kitOriginalScale` field. Missing widget members now use only
known method signatures; unknown addon fields, including uppercase names, stay
nil. The former no-op tests now probe an actual known unmodelled method,
`SetMovable`; global fallback tests assert nil and retain log-once assertions.
Tooltip ownership is stateful. UI objects and their positioning now come from
Blizzard XML; the simulator no longer seeds a named Minimap position.
The intrinsic Minimap widget draws an engine map placeholder.
Hook callbacks retain registry keys rather than
auxiliary-stack function references, preserving error routing and flush order.

SIM1 also seeds a deterministic simulated player from the session character
and realm (level 1 Warrior, 100 health), without startup transition events.
This is synthetic scenario data, never a real saved file or game account.
`GetRealmName` reads the session realm. Ordinary text is retained in Rust and
materialized as a Lua string only for `GetText`; opaque secret values retain
identity. Transitions with no installed script do not queue frame handles.
These keep real addon construction beneath Lua 5.1's auxiliary reference limit
without changing snapshot text fields or SIM2's visual model.

The Toolkit copy has a visual skinning defect independent of native child
structure: `Modules/Skin/Collections.lua` assigns `sideTabs = SideTabs`
(a Lua function), while `Modules/Skin/Framework.lua` passes that value to
`ipairs` in `Parts` before looking up any child. No template field was invented
to bypass this. Animation groups remain a separate follow-up package.

### SIM3 visual runtime

`selu_sim::assets::Resolver` is the shared bounded media lookup for probes and
fonts. `Source::AddonMedia` reads only canonical files within registered addon
roots (16 MiB maximum per file); `Source::ClientStorage` optionally opens local CASC storage (see SL-11 below). `Lookup` distinguishes found
bytes, unavailable client data and missing addon media. Keys normalize slash
and case; adding a root invalidates the cache. Studio decodes the same lookup
bytes. Studio searches local installs by the manifest product; library sessions stay offline by default. Font fallback stays bundled.

Texture setter success is separate from availability. Modern SetTexture returns
true even for invalid assets ([reference](https://warcraft.wiki.gg/wiki/API:TextureBase_SetTexture));
GetTexture returns nil for invalid input ([reference](https://warcraft.wiki.gg/wiki/API:TextureBase_GetTexture)).
The simulator retains requested texture names in snapshots so Studio can label
unavailable assets. Addon media resolve as paths. Offline sessions report client textures unavailable.
With client storage enabled, extensionless texture names also try `.blp`.
Forever 1.60.1.70790 stores `Interface/Buttons/WHITE8X8.blp` as FileDataID
130871 (1228 bytes, decoded 8 by 8); it is not a synthesized engine texture.
The local client-storage integration test covers its extensionless lookup.

CreateColor implements the object methods from the read-only client source
`Interface/AddOns/Blizzard_SharedXMLBase/Color.lua`. Texture gradients carry
orientation and endpoint RGBA through snapshots to a four-vertex Studio mesh;
vertical minimum is at the bottom. EditBox uses the same positioned glyphs as
FontString, with text insets, local scroll offset and ancestor viewport clips.

Animation groups use the existing simulated OnUpdate grid. Alpha implements
ordered durations/delays, pause/resume, stop, repeat/bounce and play/loop/finished
scripts. Translation interpolates offsets in snapshots without changing anchor geometry.
FlipBook explicitly reports not simulated and returns nil. Native timing/fidelity
acceptance remains separate from deterministic simulator tests.

Layout invalidations seed a dirty-region set, expanded through parent and
anchor dependencies. Bulk external invalidations retain full resolution.
Unchanged font styles skip scanning; Font object mutations explicitly invalidate
inherited styles. Text measurements cache bounded results, and paint-only
texture mutations do not invalidate geometry. Geometry getters remain eager.

## Local client assets (SL-11 phase 2)

Studio detects a local install through the same discovery as Run in Game and
selects the product from the loaded manifest. `--client-install <root>` selects
the folder containing `.build.info`; `--no-client-assets` disables discovery
and storage entirely, including in headless mode. The Run in Game settings
window also saves a disable switch and install root (restart Studio to apply).
Library sessions remain offline unless `SessionConfig.client_install` is set.
No manifest/product means no client storage is opened.

Client storage uses selu-gamedata's read-only local CASC reader and verified
build/content cache outside the game folder. Paths are limited to Fonts and
Interface, plus numeric FileDataIDs. Fonts share the simulator measurement and
raster-mask drawing backend; the bundled font remains the fallback. Textures
are decoded lazily and cached by Studio, including inline text textures.
Missing local content stays missing, with no network fallback.

SetAtlas resolves installed UiTextureAtlas tables, uses the sheet FileDataID
and normalized crop, and changes region dimensions only with useAtlasSize.
Custom UVs are relative to the atlas crop; resetTexCoords resets them to the
full member. Unsupported phase-1 table layouts and encrypted/missing local
content remain explicit unavailable placeholders. Atlas metadata is cached.
Nine-slice rendering, atlas tiling and filter/wrap overrides remain fidelity
limits of the existing renderer.


## SIM4 widgets

Texture snapshots retain horizontal/vertical tiling and independent SetTexture
wrap modes. Studio splits textured quads at sampler boundaries for CLAMP,
REPEAT and MIRROR; tiling uses image pixel dimensions. Geometry is bounded to
512 sampler boundaries per axis. Filter overrides and atlas tiling remain
outside this implementation.

FontString colour getters retain Lua numeric precision, including inherited
font-object colours; snapshot colours remain render floats. Keyboard enabling,
propagation and wheel enabling are stateful. Host `key` dispatches topmost
visible enabled keyboard frames until propagation stops. Disabled or hidden
EditBoxes reject text and Enter input. Host `wheel` dispatches OnMouseWheel;
the installed script owns value-changing policy.

Sliders reclamp when ranges change and suppress unchanged-value callbacks.
SetValue's second argument controls OnValueChanged's user-input flag. Host drag
uses the thumb's travel span and rounds to the nearest range-relative step
when obey-step-on-drag is enabled. Horizontal minimum is left; vertical minimum
is top. Thumb textures are ordinary child regions in snapshots and Studio.

Sources: local read-only wow-ui-source
`Interface/AddOns/Blizzard_APIDocumentationGenerated/SimpleSliderAPIDocumentation.lua`
(SetValue's treatAsMouseEvent, step/orientation/thumb methods),
`SimpleTextureBaseAPIDocumentation.lua` (wrap arguments and tile methods),
`Blizzard_SharedXML/Shared/Slider/MinimalSlider.lua:6` (explicit obey-step policy),
`Blizzard_SharedXML/HybridScrollFrame.lua:263` (vertical scrolling starts at zero),
and `Blizzard_SharedXML/NineSlice.lua:76` (horizontal tiling).
Native tie-breaking and GPU filtering fidelity have not been measured in WoW.

## SIM5 callback and input model

API visibility (including inherited visibility), value, text, enabled and focus
transitions use a separate script queue, drained after arena borrows are released
and before the API returns. Deferred host work is not drained by this boundary.
Both queues retain the same outer instruction/task/callback budgets and error
custody. OnSizeChanged stays deferred to layout flush: synchronous native size
notification has not been established, and the owner explicitly requires deferral
until evidence establishes otherwise. Synchronous recursive scripts are bounded
by the existing nesting limit and the next outer dispatch recovers.

GetUnboundedStringWidth measures the complete text through the shared font
backend without max-line or height truncation. The generated client API has no
GetUnboundedStringHeight. Width semantics follow the
[FontString reference](https://warcraft.wiki.gg/wiki/API:FontString_GetStringWidth).

Host drag requires RegisterForDrag for OnDragStart/Stop and SetMovable for
StartMoving to select the moving frame. Screen clamps apply in physical pixels;
anchor deltas are converted by effective scale. Disabled hover uses the explicit
SetMotionScriptsWhileDisabled opt-in. EditBoxes retain autofocus policy, byte
cursor and selected range; typing replaces the selection. Studio consumes core
caret and selection geometry derived from the shared wrapped layout rows.
Snapshots also expose the byte selection range. Native visual fidelity remains unverified.

GameTooltip uses ordinary named left/right FontStrings and client tooltip
background/border assets, so Studio renders the same child snapshots. Artwork
is read from the local install and never bundled. Tooltip methods used by the
Toolkit port (SetOwner, SetText, AddLine, Show, Hide), plus ClearLines,
AddDoubleLine and NumLines, are represented.

The test CLI accepts --client-install and --no-client-assets, reads Studio's
client-asset opt-out and install settings, and shares registry/common-root
discovery with Studio. No detected install leaves sessions offline. Missing
artwork remains unavailable, including deliberate calibration textures. Discovery
reads the registry through bounded subprocesses and never starts a game.

Source evidence: Blizzard generated SimpleSlider/SimpleEditBox/SimpleButton APIs;
Blizzard_SharedXML/Shared/Slider/MinimalSlider.lua:126-141;
Blizzard_SharedXML/Shared/InputBox/InputBoxTemplates.lua:243-250;
Blizzard_SharedXML/Mainline/SharedUIPanelTemplates.lua:1526;
Blizzard_SharedXML/Backdrop.lua:125-153. Timing evidence is the owner's SIM5
client contract plus these source consumers; signatures alone do not prove native
scheduling. The implementation receipt lists per-script evidence and limits at
E:/AgentData/reports/selu-SIM5-report.md.

## Scenario panel

Studio's Scenario sidebar edits the same session-local unit tables read by the
simulator APIs. Quick actions create synthetic rare units, a nameplate frame,
and a vignette at normalized map position (0.5, 0.5). These are synthetic data,
not discoveries from a game client. Reaction runs from 1 (hated) to 8 (exalted).
The editor's fields apply with Add / update unit; clear removes the token.

Save/load uses `scenarios/<name>.toml` beneath the open project. The file contains
units, vignettes, combat, copper, bag item IDs and zone/subzone/map, plus the
world's maps and the player's position (the same state as `sim.setMap` and
`sim.setPlayerPosition`):

```toml
map = 7001
zone = "Test fields"

[maps.7001]
name = "Test fields"
continent = 3
north = 1000.0
west = 2000.0
width = 400.0
height = 200.0
parent = 0
user_waypoints = true

[position]
continent = 3
north = 900.0
west = 1900.0
facing = 0.5
```

Map IDs and geometry in a scenario are made up for the test, never exported
from client data. Loading is a replacement of that world setup, emitting
transitions for the differences. Studio preloads one with
`SELU_STUDIO_SCENARIO_FILE=<file.toml>` (for screenshots of a world state).
From a test script, call `sim.loadScenario("scenarios/rare-test.toml")` with a
path relative to the test runner's working directory (or an absolute path).
No language/checker declarations or Lua project interop are introduced.

Scenario API/event signatures are sourced from the read-only `wow-ui-source`
forever 1.60.1.70790 generated Unit, VignetteInfo, NamePlate, NamePlateManager,
Container, CurrencyInfo and Map documentation. The docs establish payload
shapes; native event ordering and default UI visual fidelity remain unverified.
Nameplate frames are simulator frames with `namePlateUnitToken`; no Blizzard
nameplate template is loaded here. Vignette positions return a vector with
`x`, `y`, `GetXY` and zero facing on the configured map only. Bag setups model
item IDs per slot, not inventory metadata or item stack counts.

## Blizzard UI startup (None / Core / Full)

Studio offers **None**, **Core** (default), and **Full** Blizzard UI modes. None loads no Blizzard addons; Core loads real Blizzard addon roots and their required TOC dependencies; Full loads the complete default UI. CLI `selu test` and simulator Sessions remain None unless explicitly loaded.
To enable it, open Studio's **Run > Game installs...** window, enable
**Core** or **Full**, and set the client install path there (a source
checkout is optional; see "Default UI startup"). Changing the UI mode, roots or source restarts the project session.
The install root contains `.build.info`; the source root contains `Interface`.
Keep **Disable client fonts and art** unchecked for client-backed rendering.

The fresh-character Edit Mode preset is scenario account/character state.
**Scenario → Fresh-character Edit Mode preset** selects **Modern** (the default)
or **Classic** and reloads the session. Scenario TOML stores
`edit_mode_preset = "modern"` or `edit_mode_preset = "classic"`; older files
without the field retain Modern. `C_EditMode.GetLayouts()` supplies the active
one-based layout index, and `GetEditModeDefaultLayout()` reads the corresponding
enum from the client's own API data. Blizzard's preset manager prepends its
layouts and applies its own anchors: Modern places the player low near the
bottom centre; Classic puts it at the top left. No named frame is repositioned.

Capability comes from the source's Edit Mode addon TOC, not a product table.
Sources without Edit Mode hide the selector and log a once-only ignored note;
the TOML preference can be reapplied in a later supported session.
The HUD currently includes the player/class-icon portrait, minimap placeholder,
action bar art, chat, micro menu and bags bar. Native input runs Blizzard's
click/hover/leave, tooltip, Escape, keyboard focus/modifier, live drag and chat
wheel handlers. Scenario bag items appear through container APIs. The native
world is synthetic: there is no 3D scene or actual minimap terrain, item names
and art are limited, some native APIs and text editing remain incomplete,
and startup errors are captured rather than proving complete client fidelity.
Missing installed art uses a generic marker. Empty or inverted render quads
draw nothing, including missing-art markers on collapsed three-slice centers;
the actual bag-slot atlas art remains visible underneath.

For client-backed tests, set `SELU_DEFAULT_UI_SOURCE` to the read-only checkout
root and `SELU_CLIENT_INSTALL` to the read-only install root. Run
`cargo test -p selu-sim --test default_ui_interactions -j 4 -- --ignored --test-threads=1`
and the Studio bin's ignored
`client_preview_routes_pointer_phases_hover_wheel_and_live_drag` test separately.
Use a private `CARGO_TARGET_DIR`. These tests never launch the game or read WTF.

Everyday `scripts/studio.bat` builds both CLI and Studio with `--release`
through `scripts/_tools.bat`. `selu debug` finds Studio beside the CLI, so that
workflow uses release Studio (8.93 s in the preceding measured startup run),
not the slower development build. The launcher itself does not select a Cargo
profile: `SELU_STUDIO` overrides the sibling binary, with PATH as a fallback.

An explicitly enabled session loads Blizzard's external Lua/XML before the
user addon, from the product's own client (see "Default UI startup").
Neither source nor game folders are modified. SavedVariables are not read.

The simulator implements native state, widget behavior, events and layout.
It must not name a Blizzard frame/template/button to show, hide, anchor,
label or restyle it. Blizzard code owns those decisions. Missing textures use
one generic look. UIParent and WorldFrame are engine roots, not recreated
Blizzard UI. Test selectors and read-only diagnostics may inspect named frames.
GlobalStrings is read from the selected client's CASC DB2 (named path, with
FileDataID 1394440 where root names are absent), before trying Lua exports in
CASC or the source checkout. BaseTag names the global, TagText_lang supplies
its text, and the FrameXML flag selects game strings. The decoded strings are
cached on that immutable product/build Storage snapshot. Font
profiles and backdrop mixins are read from Blizzard XML/Lua, not named Rust
substitutions. Legacy native Frame backdrop storage remains available to all
frame types; a template name no longer installs it. Without source/manifest declarations, unknown templates fail.
Keyboard binding bodies also come from addon Bindings XML. The engine stores
key-to-action state (Escape defaults to TOGGLEGAMEMENU), dispatches it after
keyboard propagation, and never implements a panel's close logic itself.

XML parsing uses `roxmltree` (MIT OR Apache-2.0). Virtual/intrinsic templates,
multiple inheritance, mixins, parent keys/arrays, `$parent`, relative keys,
script inheritance, scroll children and button texture/text regions are
simulator input mechanisms; none introduces untyped Lua into Selu programs.
`inherit="append"` appends the inherited handler after the local handler,
as required by FloatingChatFrame.xml's chat-frame initialization. Intrinsic
postcall OnLoad handlers run after the instance's normal OnLoad and regions.
An intrinsic base is applied once per object, including when several inherited
templates share it. Later templates do not reset earlier derived mixins or
KeyValues to the intrinsic defaults. Animation groups support Restart;
rotation and portrait-zoom setters retain native property state, while their
rendering remains unsimulated.

The client atlas index decodes UiTextureAtlas (897470), UiTextureAtlasMember
(897532) and UiTextureAtlasElement (1989276), joining member ElementID to
element names. The decoded index is cached on the immutable Storage build
snapshot. Supported WDC5 layout hashes are checked; unknown compression or
layouts fail closed. Table layouts follow the primary
[WoWDBDefs definitions](https://github.com/wowdev/WoWDBDefs/tree/master/definitions).
GlobalColor (4328468) supplies the native color palette. GlobalStrings uses
WDC5 scalar palette compression for Flags in the tested builds. On the
2026-11-07 installation, Era and Anniversary strings decode successfully;
wow, wowf and wow_classic payloads are locally present but BLTE-encrypted.
Unreadable own-client text falls back to another active product on the same
installation root. The preference table is `interface_text::TEXT_FAMILIES`:

| Session products (including PTR/beta channels) | First donors | Then |
| --- | --- | --- |
| `wow`, `wowf` | Mainline family | Classic family |
| `wow_classic`, `wow_classic_era`, `wow_anniversary`, `wow_classic_titan` | Classic family | Mainline family |

Within each group, the closest numeric build ID wins; product name and version
break ties. Only readable donors are used. Decoded donor tables are cached in
process memory and `%LOCALAPPDATA%/Selu/interface-text/v1`, scoped to install,
product, immutable CASC build key and the DB2 content hash. A small build index
locates the hash without reopening donor storage on a later start. Build
changes invalidate the lookup; malformed, missing or mismatched cache entries
fall back to the client. Writes replace files atomically. Build-stable encrypted
refusals are remembered too; transient I/O/download failures are retried.
Donor storage opens only after the own client's strings fail and no valid
cache entry exists. User-key/decrypted data never enters this donor cache.
`SELU_SIM_PROFILE=1` reports donor storage, DB2 and registration times and
memory/disk hit or miss decisions, including in release builds.
Studio's game settings and the
session log identify the selected product/build and own-client failure once.
Known string tags missing from borrowed text use synthetic labels; if no donor
or source export can be read, the synthetic fallback remains. These labels are
approximate, not a localization fidelity claim. Readable own-client text,
including text decrypted with an explicitly enabled user key file, takes priority.

Studio's **Game installs** settings offer **Decrypt client files with my key
file**, off by default, and a path to a user-owned file containing one
`keyname keyhex` pair per line (blank lines and `#` comments are accepted).
Keys are secrets: no keys are shipped, fetched, logged or included in reports.
Users choose whether to supply their own keys under Blizzard's terms. Missing
keys report only the key identifier and preserve borrowing. The maintained
RustCrypto Salsa20 implementation (MIT OR Apache-2.0) handles TACT encrypted
BLTE blocks and per-block IVs. Keyed storage bypasses the ordinary decoded disk
cache; key buffers are cleared on drop. Repository encryption tests create
their own keys and encrypted payloads and never decrypt client content.
Enum and constant values are parsed as literal data from the selected client's
generated API documentation, preferring CASC with the local source checkout as
fallback. No documentation chunk is executed. Decoded metadata is cached by
product/build and source; source bytes use Studio's own cache. Unsupported
expressions remain unsupported with once-only notes. Undocumented enum members
receive stable synthetic numeric identities on first lookup, with once-only
"not simulated" notes. These identities are simulator behaviour, not copied
client values. Native enum stand-ins use the same runtime lookup; documented
client values always take precedence. Undocumented Constant namespaces are lazy
empty tables; their unknown members remain nil with once-only notes. The two
inventory bag-count members are modeled character facts, described below.
Documented Constant tables with the selected game's or family's suffix also
expose the unsuffixed native name, preferring the game-specific form and
preserving explicitly documented unsuffixed declarations. The shared product
mapping supplies those suffixes; no client values are copied into the simulator.
The same data-only documentation reader supplies return contracts for native
functions omitted from the checked public manifest, including secure-only UI
APIs. Existing engine or addon implementations win. Native record results
receive their documented mixin from the loaded client Lua. This changes only
the simulator environment; it exposes no untyped API to Selu programs.
The baseline world has no guild ranks, queued battlegrounds, learned
specializations, pet collection, pet-battle ability catalog, preferred account
localities, or equipped Azerite item. Their native queries return empty results
with once-only unsimulated notes; no account files are read.
Missing constants and localization can still interrupt Blizzard startup; Core
and Full are not error-free compatibility environments.

Scenario `bag_slots` and `reagent_bag_slots` select supported ordinary and
reagent bag counts, excluding the backpack. Omitted fields use the single
`world::BAG_SLOT_DEFAULTS` table: `wow`/`wowf` use 4 ordinary and 1 reagent;
`wow_classic`, `wow_classic_era`, `wow_anniversary`, and `wow_classic_titan`
use 4 ordinary and 0 reagent. Their PTR/beta channels use the base product.
These are owner-selected simulator defaults, not client exports. An unknown
or unselected product claims neither capacity. Parsed client documentation
wins per member when it provides a value; effective native world state and
`Constants.InventoryConstants` agree.

The Scenario panel edits both counts and saves them in scenario TOML, for example:

```toml
bag_slots = 4
reagent_bag_slots = 1
```

Constants reads reflect scenario changes immediately. Because Blizzard caches
container topology during startup, Studio reloads in the worker when effective
counts change. The world state survives that reload. Direct simulator callers
can apply a Scenario and call `Session::reload` for the same source-driven UI
rebuild. No Blizzard globals or frame layouts are patched. Implicit binding XML
also loads from client storage, so source-checkout and CASC-only sessions use
the same Blizzard key-binding handlers.

Simulator Lua helpers capture private builtin/library snapshots when the VM
is created. Addons retain the real mutable global environment. Blizzard
startup errors are captured and later chunks continue. Missing native
implementations retain manifest-shaped defaults and once-only notes; explicit
empty-world models respect no-result APIs such as UnitPowerBarTimerInfo,
whose documented MayReturnNothing behavior terminates timer enumeration.
The baseline has no mirror timers: GetMirrorTimerInfo returns the UNKNOWN
sentinel consumed by Blizzard_MirrorTimer instead of inventing an active bar.

`SELU_SIM_PROFILE=1` enables exclusive phase timings in development builds.
Source construction batches layout; login handlers query live geometry. Trace
event records remain available, while partial startup frame snapshots are omitted.
Normal event snapshot history resumes after startup. Blizzard source execution
uses bounded count-hook quanta; user addon instruction accounting remains
precise, including coroutine resumes. Four bounded simulated frames settle
Blizzard's initial dirty layout propagation before Studio's first preview.
The worker reports loading progress, captured errors, top missing natives and
elapsed time. The current visual/performance receipt is maintained separately
under `E:/AgentData/reports/default-ui/`; passing focused tests does not imply
complete HUD or native rendering fidelity.

Blizzard Edit Mode performs more than 10,000 protected callbacks while searching
registered systems for raid-frame settings. Default UI sessions allow 100,000
callbacks per dispatch, with the existing instruction/depth limits; addon-only
sessions retain the 10,000 callback limit. UPDATE_CHAT_WINDOWS initializes the
synthetic profile after VARIABLES_LOADED. FontString line height uses the client
font metrics. Model view insets retain their values but do not render a 3D model.

The installed 70790 atlas metadata has multiple members for a named element.
Prefer a locally readable payload when the first atlas set is missing: the
micro-menu base sheet 4708813 is unavailable here, while set 1 sheet 8200846
is installed. Candidate headers must match the full reversed encoding key and BLTE signature;
payload reads still verify CASC content hashes. If every
candidate is missing, Studio draws the same generic missing-texture marker
for every region. This is an availability choice, not active atlas-set emulation.

Source text is cached under LOCALAPPDATA/Selu/ui-source by source root and
CASC build key. The cache holds no VM or player state. Checkout fallback
entries revalidate file size and modification time; malformed cache files
are discarded. Source loading remains on Studio's worker. The reported
startup duration includes Session construction, login and four settling
frames, excluding time idle before the load command.

Layout reuses dependency/visit scratch arrays, and style-only changes do not
force a full geometry pass. Frame setters retain only fields they can mutate;
unrelated frame calls do not decode textures. Events use a live ordered
subscription index rather than scanning every region. No hidden-subtree
geometry is skipped: login scripts may query those frames. Native method tables
serve known calls directly; manifest fallback runs only for unknown methods.
The native count-hook fast path charges the same budget at the same quanta and
delegates stale-source/budget faults to mlua's protected hook. XML runtime and
inline script compilation are cached per VM/node, without caching player state.
`SELU_SIM_PROFILE_LUA_SAMPLES=1` adds development-only instruction samples;
these are not wall-time samples. Template child handlers dispatch by tag; parsed
mixin-name lists and empty names are reused while mixin tables remain dynamic.
The count-hook caches the current native state pointer without changing budget
quanta or fault handling; destruction invalidates that pointer. The instruction
counter uses a checked RefCell on the already thread-confined VM; borrow guards
are released before entering Lua. Studio writes the load receipt to stderr in
one batch while keeping every diagnostic in the UI. Separate development timers
cover addon loading, receipt construction/output and command observation. On
Windows the profile also reports worker scheduled CPU time since the first span,
separately from exclusive wall times. This does not identify the cause of any
wall-time variation.

Preview input is batched onto the worker: hover/leave, mouse phases, wheel,
keyboard/text and modifiers use native widget state and Blizzard handlers.
XML script autoEnableInput follows the schema default. Pointer motion starts
registered drags once, updates movable frames and sliders while held, and ends
the drag on release. StartMoving follows cursor deltas until StopMovingOrSizing,
with scale conversion and screen clamping. Preview raw pointer events preserve
press/release order and use that same native path. Full text-editing keys remain
incomplete. A client-backed Studio test feeds raw egui input through the shared
preview adapter and worker to open bags, hover tooltips, scroll chat and move a
frame before release.
Container APIs read the same bag slots as Scenario. Item IDs currently receive
explicitly synthetic names, count 1, quality 1 and generic question-mark art;
item-data completion uses the normal event subscription dispatcher.
SetAttribute fires OnAttributeChanged on every write, including equal values;
SetAttributeNoHandler remains silent, as used by UIParentPanelManager.

The client-backed interaction binary owns one thread-confined Session and queues
cases onto it. Each case closes source panels, clears focus/held keys and resets
changed bag state. A failed case rebuilds the fixture before the next case.

Default UI TOCs honor addon-level AllowLoadGameType/ExcludeLoadGameType in
addition to per-file filters. A Forever session excludes Plunderstorm-only
packages, including the training lobby. Native frame descriptions are unique
and deterministic, preventing Blizzard custom font names from overwriting the
Lua `table` library. Generic table descriptions remain deterministic.

The empty-world chat profile registers system messages, supplies a visibly
synthetic server greeting after entering the world, and supports the native
transition used by Blizzard's print handler. The preview fixture also prints
its Minimap-anchor confirmation into the normal chat buffer. SecondsFormatter
configuration and securecopy graph copying support aura setup; native taint and
localized duration rendering remain unmodeled.

### Import SavedVariables in Studio

In Scenario > Saved variables, set the WTF folder override if needed, then
choose account and realm/character, and Load. The account list is read when the
section opens or the folder changes (Rescan accounts reads it again); an empty or
unreadable `Account` folder is explained under the pickers. The default is the
configured install's product folder (`_retail_`, `_forever_`, etc.) plus `WTF`.
Build the project first so its TOC is available. Studio remembers the selection
per project in its own settings. Load restarts and seeds the declared values
before addon loading; Clear restarts with empty saved data.

Imports are read-only data parsing, never Lua execution. Only TOC SavedVariables
and SavedVariablesPerCharacter names are imported. Skipped names, missing files
and names, and file:line parse errors appear below the controls. A malformed file
is skipped as a whole. Config.wtf and CVars are outside this feature. Logout and
reload never write to the game install. Non-finite numbers are parsed but refused
by the existing session saved-data validator.

The read-only `default_ui_probe --micro-art` diagnostic reports every registered
micro-menu atlas member, sheet/set/FileDataID, bounds, declared dimensions and
installed decoded dimensions. In the tested build, 51 members use installed
alternative sheet 8200846 (1024x512), while 17 named variants have only missing
sheet 4708813; the generic missing-texture look remains for these. No runtime
atlas-name or frame-name substitutions are made. Unpositioned quest-money,
backpack currency and excluded Mainline micro-button helpers are retained until
Blizzard anchors them. The empty navigation world returns no native navigation
frame, allowing source scripts to hide the navigation decoration.

## Plain Lua addons in Studio

File > Open also accepts an addon folder containing a TOC without `selu.toml`.
Studio loads that folder directly, with no compiler step. Rebuild and save watching
reload the addon through the simulator's existing TOC/XML loader. Recent folders,
client assets, the default UI option and Scenario saved-variable seeds use the same
session path. No Selu declarations or Lua imports are created.

The TOC Interface number selects the newest matching non-fixture target manifest;
otherwise the current target or newest wowf manifest is used. Lua completion and
hover use that manifest, including namespace members and colon widget methods.
Project identifiers are collected with a tolerant scan; receiver types and Lua
programs are not type checked. Lua and XML files have syntax colours. Runtime
errors with a known project file and line appear in the clickable Problems list.

### Lean Core environment (SL-31)

The default root list is defined once in crates/selu-sim/src/loader.rs as
CORE_UI_ADDONS. It includes UIParent, tooltips, minimap, chat, Combat Log,
bag buttons, queue status, World Map, objective/content tracking, and the real
unit/raid frames, aura and panel services required by those systems.
The last two complete dependencies used implicitly by the action-bar and Edit
Mode code pulled in by the minimap: bag topology and group-finder anchoring.
Studio exposes an override list in Run > Game Installs. Required TOC dependencies
and the native shared-library pass use the same loader as Full. Core roots
retain their bootstrap order (secure roots first), with required dependencies
before each root. This supplies implicit map/panel/widget dependencies which
the complete UI normally has already loaded. No named-frame substitutes are
installed. Root lists survive reload. Missing source leaves the environment unavailable rather
than manufacturing frames. No required dependency is excluded merely to hide
its errors. Missing client localization uses synthetic labels, while
undocumented legacy aliases use simulator identities as described below.

Studio upgrades an exact saved copy of the previous shipped Core defaults once.
Other custom lists stay unchanged, and a versioned explicit override can still
choose the old subset. Current defaults are omitted from saved settings so later
Core additions follow the simulator defaults rather than a stale saved copy.

Combat Log is included because the chat configuration initializes its filter
defaults at login. It adds three addons through required TOC dependencies in
the measured client. Localized positional formatting (`%1$s`, `%2$d`) reorders
arguments before delegating conversion to Lua's native formatter. Secure method
calls preserve the receiver, return values and captured-error boundary.

World Map and objective tracking are real Core roots. World Map ships under
the same addon name in the five installed client products checked locally.
Classic-family clients do not ship a separate Blizzard_ObjectiveTracker;
their older quest-watch UI stays owned by their own FrameXML. Unavailable
built-in roots are reported as notes; unavailable custom roots remain errors.
No required TOC dependency is removed to suppress an error.

Map terrain, polygons and points of interest are not yet decoded from the
client's database. The synthetic world supplies one untextured canvas sized
to its viewport, with a once-only note; no client map IDs, texture IDs or map
tables are shipped or borrowed from another product. Runtime documentation
retains nullable and empty-return flags for native fallback construction.
Native unit-position/blob configuration
is retained, but those widgets do not paint world geometry yet.

Real UI mode removes only simulator manifest stand-ins for Lua-defined helpers;
it preserves implemented natives and addon replacements. An unloaded optional
Lua mixin/helper stays nil, allowing Blizzard's own availability checks to work.
None mode retains its existing manifest simulation behavior. Animation-group
template inheritance applies mixins and base animation progress. Native mouse
registration, per-button pass-through and parent-key assignment use shared
widget/input state, including Studio's preview.

Text markup resolves `|cnNAME:text|r` through the selected client's GlobalColor
table. Hex colors, reset markers, hyperlink labels, inline texture and atlas
icons, escaped pipes and `|n` line breaks are decoded; unresolved atlas markup
is stripped. Unknown named colors use the surrounding text color. Borrowed
interface text can lack product-specific tags. The loader reads source text
roles before running addons: string consumers, helper label/text arguments and
typed-variable names identify additional synthetic labels across files.
Declared numeric/boolean values and field/index projections retain their types.
Numeric legacy globals are never inferred as text.

The empty account has no store purchases or preferred play-setting features.
There is no pending quest-session invitation. Forbidden-frame creation uses
the regular template loader and records forbidden status, including inheritance
from a forbidden parent; secure execution and taint enforcement remain limited.
Locale enumeration exposes the known current locale name; its unavailable
numeric identifier remains nil with a once-only note. Pending LFG applications
and pet battle queues are empty. Binding enumeration reads registered XML
binding bodies, headers and assigned keys; it never reads account bindings.

Undocumented `LE_*` globals share a session identity catalog with undocumented
`Enum` members and typed native return values. Own-client enum values win.
Unknown aliases receive stable synthetic identities with once-only notes;
these are simulator behavior, not copied client numbers. Source references
register counted families before Lua runs. Their synthetic identities are
dense, and each `NUM_LE_*` returns the number of distinct assigned identities
in that family, including later assignments. Spelling normalization connects
legacy aliases to enum members (including the legacy ERR abbreviation).
Synthetic identities do not claim the client's undocumented ordering or bit
mask meanings. None mode installs no legacy catalog.

Ordered `table.removevalue` compacts the array and returns the removed count.
This allows Blizzard's pools to remove released frames before their Lua
accessors are invalidated, rather than keeping stale entries in active lists.

The client-backed core_ui integration test uses SELU_DEFAULT_UI_SOURCE and SELU_CLIENT_INSTALL and records elapsed startup. Run it separately with --ignored --test-threads=1. Full interaction tests still explicitly request Full. Neither test reads account data or starts the game.

Texture mask attachments survive snapshots. Studio does not paint MaskTexture
regions directly; solid-color textures multiply attached mask alpha in the
mask's own bounds and atlas UVs. Multiple masks combine multiplicatively and
the resulting alpha image is cached. Masks on file textures and gradients are
not yet rendered.

### Blizzard content

The simulator reads Blizzard's Lua/XML, art, fonts and API values at runtime
from the user's own installation or their local source checkout. That content
is never committed or redistributed with the simulator. Repository test
fixtures are self-written; client-backed tests use external local files.
Screenshots made with client art stay local.

## Taint (SL-35)

The client runs Blizzard's code secure and addon code insecure. Once addon
code runs inside a call, the rest of that call is tainted by the addon, and
protected actions in it are refused. The simulator models this at runtime, so
the taint errors addons hit in the game reproduce in tests and in Studio.

- **Who owns code.** Every chunk an addon's TOC loads belongs to that addon.
  Blizzard's chunks and the simulator's own are secure. A chunk name both
  load stays secure, so Blizzard code is never tainted by mistake.
- **How taint spreads.** A native call hook taints the current call as soon
  as it enters an addon function. That covers event and script handlers,
  `hooksecurefunc` and `HookScript` hooks, timers, and Blizzard code calling
  an addon closure directly (for example a layout calling an addon's extent
  calculator). Taint stays for the rest of the call. Call tracking starts
  when the first addon is loaded, so Blizzard's UI load pays nothing for it.
- **Where it resets.** Every engine entry (an event, a script, a timer, an
  input action) starts secure. `securecall`, `securecallfunction`,
  `CreateSecureDelegate` and `secureexecuterange` give each callback the
  caller's taint and restore it afterwards, so a callee's taint never
  reaches the caller.
- **Attribute handlers.** `OnAttributeChanged` runs with the handler's own
  security even when insecure code called `SetAttribute`, as in the client:
  that is how secure code (for example `SecureHelper.lua`) accepts requests
  from addons and checks the values with `issecurevalue`. Other handlers run
  inside the call that triggered them and inherit its taint (an insecure
  `Show()` taints the frame's `OnShow`).
- **Refused actions.**
  - On a protected frame in combat, a tainted call to `Show`, `Hide`,
    `SetShown`, `SetPoint`, `SetAllPoints`, `ClearAllPoints`, `SetParent`,
    `SetSize`/`SetWidth`/`SetHeight`, `SetScale`, `SetAttribute`,
    `SetFrameStrata`/`SetFrameLevel`, `Raise`/`Lower`, `EnableMouse` or
    `RegisterForClicks` does nothing and raises `ADDON_ACTION_BLOCKED`.
  - A protected API function (manifest restriction `SecureOnly`, the
    documentation's `IsProtectedFunction`) called from tainted code does
    nothing and raises `ADDON_ACTION_FORBIDDEN`, in or out of combat.
  - Each refusal is logged as `taint: <EVENT> <addon> <action>`, recorded in
    the trace, and fires the client's event with the addon and the action.
    `Session::taint_log()` returns them.
- **Protected frames.** `protected="true"` in XML, directly or inherited from
  a template (Blizzard's `SecureFrameTemplate` family), marks a frame
  protected; `IsProtected()` reports it.
- **Inspection.** `issecure()` reports the current call. `forceinsecure()`
  taints it as `*** ForceTaint_Strong ***`.

Not modeled yet: per-variable and per-value taint (`issecurevariable` and
`issecurevalue` report every value secure, with a once-only note), taint carried by values written to tables,
and protection inherited through anchoring. The console's `eval` runs secure.

## Interactive agent driver (`--agent` / `--mcp`) and `selu sim`

Studio and the CLI expose first-class automation for AI agents and scripts across
both Selu projects (`selu.toml`) and plain Lua addons (`*.toc`):

- **`selu sim [path]`**: runs an in-process `selu-sim` session with auto-detected
  project kind and target inference (`--ui core|full|none`, `--build`, `--slash`,
  `--eval`, `--scenario`, `--advance`, `--post-slash-advance`, `--assert-clean`,
  `--json`), and can delegate one-shot `--screenshot <png>` captures to the
  sibling `selu-studio` binary.
- **`selu-studio --agent`** and **`selu-studio --mcp`**: run Studio's real
  off-screen GPU renderer (1600×980) in a persistent session over stdin/stdout
  (newline-delimited JSON for `--agent`, stdio JSON-RPC 2.0 MCP server for
  `--mcp`; diagnostics on stderr only). Both expose 11 shared tools
  (`selu_launch`, `selu_slash`, `selu_input`, `selu_fire`, `selu_advance_time`,
  `selu_eval`, `selu_snapshot`, `selu_screenshot`, `selu_logs`, `selu_reload`,
  `selu_close`), supporting frame-name center resolution for mouse/drag input and
  repeatable mid-session PNG screenshots cropped to the game preview rectangle.
- **`selu doctor [--json]`**: verifies manifest stores, local client installs
  (`.build.info`), `SELU_UI_SOURCE` / `default_ui_source`, and `selu-studio`.

See [docs/AGENT-WORKFLOW.md](AGENT-WORKFLOW.md) for full command flags, JSON
schemas, MCP client configs, and tool references, and
[docs/skills/selu-addon-dev/SKILL.md](skills/selu-addon-dev/SKILL.md) for the
reusable agent skill.

# Keybindings

```ts
keybinding("MyAddon_TOGGLE_PANEL", L`Toggle the panel`, () => {
  print("Panel toggled");
}, L`My addon`);

keybinding("MYADDON_TOGGLE_BAGS", L`Toggle bags`, () => {
  print("Bags toggled");
}, null, false, "My Addon");
```

Arguments are a literal name, string label, callback callable without arguments,
optional string (or `null`) header, optional literal `runOnUp` boolean (default
false), and optional non-empty single-line string literal `category`. Pass
`null` for `header` when setting `category` without emitting a `header`
attribute or `BINDING_HEADER_<name>` global. With `runOnUp` true the client
invokes the action on both press and release; the callback currently receives no
key-state argument. Use the default for toggle actions.

Use ASCII letters, digits and underscores, starting with a letter or underscore.
The build requires the addon name (ASCII case-insensitive) followed by `_` and a
nonempty action, and rejects duplicate names across reachable modules. Choose an
addon name that is itself an ASCII identifier. Diagnostics SELU0660-0669 cover
arity, identifier, addon prefix, labels, callback, runOnUp, duplicate names,
name collisions, top-level placement and category literals. Local declarations
shadow this built-in just as they shadow `command`.

The build writes `Bindings.xml` beside the addon Lua in every target folder, or
once in shared layout. It never adds this file to the TOC: the client discovers
that special filename in the addon directory. Each XML entry calls
`MyAddon_TOGGLE_PANEL_Binding()`, a global holding the callback. Lua also sets
`BINDING_NAME_MyAddon_TOGGLE_PANEL` and, when a non-null header is supplied,
`BINDING_HEADER_MyAddon_TOGGLE_PANEL`. The XML `header` attribute uses that
binding identifier while its text lives in the header global. When `category` is
supplied, the XML entry includes `category="..."` with XML attribute characters
(`&`, `"`, `<`, `>`) escaped. Labels and headers accept existing `L`
templates and participate in locale key collection and the existing runtime
translation table. They are evaluated at registration time.

Bindings must be direct top-level module statements (SELU0668), so every XML
entry has a registered callback before input begins. Binding callbacks close over
ordinary module locals. These names are public client entry points: do not reuse
them for your own declarations. Colliding source names are rejected (SELU0667),
including declarations later in the module. Named types for labels, headers and
callbacks are resolved to their underlying shapes. Bindings do not assign default
keys or bypass secure client restrictions.

The simulator does not model keyboard binding dispatch. Its TOC loader continues
to load the Lua while ignoring the adjacent unlisted Bindings.xml. Tests can
invoke the generated global directly; a future simulator input action can use
that same entry point. Native client input acceptance remains an owner check.

# Hidden settings

Some of Juno's switches have no row in Settings. Each is reached the same way: a `get_*` / `set_*` command pair, a key in `~/Library/Application Support/com.juno.desktop/app_settings.json`, and a default that keeps the ordinary behaviour. "Reset all settings" puts every one back on its default.

## The bar

| Switch | Key in `app_settings.json` | Default | What off does |
|---|---|---|---|
| Gravity wells | `gravity_wells_enabled` (top level) | on | No drop indicator. The bar stays exactly where it is dropped, pulled back onto its display if it hangs over an edge, and reopens there. |
| Display follow | `follow_cursor_display` inside `floating_bar` | on | The bar stays on its display when the cursor moves to another one. It is still moved if its own display goes away. |

Display follow used to be the "Follow me across displays" row in Settings > General. That row was removed in #1257, and the key and default were not changed.

## How to toggle

**While Juno runs (takes effect at once):** in any Juno window's devtools console (a dev build):

```js
await window.__TAURI__.core.invoke('set_gravity_wells_enabled', { enabled: false })
await window.__TAURI__.core.invoke('set_follow_cursor_display_enabled', { enabled: false })
```

Pass `true` to turn either back on. `get_gravity_wells_enabled` and `get_follow_cursor_display_enabled` read the current value.

A release build has no devtools, so there the file edit below is the only way to change them.

**From the file:** quit Juno first, edit `app_settings.json`, then launch. Juno keeps its own copy of the store while it runs and writes it back over the file, so an edit made while it is running is lost.

```json
{
  "gravity_wells_enabled": false,
  "floating_bar": { "follow_cursor_display": false }
}
```

A value that is not `true` or `false` counts as the default.

## One edge worth knowing

The bar asks Rust for the gravity wells value when it mounts. If that answer has not arrived by the first drag (a cold start on a busy Mac), the drag waits at most 150ms and then uses the default, which is on. So the very first drag after launch can show the drop indicator and snap with wells switched off. Every drag after the answer arrives uses the stored value.

## Where they live

- `src-tauri/src/commands/gravity_wells.rs`: a standalone store key. The bar keeps a copy (`src/lib/gravityWells.ts`), updated by the `bar-gravity-wells-changed` event.
- `src-tauri/src/commands/display_follow.rs`: a field of the floating bar section, written through `SettingsManager`. It arms `platform/cursor_follow.rs` directly.

Other hidden switches follow the same pattern: `cost_logging_enabled` (`commands/cost_log.rs`) and the Claude CLI `effort` (`providers[].effort`).

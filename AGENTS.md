# rex-grapple

Single Rust binary (`src/`) + thin Rex Lua plugin (`lua/rex-grapple/init.lua`).

## Commands

Run Cargo through `mise` so `mr-boxington` (`mbx`) wraps builds and shares the cache:

```sh
mise run build      # debug build
mise run test       # cargo nextest run
mise run lint       # hk check --all (cargo fmt, clippy -D warnings, stylua, pkl)
mise run lint-fix   # hk fix --all
mise run ci         # build + test + lint
mise run install    # release build -> bin/rex-grapple
```

After changing `lua/rex-grapple/init.lua`, validate with `rex config check` (and `rex config reload` if testing live).

## Architecture & Invariants

- **Pure theme-native ANSI in `src/hints.rs`:** Style exclusively with ANSI 1–6 palette slots (`DarkRed`, `DarkGreen`, `DarkYellow`, `DarkBlue`, `DarkMagenta`, `DarkCyan`) plus `Attribute::Dim`, `Bold`, `Underlined`, `Reverse`. Never emit hardcoded RGB hexes or `Color::Black`/`Color::DarkGrey` (some Rex themes like Pumpkin Patch map `ansi[0]`/`ansi[8]` to bright sage, breaking contrast).
- **Rex API contract (`src/rex.rs`):**
  - `api_call` must include `"session_id"` in the JSON payload (`session.view`, `session.focus_block`, `session.zoom_block`, `session.new_split`, `session.new_window` reject calls without it).
  - `session.new_split` / `session.new_window` require `layout = { block = { flavor = "com.superlogical.terminal.shell", label = ..., options = { shell = "none", command = ... } } }`.
  - Wrap `$EDITOR` commands in `/bin/zsh -ic "<editor> \"$@\"" edit ...` and use `/usr/bin/open` on macOS — Rex's launchd `PATH` lacks user tools.
- **Rex Lua contract (`lua/rex-grapple/init.lua`):**
  - User action names must use underscores (`grapple_*`), never dots (Rex reserves dotted names for clients/block types).
  - Layout `rect` from `rex.session.view` is a 1-indexed 4-element array `{ x, y, w, h }`, not a keyed table.
- **`fzf` reload ordering (`src/extract.rs`):**
  - In `fzf` bindings (`ctrl-f`, `ctrl-g`), always run `transform-prompt(... --next-filter|--next-scope --prompt)` **before** `reload(...)`. `reload` is asynchronous; putting `reload` first races `state.json` and leaves the prompt one step behind the list.
- **Pattern changes (`src/patterns.rs`):**
  - Add a unit test in `patterns::tests` for every regex or filter-order change.
  - `FilterKind::Word` is the default for `extract`; `FilterKind::All` stays last in `FilterKind::ORDER` and excludes generic `word` tokens.

# rex-grapple

Fast, single-binary terminal picker for [Rex](https://www.superlogical.com/rex): viewport hints, 2-char smartcase leap, and `fzf`-powered fuzzy extraction.

## Demo

https://github.com/user-attachments/assets/ed6c49d2-77c5-4d00-bd02-8d3f62e5246a

[Download the demo (MP4)](docs/media/rex-grapple-demo.mp4)

## Features

All three operations work across every visible terminal pane in the active window (and automatically collapse to a single pane when zoomed or unsplit), prioritizing the focused pane first.

- **`grapple_hints` (Viewport Hints)** — Parses every visible pane in the active window through `vt100` (joining soft-wrapped lines) and places prefix-free home-row hints on URLs, file paths (`path:line:col`, `~/...`, `./...`), git SHAs, UUIDs, IPv4 addresses, Docker images, and Kubernetes pods.
  - Shortest labels land on the focused pane first, nearest the bottom of the screen (closest to your prompt).
  - All matches share the Rex theme’s red accent (ANSI 1), with reversed hint badges and dimmed surrounding text.
  - Contextual post-pick action bar:
    - `c` / `Enter` — **Copy** (OSC 52 + `pbcopy`/`wl-copy`/`xclip`)
    - `j` — **Copy-mode jump** (focuses the target pane and lands Rex's native copy-mode cursor at the token)
    - `o` — **Open** URL in browser (or on the local viewer machine via `grapple_open_url` for remote Rex hosts) / open file path (resolved against the target pane's `cwd`)
    - `e` — **Edit** `file:line:col` in `$EDITOR` in a right split beside the target pane
    - `t` — **Tab** — open `file:line:col` in `$EDITOR` in a new Rex tab
    - `p` — **Paste** into the source (originally focused) pane (`Shift+hint` pastes directly; `Ctrl+hint` opens directly)
- **`grapple_leap` (2-Char Smartcase Leap)** — Type any 2 characters (case-insensitive unless either char is uppercase) to hint every match across the active window. Selecting a hint highlights the containing token and overlays the matched starting character so you can jump straight there in copy mode (`j` / `Enter`) or act on the token (`c`, `o`, `e`, `t`, `p`).
- **`grapple_extract` (Fuzzy Extract)** — Configurable floating `fzf` popup over terminal output across the active window (focused pane's newest output first):
  - Live filter cycling (`Ctrl-f`): `word → line → url → osc8 → path → quote → s-quote → all` (starts on `word`, like `extrakto`). The `osc8` filter searches terminal hyperlinks by visible label or destination; copy and paste use the destination.
  - Live scope toggling (`Ctrl-g`): `window` (visible screen of each terminal pane in the active window) ↔ `scrollback` (bounded terminal history).
  - `Shift-Tab` multi-select, `Enter` paste into the originally focused pane, `Tab` copy to clipboard. Multiline paste requires bracketed paste support in the receiving program; otherwise use `Tab` to copy.
  - `Ctrl-O` opens one HTTP(S) link or file path; `Ctrl-E` opens one file in the configured editor. Relative paths resolve from the pane that produced the result; identical relative paths from different panes are listed separately.

## Requirements

- [Rex](https://www.superlogical.com/rex) (macOS or Linux)
- `fzf >= 0.48` (required for `grapple_extract` live filter/scope switching)
- On Linux: `xdg-open` for `open`, and `wl-copy` / `xclip` / `xsel` as local clipboard fallbacks alongside OSC 52.
- Building from source / development: [mise](https://mise.jdx.dev) (manages Rust, `mr-boxington` (`mbx`), `fzf`, `cargo-nextest`, `hk`, `pkl`, `stylua`, `shellcheck`, `shfmt`).

## Installation

### Prebuilt binary (recommended)

1. Run the installer (downloads the matching macOS/Linux release tarball, verifies `SHA256SUMS`, and installs into `~/.config/rex/plugins/rex-grapple` without editing your Rex config):

   ```sh
   curl -fsSL https://raw.githubusercontent.com/PrayagS/rex-grapple/main/scripts/install.sh | sh
   ```

   Override defaults with `REX_GRAPPLE_VERSION=vX.Y.Z` or `REX_GRAPPLE_DIR=/custom/path`.

2. Load the plugin in `~/.config/rex/init.lua`:

   ```lua
   local grapple_dir = os.getenv("HOME") .. "/.config/rex/plugins/rex-grapple"
   dofile(grapple_dir .. "/lua/rex-grapple/init.lua").setup({
   	keys = {
   		hints = "alt+g",
   		leap = "alt+shift+g",
   		extract = "alt+e",
   	},
   })
   ```

3. Validate and reload Rex:

   ```sh
   rex config check
   rex config reload
   ```

To update to a new release, re-run the install command and then `rex config reload`.

### Build from source

```sh
git clone https://github.com/PrayagS/rex-grapple ~/.config/rex/plugins/rex-grapple
cd ~/.config/rex/plugins/rex-grapple
mise install
mise run install
```

Then add the `dofile(...)` snippet above to `~/.config/rex/init.lua` and run `rex config check && rex config reload`. To update a source checkout: `git pull && mise run install && rex config reload`.

## Configuration

All options in `setup(opts)` are optional:

```lua
local grapple_dir = os.getenv("HOME") .. "/.config/rex/plugins/rex-grapple"
dofile(grapple_dir .. "/lua/rex-grapple/init.lua").setup({
	-- Path to the rex-grapple binary (default: <plugin-dir>/bin/rex-grapple)
	binary = grapple_dir .. "/bin/rex-grapple",

	-- Editor used by `e` (split) and `t` (tab). Defaults to $EDITOR or "nvim".
	editor = "nvim",

	-- Override rex or fzf binary paths if not in their default locations
	rex_bin = nil,
	fzf_bin = nil,

	-- Extract popup layout
	extract = {
		position = "top-right", -- top-right | top-left | bottom-right | bottom-left | top | bottom | left | right | center | full
		width = 0.35,           -- fraction in (0, 1] (default: 0.35, or 1.0 for top/bottom/full)
		height = 0.32,          -- fraction in (0, 1] (default: 0.32, or 1.0 for left/right/full)
		relative = "window",    -- "window" (default) or "pane"
	},

	-- Keybindings are opt-in (setup({}) binds no keys so it never collides
	-- with your existing Rex config). Omit any entry to leave it unbound.
	keys = {
		hints = "alt+g",         -- or e.g. "ctrl+a>space" with a tmux-style prefix
		leap = "alt+shift+g",    -- or e.g. "ctrl+a>f"
		extract = "alt+e",       -- or e.g. "ctrl+a>tab"
	},
})
```

Unknown option names in `setup(opts)`, `opts.extract`, or `opts.keys` raise a config error during `rex config check`.

### Rex Actions

| Action | Description |
| --- | --- |
| `grapple_hints` | Viewport hints overlay across all visible terminal panes in the active window |
| `grapple_leap` | 2-char smartcase leap overlay across all visible terminal panes in the active window |
| `grapple_extract` | Fuzzy extract popup (accepts `{ filter = "word" \| "line" \| "url" \| "osc8" \| "path" \| "quote" \| "s-quote" \| "all", scope = "window" \| "scrollback" }`) |

## Development

This project uses `mise` with [Mr Boxington (`mbx`)](https://mr-boxington.jdx.dev/) for shared Cargo build caching, `cargo-nextest` for tests, and `hk` for linting (`cargo fmt`, `cargo clippy`, `stylua`, `shellcheck`, `shfmt`, `pkl`).

```sh
mise run build      # Debug build (cached via mbx)
mise run test       # Run unit tests (cargo-nextest)
mise run lint       # Run all linters (hk check --all)
mise run lint-fix   # Auto-fix formatting & lints (hk fix --all)
mise run ci         # Build + test + lint
mise run install    # Build release binary to bin/rex-grapple
```

To enable git pre-commit hooks:

```sh
hk install
```

## Releases

GitHub Actions runs `mise run ci` on the latest GitHub-hosted Ubuntu and macOS images for pushes to `main`.
To publish a release, push a `vX.Y.Z` tag from a passing commit on `main`. Actions publishes
macOS and Linux tarballs for arm64 and x86_64, plus the `SHA256SUMS` file used by the installer.
The Linux binaries are built on Ubuntu 22.04 and require glibc (not musl).

## License

MIT — see [LICENSE](LICENSE).

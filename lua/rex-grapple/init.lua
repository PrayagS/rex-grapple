-- rex-grapple: fast single-binary viewport hints, 1-char leap, and fzf fuzzy extraction for Rex.
-- Load from ~/.config/rex/init.lua:
--   dofile(os.getenv("HOME") .. "/dev/rex-grapple/lua/rex-grapple/init.lua").setup{}

local M = {}

local TERMINAL = "com.superlogical.terminal"
local ROOT_DIR = debug.getinfo(1, "S").source:gsub("^@", ""):match("^(.*)/lua/rex%-grapple/init%.lua$")
local DEFAULT_BIN = ROOT_DIR .. "/bin/rex-grapple"

local function find_rect(node, id)
	if node == nil then
		return nil
	end
	if node.block_id == id then
		return node.rect
	end
	if node.split then
		return find_rect(node.split.before, id) or find_rect(node.split.after, id)
	end
	return nil
end

local function pane_cwd(ctx)
	local ok, p = pcall(rex.block.call, TERMINAL, "process", { block_id = ctx.block_id })
	if ok and p and p.foreground and p.foreground.cwd and p.foreground.cwd ~= "" then
		return p.foreground.cwd
	end
	return os.getenv("HOME")
end

local function own_tailscale_url(rex_bin)
	local r = rex.exec({ rex_bin, "api", "call", "server.status" }, { timeout = 5 })
	if r and r.ok then
		local s = rex.json.decode(r.stdout)
		return s and s.tailscale and s.tailscale.https and s.tailscale.https.url
	end
	return nil
end

local function locate_pane(ctx)
	local view, err = rex.session.view({})
	if view == nil then
		error(err, 0)
	end
	for _, w in ipairs(view.windows) do
		for _, layer in ipairs(w.layers) do
			local rect = layer.layout and find_rect(layer.layout, ctx.block_id)
			if rect then
				return w, rect
			end
		end
	end
	error("rex-grapple: focused pane not found in session layout", 0)
end

local function clamp01(v, fallback)
	local n = tonumber(v)
	if n == nil or n <= 0 then
		return fallback
	end
	if n > 1 then
		return 1
	end
	return n
end

local function compute_extract_bounds(pane_rect, cfg)
	local pos = (cfg and cfg.position) or "top-right"
	local base = (cfg and cfg.relative == "pane") and pane_rect or { 0, 0, 1, 1 }
	local bx, by, bw, bh = base[1], base[2], base[3], base[4]

	local default_w = (pos == "top" or pos == "bottom" or pos == "full") and 1.0 or 0.35
	local default_h = (pos == "left" or pos == "right" or pos == "full") and 1.0 or 0.32
	local w = bw * clamp01(cfg and cfg.width, default_w)
	local h = bh * clamp01(cfg and cfg.height, default_h)

	if pos == "top-left" then
		return { bx, by, w, h }
	elseif pos == "top-right" then
		return { bx + (bw - w), by, w, h }
	elseif pos == "bottom-left" then
		return { bx, by + (bh - h), w, h }
	elseif pos == "bottom-right" then
		return { bx + (bw - w), by + (bh - h), w, h }
	elseif pos == "top" then
		return { bx + (bw - w) / 2, by, w, h }
	elseif pos == "bottom" then
		return { bx + (bw - w) / 2, by + (bh - h), w, h }
	elseif pos == "left" then
		return { bx, by + (bh - h) / 2, w, h }
	elseif pos == "right" then
		return { bx + (bw - w), by + (bh - h) / 2, w, h }
	elseif pos == "center" then
		return { bx + (bw - w) / 2, by + (bh - h) / 2, w, h }
	elseif pos == "full" then
		return { bx, by, bw, bh }
	end
	return { bx + (bw - w), by, w, h }
end

local function file_exists(path)
	local f = io.open(path, "r")
	if f then
		f:close()
		return true
	end
	return false
end

local function first_existing(candidates, fallback)
	for _, p in ipairs(candidates) do
		if p and p ~= "" and file_exists(p) then
			return p
		end
	end
	return fallback
end

local VALID_OPTS = {
	binary = true,
	editor = true,
	rex_bin = true,
	fzf_bin = true,
	extract = true,
	keys = true,
}

local VALID_EXTRACT_OPTS = {
	position = true,
	width = true,
	height = true,
	relative = true,
}

local VALID_KEYS_OPTS = {
	hints = true,
	leap = true,
	extract = true,
}

local function check_keys(tbl, allowed, context)
	if type(tbl) ~= "table" then
		return
	end
	for k in pairs(tbl) do
		if not allowed[k] then
			error(string.format("rex-grapple: unknown option %q in %s", tostring(k), context), 0)
		end
	end
end

function M.setup(opts)
	opts = opts or {}
	if type(opts) ~= "table" then
		error("rex-grapple: setup(opts) expects a table", 0)
	end
	check_keys(opts, VALID_OPTS, "setup(opts)")
	if opts.extract ~= nil then
		if type(opts.extract) ~= "table" then
			error("rex-grapple: opts.extract must be a table", 0)
		end
		check_keys(opts.extract, VALID_EXTRACT_OPTS, "opts.extract")
	end
	if opts.keys ~= nil and opts.keys ~= false then
		if type(opts.keys) ~= "table" then
			error("rex-grapple: opts.keys must be a table or false", 0)
		end
		check_keys(opts.keys, VALID_KEYS_OPTS, "opts.keys")
	end

	local home = os.getenv("HOME") or ""
	local bin = opts.binary or DEFAULT_BIN
	local editor = opts.editor or ""
	local extract_cfg = opts.extract or {}
	local rex_bin = opts.rex_bin
		or first_existing({
			home
				.. "/Library/Application Support/com.superlogical.rex/RexServer/Versions/Current/Rex Server.app/Contents/MacOS/rex",
			home .. "/.local/bin/rex",
			"/usr/local/bin/rex",
		}, "rex")
	local fzf_bin = opts.fzf_bin
		or first_existing({
			home .. "/.local/share/mise/installs/fzf/latest/fzf",
			"/opt/homebrew/bin/fzf",
			"/usr/local/bin/fzf",
			"/usr/bin/fzf",
		}, "fzf")

	local function open_overlay(ctx, subcmd, extra_args, is_extract)
		if ctx.session_id == nil or ctx.block_id == nil then
			error("rex-grapple: requires an active terminal pane", 0)
		end
		local w, rect = locate_pane(ctx)
		local zoomed = (w.zoomed_block_id == ctx.block_id)
		local cwd = pane_cwd(ctx)

		local cmd = { bin, subcmd, "--session", ctx.session_id, "--block", ctx.block_id }
		if subcmd == "hints" or subcmd == "leap" then
			cmd[#cmd + 1] = "--cwd"
			cmd[#cmd + 1] = cwd
			if editor ~= "" then
				cmd[#cmd + 1] = "--editor"
				cmd[#cmd + 1] = editor
			end
			if ctx.server then
				local url = own_tailscale_url(rex_bin)
				if url then
					cmd[#cmd + 1] = "--viewer"
					cmd[#cmd + 1] = url
				end
			end
		end
		if zoomed then
			cmd[#cmd + 1] = "--zoomed"
		end
		for _, a in ipairs(extra_args or {}) do
			cmd[#cmd + 1] = a
		end

		local bounds = is_extract and compute_extract_bounds(rect, extract_cfg) or rect

		local _, layer_err = rex.session.new_layer({
			window_id = w.window_id,
			bounds = bounds,
			focus = true,
			layout = rex.layout.block({
				flavor = TERMINAL .. ".shell",
				label = "rex-grapple",
				options = {
					cwd = cwd,
					command = cmd,
					env = {
						REX_BIN = rex_bin,
						FZF_BIN = fzf_bin,
					},
				},
			}),
		})
		if layer_err ~= nil then
			error(layer_err, 0)
		end
	end

	rex.action({
		name = "grapple_hints",
		title = "Grapple: Viewport Hints…",
		description = "Overlay hints on visible URLs, paths, SHAs, UUIDs, IPs, Docker/K8s tokens to copy, leap in copy mode, or open.",
		keywords = "hints thumbs fingers url path sha copy open leap",
		run = function(ctx)
			open_overlay(ctx, "hints", {}, false)
		end,
	})

	rex.action({
		name = "grapple_leap",
		title = "Grapple: Leap (2-Char Jump)…",
		description = "Type 2 smartcase chars to hint matching targets, then leap in copy mode, copy, open, or edit.",
		keywords = "leap jump easymotion word copy mode",
		run = function(ctx)
			open_overlay(ctx, "leap", {}, false)
		end,
	})

	rex.action({
		name = "grapple_extract",
		title = "Grapple: Fuzzy Extract…",
		description = "Bottom fzf drawer over terminal output with live Ctrl-f filters, Ctrl-g scopes, Shift-Tab multi-select.",
		keywords = "extract extrakto fzf fuzzy copy insert url path",
		args = { filter = "string?", scope = "string?" },
		run = function(ctx, args)
			local extra = {}
			if args and args.filter then
				extra[#extra + 1] = "--filter"
				extra[#extra + 1] = args.filter
			end
			if args and args.scope then
				extra[#extra + 1] = "--scope"
				extra[#extra + 1] = args.scope
			end
			open_overlay(ctx, "extract", extra, true)
		end,
	})

	rex.action({
		name = "grapple_extract_url",
		title = "Grapple: Fuzzy Extract URLs…",
		description = "Open fuzzy extractor filtered to URLs.",
		keywords = "extract url link fzf",
		run = function(ctx)
			open_overlay(ctx, "extract", { "--filter", "url" }, true)
		end,
	})

	rex.action({
		name = "grapple_extract_path",
		title = "Grapple: Fuzzy Extract Paths…",
		description = "Open fuzzy extractor filtered to file paths.",
		keywords = "extract path file fzf",
		run = function(ctx)
			open_overlay(ctx, "extract", { "--filter", "path" }, true)
		end,
	})

	-- Callback invoked by `rex-grapple` after closing the float to land Rex's native copy-mode cursor.
	rex.action({
		name = "grapple_copy_mode_jump",
		title = "Grapple: Copy Mode Jump",
		args = { row = "integer", col = "integer" },
		run = function(_, args)
			local row = tonumber(args.row) or 0
			local col = tonumber(args.col) or 0
			rex.client.queue("pane.copy_mode.enter")
			rex.client.queue("pane.copy_mode.move", { to = "screen_top" })
			if row > 0 then
				rex.client.queue("pane.copy_mode.move", { to = "down", count = row })
			end
			rex.client.queue("pane.copy_mode.move", { to = "line_start" })
			if col > 0 then
				rex.client.queue("pane.copy_mode.move", { to = "right", count = col })
			end
		end,
	})

	-- Callback for remote Rex hosts to open http(s) URLs on the local viewer machine.
	rex.action({
		name = "grapple_open_url",
		title = "Grapple: Open URL Locally",
		args = { url = "string" },
		run = function(_, args)
			if not args.url:match("^https?://") then
				error("grapple_open_url: only http(s) URLs allowed", 0)
			end
			local opener = file_exists("/usr/bin/open") and "/usr/bin/open" or "xdg-open"
			local r, err = rex.exec({ opener, args.url })
			if r == nil then
				error(err, 0)
			end
			if not r.ok then
				error(r.stderr, 0)
			end
		end,
	})

	-- Keybindings are opt-in so setup({}) never hijacks existing Rex bindings.
	if type(opts.keys) == "table" then
		if opts.keys.hints then
			rex.bind(opts.keys.hints, "grapple_hints")
		end
		if opts.keys.leap then
			rex.bind(opts.keys.leap, "grapple_leap")
		end
		if opts.keys.extract then
			rex.bind(opts.keys.extract, "grapple_extract")
		end
	end
end

return M

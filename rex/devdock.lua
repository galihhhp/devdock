local M = {}

local TERMINAL = "com.superlogical.terminal"
local LABEL = "devdock"

M.config = {
  key = "cmd+shift+s",
  command = "devdock",
  ratio = 0.4,
  float = true,
  bounds = { 0, 0, 1, 1 },
}

local function foreground(session_id, block_id)
  local ok, proc = pcall(rex.call, "block.method",
    { session_id = session_id, block_id = block_id, method = "process" })
  local fg = ok and type(proc) == "table" and proc.foreground or {}
  if type(fg) == "table" and not fg.cwd then
    local ok2, res = pcall(rex.call, "block.method",
      { session_id = session_id, block_id = block_id, method = "pwd" })
    if ok2 and type(res) == "table" and type(res.pwd) == "string" and res.pwd ~= "" then
      fg.cwd = (res.pwd:gsub("^file://[^/]*", ""))
    end
  end
  return fg
end

local function exec_stdout(args)
  local a, b, c = rex.exec(args)
  if type(a) == "table" then
    if a.ok and type(a.stdout) == "string" then return a.stdout end
    return nil
  end
  if type(a) == "string" and c == 0 then return a end
  return nil
end

local function blocks_of(session_id)
  local ok, res = pcall(rex.call, "session.list_blocks", { session_id = session_id })
  if not ok or type(res) ~= "table" or type(res.blocks) ~= "table" then return {} end
  return res.blocks
end

local function layers_of(session_id)
  local map = {}
  local ok, view = pcall(rex.call, "session.view", { session_id = session_id })
  if not ok or type(view) ~= "table" then return map end
  for _, window in ipairs(view.windows or {}) do
    for _, layer in ipairs(window.layers or {}) do
      for _, b in ipairs(layer.blocks or {}) do
        if b.block_id then map[b.block_id] = layer end
      end
    end
  end
  return map
end

local function visible(layer)
  if not layer then return false end
  return layer.kind ~= "floating" or layer.state ~= "minimized"
end

local function open_new(session_id, anchor, window_id, cwd)
  local layout = {
    block = {
      flavor = TERMINAL .. ".shell",
      label = LABEL,
      options = { command = { M.config.command }, cwd = cwd },
    },
  }
  if M.config.float then
    return rex.call("session.new_layer", {
      session_id = session_id,
      window_id = window_id,
      bounds = M.config.bounds,
      focus = true,
      layout = layout,
    })
  end
  return rex.call("session.new_split", {
    session_id = session_id,
    anchor_id = anchor,
    direction = "horizontal",
    side = "after",
    ratio = M.config.ratio,
    focus = true,
    layout = layout,
  })
end

local function hide(session_id, b, layers)
  local layer = layers[b.block_id]
  if layer and layer.kind == "floating" then
    return rex.call("session.set_layer_state", {
      session_id = session_id,
      layer_id = layer.layer_id,
      state = "minimized",
    })
  end
  return rex.call("session.detach_block", { session_id = session_id, block_id = b.block_id })
end

local function show(session_id, b, anchor, layers)
  local layer = layers[b.block_id]
  if layer and layer.kind == "floating" then
    return rex.call("session.set_layer_state", {
      session_id = session_id,
      layer_id = layer.layer_id,
      state = "normal",
      focus = true,
    })
  end
  local res = rex.call("session.move_block", {
    session_id = session_id,
    block_id = b.block_id,
    anchor_block_id = anchor,
    direction = "horizontal",
    side = "after",
    ratio = M.config.ratio,
  })
  rex.call("session.focus_block", { session_id = session_id, block_id = b.block_id })
  return res
end

function M.toggle(ctx)
  local session_id = ctx.session_id or rex.session_id or os.getenv("REX_SESSION")
  local block_id = ctx.block_id or rex.block_id or os.getenv("REX_BLOCK")
  if not session_id then return nil end
  local blocks = blocks_of(session_id)
  local layers = layers_of(session_id)
  local focused
  for _, b in ipairs(blocks) do
    if b.block_id == block_id then focused = b end
    if b.label == LABEL then
      if visible(layers[b.block_id]) then return hide(session_id, b, layers) end
      return show(session_id, b, block_id, layers)
    end
  end
  local fg = foreground(session_id, block_id)
  local cwd = fg.cwd
  if not cwd or cwd == "" then cwd = os.getenv("HOME") or "." end
  return open_new(session_id, block_id, focused and focused.window_id, cwd)
end

M.open = M.toggle

local function resolve_command()
  if M.config.command ~= "devdock" and M.config.command ~= "" then return end
  local out = exec_stdout({ "/bin/zsh", "-lic", "command -v devdock" })
  local resolved = out and out:match("[^\n]+")
  if resolved and resolved ~= "" then
    M.config.command = resolved
  else
    M.config.command = (os.getenv("HOME") or "") .. "/.local/bin/devdock"
  end
end

function M.setup(opts)
  for k, v in pairs(opts or {}) do M.config[k] = v end
  rex.action({
    name = "devdock_open",
    title = "Show or hide devdock",
    run = function(ctx)
      resolve_command()
      return M.toggle(ctx or {})
    end,
  })
  if M.config.key then
    rex.bind(M.config.key, "devdock_open")
  end
end

return M

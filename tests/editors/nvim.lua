-- Headless Neovim integration test. Run with:
--   NLVM_LSP=/abs/path/to/nlvm-lsp nvim --headless -u NONE -c "luafile tests/editors/nvim.lua"
local root = vim.fn.getcwd()
local out_path = "/tmp/opencode/nvim-editor.txt"
local out = {}

vim.opt.rtp:append(root .. "/editors/nvim")
vim.cmd("filetype plugin indent on")
vim.cmd("runtime! plugin/nlvm.lua")

local dir = "/tmp/opencode/editors-nvim"
vim.fn.mkdir(dir, "p")
local file = dir .. "/Test.nlvm"
vim.fn.writefile({
  "package test;",
  "import com.nolimitscoaster.*;",
  "",
  "public class Test extends Script {",
  "    private SceneObject obj;",
  "    public bool onInit() {",
  "        obj.",
  "        boolean flag = true;",
  "        return true;",
  "    }",
  "}",
}, file)

vim.cmd("edit " .. file)
if vim.bo.filetype ~= "nlvm" then
  vim.bo.filetype = "nlvm"
end

vim.wait(8000, function()
  return #vim.lsp.get_clients({ bufnr = 0 }) > 0
end, 50)

local clients = vim.lsp.get_clients({ bufnr = 0 })
table.insert(out, "clients=" .. #clients)
if #clients == 0 then
  vim.fn.writefile(out, out_path)
  vim.cmd("qa!")
  return
end

local lines = vim.api.nvim_buf_get_lines(0, 0, -1, false)
local lnum = 0
for i, line in ipairs(lines) do
  if line:match("obj%.%s*$") then
    lnum = i
    break
  end
end
if lnum == 0 then
  table.insert(out, "dot-line=missing")
  vim.fn.writefile(out, out_path)
  vim.cmd("qa!")
  return
end
vim.api.nvim_win_set_cursor(0, { lnum, #lines[lnum] })

local res = vim.lsp.buf_request_sync(0, "textDocument/completion", {
  textDocument = vim.lsp.util.make_text_document_params(),
  position = { line = lnum - 1, character = #lines[lnum] },
}, 3000)

local labels = {}
for _, response in pairs(res or {}) do
  local result = response.result or {}
  local items = result.items or result
  for _, item in ipairs(items) do
    labels[#labels + 1] = item.label
  end
end
table.insert(out, "completion=" .. table.concat(labels, ","))

vim.wait(2000, function()
  return #vim.diagnostic.get(0) > 0
end, 50)
local diagnostics = vim.diagnostic.get(0)
table.insert(out, "diagnostics=" .. #diagnostics)
for _, diagnostic in ipairs(diagnostics) do
  table.insert(out, "diag:" .. (diagnostic.message or ""))
end

vim.fn.writefile(out, out_path)
vim.cmd("qa!")

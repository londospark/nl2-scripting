local M = {}

local function default_root(buf)
  local name = vim.api.nvim_buf_get_name(buf)
  return vim.fs.root(buf, { ".git" }) or vim.fs.dirname(name)
end

function M.setup(opts)
  opts = opts or {}
  vim.filetype.add({ extension = { nlvm = "nlvm" } })
  vim.treesitter.language.register("java", "nlvm")

  local cmd = opts.cmd or { vim.env.NLVM_LSP or "nlvm-lsp" }
  local group = vim.api.nvim_create_augroup("nlvm_lsp", { clear = true })
  vim.api.nvim_create_autocmd("FileType", {
    group = group,
    pattern = "nlvm",
    callback = function(args)
      vim.lsp.start({
        name = "nlvm-lsp",
        cmd = cmd,
        root_dir = (opts.root_dir and opts.root_dir(args.buf)) or default_root(args.buf),
      }, { bufnr = args.buf })
    end,
  })
end

return M

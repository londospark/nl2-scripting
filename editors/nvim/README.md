# Neovim plugin

This directory is a normal Neovim plugin: put it on `runtimepath` (or point
your plugin manager at it). It registers the `nlvm` filetype, maps it to the
Java tree-sitter parser, adds the NLVM highlight queries, and starts
`nlvm-lsp` on `FileType nlvm`.

Requires:
- Neovim 0.10+
- nvim-treesitter with the `java` parser (`:TSInstall java`)
- `nlvm-lsp` on `PATH` (or pass `cmd`)

## lazy.nvim

```lua
{
  dir = "~/path/to/nl2-scripting/editors/nvim",
  dependencies = { "nvim-treesitter/nvim-treesitter" },
  opts = {},
}
```

If you want a custom binary path:

```lua
{
  dir = "~/path/to/nl2-scripting/editors/nvim",
  config = function()
    require("nlvm").setup({ cmd = { vim.fn.expand("~/bin/nlvm-lsp") } })
  end,
}
```

Queries live in `after/queries/java/highlights.scm`, so they apply to NLVM (which
uses the Java parser) without replacing the base Java queries.

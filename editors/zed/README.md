# Zed extension

Zed needs an extension to register a language and its language server. This
directory is a minimal one:

- `languages/nlvm/config.toml` maps `*.nlvm` to the Java grammar (NLVM is a
  Java subset; `bool` parses as a type identifier).
- `languages/nlvm/highlights.scm` adds `bool` and the NoLimits API types.
- `extension.toml` registers `nlvm-lsp`.
- `src/lib.rs` locates `nlvm-lsp` on `PATH`.

Install while developing:

```sh
rustup target add wasm32-wasip2
# then: zed: extensions -> Install Dev Extension -> this directory
```

Put `target/release/nlvm-lsp` on `PATH` (or symlink it into `~/.local/bin`).
Zed's LSP client will use the server for diagnostics, completion, navigation
and semantic tokens; enable `"semantic_tokens": "combined"` in settings to
combine them with the tree-sitter highlights.

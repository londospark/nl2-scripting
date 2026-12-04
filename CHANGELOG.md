# Changelog

All notable changes are documented here.

## [Unreleased]

## [0.1.0-alpha.3] - 2026-12-04

### Added

- Definite-return analysis: `if`/`else`, sequential returns, `do`/`while`
  (`while (true)` and `for (;;)`), and a conservative switch rule.
- **Use float overload** fix for `new Vector3f(...)` passed to
  `setTranslation`/`setRotation`/`setScale` inside loops or per-frame callbacks.
- `docs/publishing.md` with Open VSX and Zed submission steps, including Zed's
  AI policy constraint.
- `docs/editors-testing.md` and `tests/editors/` with the headless checks used
  for VS Code, Neovim, Emacs, Sublime Text, Helix, Zed and the IntelliJ stub.

### Fixed

- The default `nl2.serverPath` value (`nlvm-lsp`) no longer shadows the
  platform binary bundled in the VSIX. Only an explicit non-default path
  overrides the bundled server.

## [0.1.0-alpha.2] - 2026-12-04

### Added

- Semantic checker hardening: typing gate for incomplete documents,
  `nl2.diagnostics.typeChecking` (`off`/`warnings`/`errors`) and
  `nl2.diagnostics.ignore`.
- Enhanced `for (Type x : values)`, array initializer element checking,
  `this(...)`/`super(...)` constructor chaining and multi-field initializer
  checks.
- Auto-import on class completion, **Import 'package.Class'** quick fix,
  **Implement interface method**, and override completion stubs.
- Native filesystem watching, so new `.nlvm` files are indexed without a
  client restart. Reference scans skip files that cannot contain the symbol.
- Checker corpus from MIT-licensed Reds-Speakers scripts plus a clean-room
  stub; see `tests/corpus/README.md`.
- Diagnostics settings integration tests, file-watching tests, issue templates
  and troubleshooting docs.
- Compatibility workflow for Windows/macOS unit tests on tags/manual runs.
- Optional Open VSX publishing when `OVSX_TOKEN` is configured.

## [0.1.0-alpha.1] - 2026-12-04

### Added

- Rust language server for NLVM with completion, hover docs, signature help,
  definition/implementation/type definition, references, override-aware
  rename, document highlights, folding ranges, call and type hierarchies.
- Full semantic checking: names, calls, assignments, returns, conditions,
  access, abstract/final rules, interface completeness, arrays and operators.
- Code actions: `bool`, `static`/`final`, `Math.atan2`, switch conversion,
  32-bit width changes, move class, organize imports, suppress hint.
- Language and performance diagnostics from the official NLVM pages.
- TextMate grammar, tree-sitter queries, semantic tokens, snippets, and editor
  setup for VS Code, Neovim, Helix, Zed, Sublime and Emacs.
- Platform-specific binaries and VSIXs for Linux x64, macOS x64/arm64 and
  Windows x64.

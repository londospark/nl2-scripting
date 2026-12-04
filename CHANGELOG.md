# Changelog

All notable changes are documented here.

## [Unreleased]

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

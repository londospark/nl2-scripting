[![CI](https://github.com/londospark/nl2-scripting/actions/workflows/ci.yml/badge.svg)](https://github.com/londospark/nl2-scripting/actions/workflows/ci.yml)

# NoLimits 2 Scripting

Language support for **NLVM**, the scripting language used by NoLimits 2.
Completion, hover documentation, signature help, go-to-definition, semantic
highlighting and diagnostics for the entire scripting API.

The server is a single Rust binary (~3 MB), built on LSP so it works in
VS Code, Neovim, Helix, Emacs, Sublime Text and anything else that speaks the
protocol. The API model is generated from the official reference.

```
completion      p50 1.33 ms   p95 2.72 ms
hover           p50 0.04 ms   p95 0.12 ms
semanticTokens  p50 0.66 ms   p95 0.82 ms
cold start      5.6 ms        binary 3.33 MiB
```

## What you get

| Feature | Notes |
| --- | --- |
| Completion | Members after `.`, locals/params, class names, `import` packages, after `new`, auto-imports for classes, override stubs from ancestors |
| Hover | Full API docs, parameter descriptions, return values, `since`, link to the reference |
| Signature help | Overloads, active parameter, nested calls and constructors |
| Go to definition | Jumps into generated API stubs with the original docs |
| Find references | Resolves by declaration, so shadowed locals and inherited members behave correctly |
| Rename / prepare-rename | Locals, fields, methods and classes across files; methods are grouped with their overrides/implementations by signature; API members are read-only |
| Go to implementation | Subclasses and interface implementations (transitive) |
| Go to type definition | The declared type of a local, field or expression |
| Call hierarchy | Incoming callers and outgoing callees |
| Type hierarchy | Supertypes and subtypes (see the capability note below) |
| Document highlights | Read/write occurrences of the symbol under the cursor |
| Folding ranges | Classes, methods, blocks and multi-line comments |
| Code actions | `bool` fix, `static`/`final` insertion, `Math.atan2`, switch conversion, 32-bit width change, move class, organize/import fixes, implement interface methods, suppress hint |
| Semantic highlighting | API classes/methods/fields distinguished from locals and user types |
| Document/workspace symbols | Class, fields, methods; `Ctrl+T` for API classes |
| Type checking | Undefined names, wrong argument types/counts, assignment/return mismatches, non-bool conditions, access violations, abstract instantiation, final overrides, interface completeness, arrays and operators |
| Diagnostics | Language rules plus performance/style hints from the official tips page |
| Access rules | `private`/`protected`/package-private members are filtered from completion and hover |
| Doc comments | `/** ... */` on your classes, fields and methods appears in hover and completion |
| Workspace index | Cross-file classes, inheritance and member resolution; folders can be added/removed at runtime; native file watching |

Everything is derived from `data/api.json` (45 classes, 694 members) scraped
from <https://nolimitscoaster.com/nolimits2/help/api/>.

## Diagnostics and fixes

Language rules from the NLVM reference (errors):

| Rule | Fix |
| --- | --- |
| `boolean` is not an NLVM type | Quick fix → `bool` |
| `$` or non-ASCII in identifiers | — |
| Identifier starts with a digit (`2Test`) | — |
| Nested class | — |
| More than one class per file | Quick fix → move the extra class to `ClassName.nlvm` |
| Anonymous class (`new Foo() { }`) | — |
| Generics (`class Foo<T>`) | — |
| Exceptions (`try`/`catch`/`finally`/`throw`/`throws`) | — |
| Enums | — |
| Unbalanced braces | — |

Performance and style hints from the "Tips and Tricks" page (hint severity,
never blocking):

| Hint | Fix |
| --- | --- |
| `final` field with an initializer should be `static final` | Add `static` |
| Method does not touch instance state and can be `static` | Make `static` |
| Public non-static method in a class that is never extended can be `final` | Make `final` |
| `Math.atan(x / y)` | Replace with `Math.atan2(x, y)` |
| Three or more `if`/`else if` branches | Convert to `switch` when every branch is `expr == literal` |
| `double`/`long` | Change to `float`/`int`, adjusting a literal suffix when present |
| `new` inside a loop or in `onNextFrame`/`onLateUpdate` | Suppress this hint (reuse semantics cannot be automated safely) |
| Any other hint | Suppress this hint (`// nl2: ignore-next-line`) |

The tips page also contains advice that cannot be checked statically (loop
hoisting, common-subexpression reuse, Shared VM settings, splitting scripts,
reverse loops), so those are documented rather than diagnosed.

## Type checking

`checker.rs` is a separate semantic pass. It reports:

- unknown variables, types and members;
- wrong argument counts and argument types, with overload selection by the most
  specific matching signature;
- assignment and return type mismatches (`null` and numeric widening are
  allowed);
- non-`bool` conditions in `if`/`while`/`for`/`do`/ternary;
- invalid operators and array indexing on non-arrays;
- `private`/`protected`/package-private access violations;
- instantiating an abstract class or interface;
- extending a final class or overriding a final method;
- missing interface methods (compared by resolved signature, so
  `TrackTrigger` and `com.nolimitscoaster.TrackTrigger` match);
- duplicate fields and duplicate method signatures;
- `break`/`continue` outside a loop or switch;
- `this`/`super` and instance members in static methods.

It is deliberately conservative about control flow: a non-void method only
needs at least one value-returning `return`, not a proof that every path
returns. Suppression comments (`// nl2: ignore` or
`// nl2: ignore nlvm-code`) work for any diagnostic.

The checker is **skipped while a document is syntactically incomplete**
(unbalanced braces/parens, or ending mid-expression), so diagnostics do not
flicker on every keystroke. It handles enhanced `for (Type x : values)`,
array initializers, `this(...)`/`super(...)` constructor chaining, multi-field
initializers, overloads and abstract/final rules.

### Settings

| Setting | Default | Meaning |
| --- | --- | --- |
| `nl2.serverPath` | `nlvm-lsp` | Path to the executable, if not on `PATH` |
| `nl2.diagnostics.tips` | `true` | Performance/style hints |
| `nl2.diagnostics.typeChecking` | `errors` | `off`, `warnings` or `errors` |
| `nl2.diagnostics.ignore` | `[]` | Diagnostic codes to ignore, e.g. `nlvm-type` |

`// nl2: ignore-next-line` and `// nl2: ignore <code>` are also honoured, and
the **Suppress this hint** action inserts the marker for you.

### Auto-import and interface stubs

Choosing a class completion from another package also adds the import. An
unknown type offers **Import 'package.Class'**. An `implements SomeInterface`
class missing methods offers **Implement interface method**, generating the
correct signature and default return. At class-body level, completion offers
overridable ancestor methods with a full stub.

The **Organize imports** source action removes unused imports and adds missing
unambiguous ones (for example `import nlvm.math3d.Vector3f;`). The
"move class" fix carries the package and the used imports into the new file.

## Why not a Java LSP + stub JAR?

NLVM is *based on* Java but is not Java:

- **Java has no type alias.** `bool` cannot be made to mean `boolean`, in any
  JDK (checked against Java 27). A `bool` class parses but `bool b = true;`
  and `return true;` from `bool onInit()` do not compile, and `if (b)` fails.
  Making jdtls work therefore needs a translating proxy that rewrites
  `bool` → `boolean` in shadow files and maps every position back.
- **`nlvm.lang` collides with `java.lang`.** `String`, `Math`, `System`,
  `Integer`, `Boolean` and `Object` resolve to `java.lang` in Java, while NLVM
  uses `nlvm.lang`. A raw stub JAR gives wrong completions and type errors for
  the basic types.
- A proxy has to fake a Java project, translate every response (including
  rename/edits), and carry a 50–300 MB jdtls + JDK dependency. That is more
  work than the purpose-built server, not less, and it is still wrong about
  `bool`.

There *is* a stub JAR in `tools/make_stub_jar.py` for people who want to use
IntelliJ's Java tooling. It maps `nlvm.lang.*` onto the `java.lang` equivalents
so simple names resolve, and accepts red squiggles on `bool`.

## Build

```sh
cargo build --release -p nlvm-lsp      # target/release/nlvm-lsp
cargo install --path crates/nlvm-lsp   # or install it into ~/.cargo/bin
```

Pre-built binaries (Linux x86_64, macOS x86_64/arm64, Windows x86_64) and the
packaged extension are attached to each GitHub release. There is intentionally
no crates.io release while the server carries the vendored `lsp-types` patch
needed for the type-hierarchy capability.

Optional VS Code extension, with the current platform's server bundled:

```sh
npm install
npm run package:bundled
# builds nl2-scripting-<version>-<platform>.vsix with bin/nlvm-lsp
```

Use `node tools/package-vsix.mjs --target darwin-arm64` (or `linux-x64`,
`darwin-x64`, `win32-x64`) to package for another platform from a matching
binary in `NLVM_LSP_BIN`.

### Release artifacts

`v0.1.0-alpha.3` is the current prerelease. A `v*` tag builds:

- `nlvm-lsp-x86_64-unknown-linux-gnu`
- `nlvm-lsp-x86_64-apple-darwin`
- `nlvm-lsp-aarch64-apple-darwin`
- `nlvm-lsp-x86_64-pc-windows-msvc.exe`
- one `nl2-scripting-<version>-<target>.vsix` per platform (`linux-x64`,
  `darwin-x64`, `darwin-arm64`, `win32-x64`), each with the matching server
  binary bundled

On Unix, `chmod +x` a raw downloaded binary. The extension chmods its bundled
binary on activation, so VSIX installs work even if the archive loses the
executable bit. If the repository has an `OVSX_TOKEN` secret, the release
workflow also publishes each platform VSIX to Open VSX.

Optional IntelliJ stub JAR:

```sh
python3 tools/make_stub_jar.py         # build/nlvm-api-stub.jar
```

## Editor setup

### VS Code / Cursor

Install the packaged extension and point it at the binary once, either by
putting `nlvm-lsp` on `PATH`:

```sh
install -m755 target/release/nlvm-lsp ~/.local/bin/nlvm-lsp
```

or by setting `nl2.serverPath` to the absolute path in Settings. Then open a
`.nlvm` file. The extension registers the language, grammar, snippets and the
client; the server does the rest.

### Neovim

`editors/nvim` is an installable plugin. With lazy.nvim:

```lua
{
  dir = "~/path/to/nl2-scripting/editors/nvim",
  dependencies = { "nvim-treesitter/nvim-treesitter" },
  opts = {},
}
```

It registers the `nlvm` filetype, maps it to the Java parser
(`:TSInstall java` required), installs the NLVM highlight queries, and starts
`nlvm-lsp`. Use `opts = { cmd = { "/path/to/nlvm-lsp" } }` for a custom binary.

### Helix

Merge `editors/helix/languages.toml` into `~/.config/helix/languages.toml`, copy
`editors/helix/queries/nlvm/` to `~/.config/helix/runtime/queries/nlvm/`, and
make sure the Java grammar is built (`hx --grammar fetch && hx --grammar
build`). See `editors/helix/README.md`.

### Zed

`editors/zed` is a Zed extension. Install it as a dev extension
(`zed: extensions` → *Install Dev Extension*), after adding `nlvm-lsp` to
`PATH`. It reuses the Java grammar and adds NLVM queries; enable
`"semantic_tokens": "combined"` to combine tree-sitter and LSP highlighting.

### Sublime Text

```sh
cp editors/sublime/NLVM.sublime-syntax ~/.config/sublime-text/Packages/User/
```

and merge the client from `editors/sublime/LSP.sublime-settings` into
`Packages/User/LSP.sublime-settings` (requires the LSP package). Restart
Sublime after adding the syntax; the syntax menu is built at startup.

Two gotchas baked into the syntax file:

- it must declare `version: 2`, because an extending syntax must share its
  parent's version (Sublime's docs, "Limitations");
- Java has no `primitive-types` context — primitives come from the
  `storage_types` variable, so that is what gets overridden.

### Emacs

```elisp
(add-to-list 'load-path "/path/to/editors/emacs")
(require 'nlvm-mode)
```

`nlvm-mode` derives from `java-mode`; Eglot starts `nlvm-lsp` for it.

### IntelliJ IDEA

Add `build/nlvm-api-stub.jar` as a library to the project and associate
`*.nlvm` with the Java file type (Settings → Editor → File Types → Java).
You get member completion from the jar. `bool` will be marked as an error;
there is no way around that in Java, and it does not affect resolution of
`sim.getCoasterAt(0).` and friends.

## Testing

```sh
cargo test -p nlvm-lsp          # 118 unit tests incl. a deterministic fuzz test
node tests/lsp-smoke.mjs        # end-to-end LSP smoke test
node tests/lsp-deep.mjs         # workspace, incremental sync, CRLF, hostile input, stress
node tests/lsp-nav.mjs          # references, rename, highlights, folding, fixes, hierarchies
node tests/lsp-types.mjs         # type errors, override rename, switch/width/suppress fixes
node tests/lsp-settings.mjs      # typeChecking off/warnings and per-code ignore
node tests/lsp-watch.mjs         # native file watching creates/removes classes
node tests/lsp-large.mjs        # 251-file workspace indexing and request latency
node tests/lsp-minimal.mjs      # client that advertises no optional capabilities
node tests/bench.mjs            # latency
```

CI runs formatting, clippy with `-D warnings`, the unit suite and all eight
integration suites on pushes/PRs (the macOS/Windows unit job runs only on tags
or manually to conserve runner minutes). The checker corpus in `tests/corpus`
is a false-positive regression suite; see its README for sources and licenses. Tagging `v*` builds the
release binaries and the bundled VSIX. Editor integrations are checked
headlessly where possible; see [docs/editors-testing.md](docs/editors-testing.md)
for what passed and the short manual GUI checklist.

The unit suite covers the lexer, UTF-16 position mapping, the parser, name
resolution, expression type inference, every LSP feature, stub generation and
hostile input. The integration suite exercises the real binary over stdio,
including cross-file indexing and incremental edits.

## Regenerating the API model

```sh
python3 tools/scrape_api.py     # writes data/api.json
cargo build --release -p nlvm-lsp
```

## Repository layout

```
crates/nlvm-lsp/          Rust language server
  src/lexer.rs            NLVM tokenizer
  src/parser.rs           forgiving structural parser
  src/resolve.rs          name resolution + expression typing
  src/features.rs         LSP features and semantic tokens
  src/docs.rs             markdown + generated API stubs
  src/tests.rs            unit tests
data/api.json             generated API model
tools/scrape_api.py       reference scraper
tools/make_stub_jar.py    optional Java stub JAR
vendor/lsp-types/         lsp-types with the typeHierarchyProvider capability
.github/workflows/        CI and release pipelines
editors/                  per-editor setup
syntaxes/, snippets/      VS Code assets
tests/                    LSP integration tests and benchmark
```

## Troubleshooting

- **Server not found**: put `nlvm-lsp` on `PATH`, set `nl2.serverPath`, or
  install a VSIX — each platform VSIX bundles its own binary.
- **Logs**: VS Code → Output → *NoLimits 2 Scripting* shows server messages,
  including indexing counts.
- **Too noisy**: set `nl2.diagnostics.typeChecking` to `warnings`/`off`, or
  ignore specific codes with `nl2.diagnostics.ignore`.
- **Hints**: `nl2.diagnostics.tips` turns all performance hints off.
- **Zed**: enable `"semantic_tokens": "combined"` for LSP colours; see
  `editors/zed/README.md`.
- **Alpha installs**: download the VSIX matching your platform, then
  `code --install-extension <file>.vsix`.

## Limitations

- Control-flow checking proves the common cases (`if`/`else`, sequential
  returns, `do`, `while (true)`, `for (;;)`). Switch handling is conservative:
  a switch with a `default` and a return is treated as returning. Exotic
  control flow is under-reported rather than falsely flagged.
- `new` hoisting is only automated when a call has a matching float overload
  (`setTranslation(new Vector3f(x, y, z))` → `setTranslation(x, y, z)`).
  Reusing a mutable object otherwise changes its lifetime, so the remaining
  cases offer suppression.
- New files created outside VS Code are not picked up until the server
  restarts; workspace folder changes are handled.
- Move-class refuses to overwrite an existing `ClassName.nlvm`.
- Type hierarchy is still a proposed LSP extension. `lsp-types` 0.94 has the
  request/response types but not the server capability, so `vendor/lsp-types`
  carries a one-field patch that adds `typeHierarchyProvider`. Remove the
  `[patch.crates-io]` entry and the directory when upstream provides it.
- The VS Code extension bundles only the current platform's binary; the
  release workflow produces one VSIX per release with the Linux binary.
- `bool` is NLVM-only; `boolean` is reported as a warning.
- Tree-sitter is used for highlighting only. Stock `tree-sitter-java` parses
  NLVM cleanly (`bool` is a `type_identifier`), so no grammar fork is needed.
- The VS Code extension does not bundle the server binary; build it and put it
  on `PATH` or set `nl2.serverPath`.

## Publishing

See [docs/publishing.md](docs/publishing.md) for Open VSX and Zed submission
steps. Zed's AI policy prohibits autonomous-agent pull requests, so that
submission is intentionally left for you to open.

## Changelog

See [CHANGELOG.md](CHANGELOG.md).

## License

MIT. The tree-sitter highlight queries include the MIT-licensed
`tree-sitter-java` queries.

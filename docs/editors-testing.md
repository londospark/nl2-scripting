# Editor integration testing

What was exercised before submission, and what still needs a human at a GUI.

## Automated / headless results

Run these from the repository root after `cargo build --release -p nlvm-lsp`.

| Editor | How it was checked | Result |
| --- | --- | --- |
| VS Code | Installed the platform VSIX into an isolated `--extensions-dir`, opened a `.nlvm` file under Xvfb, checked the extension log and the spawned process. | Extension activates; bundled binary launches by absolute path; server reports ready. |
| Neovim 0.12 | `nvim --headless -u NONE` with the plugin on `runtimepath`; opened a file, queried the attached client, requested completion at `obj.`. | One client attached; 30+ `SceneObject` members returned; diagnostics delivered. |
| Emacs 31 | `emacs --batch -l tests/editors/emacs.el`. | `nlvm-mode` derives from `java-mode`; `.nlvm` maps to it; Eglot entry is `(nlvm-mode nlvm-lsp)`. |
| Sublime Text | Loaded the syntax in a live Xvfb session; resolved it by name and by `.nlvm` extension; inspected the scope of `bool`. | Syntax resolves both ways; `bool` gets `storage.type.primitive.java`. |
| IntelliJ / jdtls | `tools/make_stub_jar.py`, then `javac` on a realistic script using `Script`, `Simulator`, `SceneObject`, `Vector3f`, `bool`-as-`boolean`. | Stub JAR generates (34 classes); sample compiles cleanly. |
| Zed | `cargo build --manifest-path editors/zed/Cargo.toml --target wasm32-wasip2 --release`. | Extension WASM builds. |

Reproduce the Neovim check:

```sh
cargo build --release -p nlvm-lsp
NLVM_LSP="$PWD/target/release/nlvm-lsp" \
  nvim --headless -u NONE -c "luafile tests/editors/nvim.lua"
cat /tmp/opencode/nvim-editor.txt
```

Reproduce the Zed build:

```sh
rustup target add wasm32-wasip2
cargo build --manifest-path editors/zed/Cargo.toml --target wasm32-wasip2 --release
```

## Manual checklist

The following need a running GUI or an editor that is not installed on this
machine. Check each item once before publishing.

### VS Code

1. Install the matching VSIX: **Extensions → … → Install from VSIX**.
2. Open a `.nlvm` file. Confirm the status bar shows the language as NLVM.
3. Hover `SceneObject`; completion after `obj.`; go to definition on a method;
   rename a method and confirm overrides are included.
4. Run **NLVM: Restart Language Server** and check the output channel.
5. With `nl2.serverPath` unset, confirm the bundled server is used; set it to a
   custom binary and confirm that binary is used instead.

### Helix

`hx` is not installed here, so only the TOML was validated.

1. Copy `editors/helix/languages.toml` into `~/.config/helix/languages.toml`
   and `editors/helix/queries/nlvm/` into
   `~/.config/helix/runtime/queries/nlvm/`.
2. Run `hx --health nlvm`; the language server should be listed and configured.
3. Open a `.nlvm` file and check completion and diagnostics.

### Zed

`zed` is not installed here.

1. Create the split repository described in `docs/publishing.md`.
2. **zed: extensions → Install Dev Extension**, choose the repository.
3. Ensure `nlvm-lsp` is on `PATH`, open a `.nlvm` file, and confirm the
   language server starts and highlighting works.

### Sublime Text

1. Install the **LSP** package and copy `editors/sublime/LSP.sublime-settings`
   and `editors/sublime/NLVM.sublime-syntax` into `Packages/User/`.
2. Open a `.nlvm` file; confirm the syntax is selected and `bool` is highlighted
   as a primitive type.
3. Confirm the LSP client starts `nlvm-lsp`.

### IntelliJ IDEA

1. Generate the stub: `python3 tools/make_stub_jar.py`.
2. Add the JAR as a library to the project.
3. Open a script as a Java file; completion and navigation work for the API,
   with `bool` written as `boolean` because Java has no type alias.

## Known limits found while testing

- The VS Code default `nl2.serverPath` value used to shadow the bundled binary.
  Fixed: only a non-default value overrides the bundled server.
- NLVM's `bool` is not valid Java, so the IntelliJ path requires `boolean`.
  This is a Java limitation, not something the stub JAR can hide.

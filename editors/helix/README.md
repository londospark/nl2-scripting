# Helix

1. Merge `languages.toml` into `~/.config/helix/languages.toml`.
2. Copy `queries/nlvm/highlights.scm` to
   `~/.config/helix/runtime/queries/nlvm/highlights.scm`.
3. Make sure Helix has the Java grammar:

   ```sh
   hx --grammar fetch
   hx --grammar build
   ```

   (or `:grammar fetch` / `:grammar build` inside Helix)

4. Put `nlvm-lsp` on `PATH` or change `command` in `languages.toml`.

NLVM reuses the Java grammar; the extra queries add `bool` and the NoLimits
API types.

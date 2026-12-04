# Publishing

## Open VSX

Open VSX needs an account, a namespace matching `package.json` `publisher`
(`londo`), and a token. None of that can be created from this repository.

1. Sign in at <https://open-vsx.org> with GitHub.
2. Create the `londo` namespace (must match the extension publisher).
3. Generate an access token in your Open VSX profile.
4. Store it as a repository secret:

   ```sh
   gh secret set OVSX_TOKEN -R londospark/nl2-scripting
   ```

5. Push a `v*` tag. The release workflow publishes each platform VSIX to Open
   VSX when `OVSX_TOKEN` is present; without it the step is skipped.

Manual publish:

```sh
npx ovsx publish nl2-scripting-0.1.0-alpha.3-linux-x64.vsix -p "$OVSX_TOKEN"
```

The Visual Studio Marketplace needs a separate Azure DevOps publisher and PAT;
that is not configured here.

## Zed

The extension lives in `editors/zed`. It reuses the Java grammar, adds NLVM
queries, and starts `nlvm-lsp` from `PATH`.

**Do not open the PR autonomously.** Zed's
[AI policy](https://github.com/zed-industries/extensions/blob/main/AI_POLICY.md)
says autonomous agents are not allowed to contribute to
`zed-industries/extensions`; the pull request and every reply must be written
by a human who can explain the work. The steps below are for you to run:

1. Create a standalone extension repository (the registry needs
   `extension.toml` at the repository root):

   ```sh
   git subtree split --prefix=editors/zed -b zed-nlvm
   gh repo create zed-nlvm --public --description "Zed extension for NoLimits 2 NLVM scripts"
   git push https://github.com/londospark/zed-nlvm.git zed-nlvm:main
   ```

   The split contains `extension.toml`, `languages/nlvm`, `src/`, `Cargo.toml`,
   the MIT `LICENSE`, and the README. Update the `repository` field in
   `extension.toml` to the new repository.

2. Test it locally: `zed: extensions` → **Install Dev Extension** → the
   repository directory.

3. Fork <https://github.com/zed-industries/extensions>, add the repository as a
   submodule under `extensions/nlvm`, and add to `extensions.toml`:

   ```toml
   [nlvm]
   submodule = "extensions/nlvm"
   version = "0.1.0"
   ```

4. Open the pull request with a human-written description. Mention that the
   language server is installed separately (or add a download step to the
   extension first).

The extension currently expects `nlvm-lsp` on `PATH`; a future revision could
download the matching release binary from GitHub.

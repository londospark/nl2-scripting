use zed_extension_api as zed;

struct NlvmExtension;

impl zed::Extension for NlvmExtension {
    fn new() -> Self {
        Self
    }

    fn language_server_command(
        &mut self,
        _language_server_id: &zed::LanguageServerId,
        worktree: &zed::Worktree,
    ) -> zed::Result<zed::Command> {
        let command = worktree.which("nlvm-lsp").ok_or_else(|| {
            "nlvm-lsp was not found on PATH. Build it with \
             `cargo build --release -p nlvm-lsp` and add target/release to PATH."
                .to_string()
        })?;
        Ok(zed::Command {
            command,
            args: Vec::new(),
            env: Default::default(),
        })
    }
}

zed::register_extension!(NlvmExtension);

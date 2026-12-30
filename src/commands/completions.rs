// ── cmd_completions ──────────────────────────────────────────────────────────

use clap::CommandFactory;
use clap_complete::{Generator, Shell};
use std::io::Write;

use hut::error::{HutError, HutResult};

use crate::Cli;

pub fn cmd_completions(shell: &str) -> HutResult<()> {
    let sh = match shell.to_lowercase().as_str() {
        "bash" => Shell::Bash,
        "zsh" => Shell::Zsh,
        "fish" => Shell::Fish,
        "powershell" | "pwsh" => Shell::PowerShell,
        "elvish" => Shell::Elvish,
        _ => {
            return Err(HutError::Other(format!(
                "Unknown shell '{shell}'. Supported: bash, zsh, fish, powershell, elvish"
            )));
        }
    };

    let mut cmd = Cli::command().bin_name("hut");
    cmd.build();
    let mut stdout = std::io::stdout().lock();
    sh.try_generate(&cmd, &mut stdout)?;
    stdout.flush()?;

    Ok(())
}

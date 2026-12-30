// ── cmd_publish, cmd_pm ──────────────────────────────────────────────────────────

use colored::Colorize;

use crate::cli::PmCommand;
use crate::commands::{cache_dir, hut_home};
use hut::config::HutConfig;
use hut::error::HutResult;

pub fn cmd_publish() -> HutResult<()> {
    let (config, _config_path) = HutConfig::find()?;

    println!("{}", "Publishing guide:".bold().underline());
    println!();
    println!(
        "  Package: {} v{}",
        config.package.name.bold(),
        config.package.version
    );
    println!();
    println!("To make your package installable with hut:");
    println!();
    println!("  1. Push your code to GitHub.");
    println!("  2. Add a hut.toml with [package] metadata.");
    println!("  3. Users can install it by adding your package to");
    println!("     ~/.config/hut/packages.toml:");
    println!();
    println!("     [packages.{}]", config.package.name);
    println!("     repo = \"yourgithub/{}", config.package.name);
    println!("     includes = [\"include\"]");
    println!();

    Ok(())
}

/// 15. `hut pm <subcommand>`
pub fn cmd_pm(sub: PmCommand) -> HutResult<()> {
    match sub {
        PmCommand::Cache => {
            let cache = cache_dir();
            println!("{} {}", "Cache directory:".bold(), cache.display());

            match hut::fetcher::cache_size_human(&cache) {
                Ok(size) => println!("{} {}", "Disk usage:".bold(), size),
                Err(_) => eprintln!("{}", "Could not determine cache size.".dimmed()),
            }
        }
        PmCommand::Ls => {
            let packages = hut::fetcher::cached_packages(&cache_dir())?;
            if packages.is_empty() {
                println!("{}", "Cache is empty.".dimmed());
                return Ok(());
            }
            println!("{}", "Cached packages:".bold());
            for (name, versions) in packages {
                let versions = versions.into_iter().collect::<Vec<_>>().join(", ");
                println!("  {}  ({})", name.bold(), versions.dimmed());
            }
        }
        PmCommand::Bin => {
            let hut_home = hut_home();
            let bin_dir = hut_home.join("bin");
            println!("{} {}", "Binary directory:".bold(), bin_dir.display());
            if !bin_dir.exists() {
                println!("{}", "(does not exist yet)".dimmed());
            }
        }
    }

    Ok(())
}

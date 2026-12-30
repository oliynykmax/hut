use colored::Colorize;

use crate::commands::cache_dir;
use hut::config::HutConfig;
use hut::error::HutResult;
use hut::index::PackagesIndex;
use hut::lockfile::Lockfile;
use hut::resolver::resolve_and_lock_dependencies;

pub fn cmd_install() -> HutResult<()> {
    let (config, config_path) = HutConfig::find()?;
    let lock_path = config_path.with_file_name("hut.lock");
    let lockfile = Lockfile::load(&lock_path)?;

    if config.dependencies.is_empty()
        && config.build_dependencies.is_empty()
        && config.test_dependencies.is_empty()
    {
        if lock_path.is_file() {
            Lockfile::new().save(&lock_path)?;
        }
        println!("{}", "No dependencies to install.".dimmed());
        return Ok(());
    }

    let index = PackagesIndex::load_builtin()?;
    println!("{} dependencies...", "Resolving".bold().cyan());
    let (resolved, lockfile) =
        resolve_and_lock_dependencies(&config, &lockfile, &index, &cache_dir())?;
    lockfile.save(&lock_path)?;

    println!(
        "{} {} packages resolved",
        "Resolved".green().bold(),
        resolved.len().to_string().bold()
    );
    Ok(())
}

use colored::Colorize;

use crate::commands::cache_dir;
use hut::config::HutConfig;
use hut::error::HutResult;
use hut::index::PackagesIndex;
use hut::lockfile::Lockfile;
use hut::resolver::resolve_and_lock_dependencies;

pub fn cmd_update(pkg: Option<&str>) -> HutResult<()> {
    let (config, config_path) = HutConfig::find()?;
    let lock_path = config_path.with_file_name("hut.lock");
    let mut lockfile = Lockfile::load(&lock_path)?;
    let names = config
        .dependencies
        .keys()
        .chain(config.build_dependencies.keys())
        .chain(config.test_dependencies.keys());
    if let Some(target) = pkg {
        if !names.into_iter().any(|name| name == target) && lockfile.get(target).is_none() {
            eprintln!(
                "{} '{}' is not a dependency of this project.",
                "error:".red().bold(),
                target.yellow()
            );
            return Ok(());
        }
        lockfile.remove(target);
    } else if names.count() == 0 {
        println!("{}", "No dependencies to update.".dimmed());
        return Ok(());
    } else {
        lockfile.packages.clear();
    }

    let index = PackagesIndex::load_builtin()?;
    println!("{} dependencies...", "Updating".bold().cyan());
    let (_, lockfile) = resolve_and_lock_dependencies(&config, &lockfile, &index, &cache_dir())?;
    lockfile.save(&lock_path)?;
    println!("{} dependencies updated.", "Updated".green().bold());
    Ok(())
}

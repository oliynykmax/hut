use colored::Colorize;

use crate::commands::cache_dir;
use hut::config::HutConfig;
use hut::error::HutResult;
use hut::fetcher::linked_package_path;
use hut::index::PackagesIndex;
use hut::lockfile::Lockfile;
use hut::resolver::resolve_and_lock_dependencies;

pub fn cmd_update(pkg: Option<&str>) -> HutResult<()> {
    let (config, config_path) = HutConfig::find()?;
    let lock_path = config_path.with_file_name("hut.lock");
    let previous = Lockfile::load(&lock_path)?;
    let mut lockfile = previous.clone();
    let cache = cache_dir();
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
        if linked_package_path(&cache, target)?.is_none() {
            lockfile.remove(target);
        }
    } else if names.count() == 0 {
        println!("{}", "No dependencies to update.".dimmed());
        return Ok(());
    } else {
        let mut linked = Vec::new();
        for name in lockfile.packages.keys() {
            if linked_package_path(&cache, name)?.is_some() {
                linked.push(name.as_str());
            }
        }
        lockfile.packages = lockfile.git_pins_reachable_from(linked);
    }

    let index = PackagesIndex::load_builtin()?;
    println!("{} dependencies...", "Updating".bold().cyan());
    let (_, lockfile) = resolve_and_lock_dependencies(&config, &lockfile, &index, &cache)?;
    lockfile.save(&lock_path)?;
    let changed = |name: &str| match (previous.get(name), lockfile.get(name)) {
        (Some(old), Some(new)) => {
            old.version != new.version || (previous.version >= 2 && old.source != new.source)
        }
        (None, None) => false,
        _ => true,
    };
    if let Some(target) = pkg {
        if changed(target) {
            println!("{} {target}.", "Updated".green().bold());
        } else {
            println!("No resolvable update for {target}. The current version is unchanged.");
        }
    } else {
        let count = lockfile
            .packages
            .keys()
            .filter(|name| changed(name))
            .count();
        if count == 0 {
            println!("No resolvable dependency updates. Current versions are unchanged.");
        } else {
            println!("{} {count} dependencies.", "Updated".green().bold());
        }
    }
    Ok(())
}

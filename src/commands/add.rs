use colored::Colorize;

use crate::commands::cache_dir;
use hut::config::HutConfig;
use hut::error::{HutError, HutResult};
use hut::fetcher::linked_package_path;
use hut::index::PackagesIndex;
use hut::lockfile::Lockfile;
use hut::resolver::resolve_and_lock_dependencies;

pub fn cmd_add(pkgs: &[String], dev: bool, build: bool) -> HutResult<()> {
    let (mut config, config_path) = HutConfig::find()?;
    let index = PackagesIndex::load_builtin()?;
    let cache = cache_dir();
    let target = if dev {
        &mut config.test_dependencies
    } else if build {
        &mut config.build_dependencies
    } else {
        &mut config.dependencies
    };

    let mut added = Vec::new();
    for name in pkgs.iter().map(|name| name.trim()) {
        if target.contains_key(name) {
            println!(
                "{} {} is already a dependency. Use `hut update` to change it.",
                "info:".cyan().bold(),
                name.bold()
            );
            continue;
        }
        if linked_package_path(&cache, name)?.is_none() && index.find(name).is_none() {
            return Err(HutError::PackageNotFound(name.to_owned()));
        }
        target.insert(name.to_owned(), "latest".to_owned());
        added.push(name);
    }

    if added.is_empty() {
        return Ok(());
    }

    let lock_path = config_path.with_file_name("hut.lock");
    let lockfile = Lockfile::load(&lock_path)?;
    println!("{} dependencies...", "Resolving".bold().cyan());
    let (_, lockfile) = resolve_and_lock_dependencies(&config, &lockfile, &index, &cache)?;
    config.save(&config_path)?;
    lockfile.save(&lock_path)?;

    println!(
        "{} installed {}",
        "Done".green().bold(),
        added.join(", ").bold()
    );
    Ok(())
}

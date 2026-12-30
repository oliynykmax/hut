use std::collections::BTreeSet;

use colored::Colorize;

use hut::config::HutConfig;
use hut::error::HutResult;
use hut::fetcher::linked_package_path;
use hut::lockfile::Lockfile;

pub fn cmd_remove(pkg: &str) -> HutResult<()> {
    let (mut config, config_path) = HutConfig::find()?;
    let direct = config.dependencies.remove(pkg).is_some();
    let build = config.build_dependencies.remove(pkg).is_some();
    let test = config.test_dependencies.remove(pkg).is_some();
    if !(direct || build || test) {
        eprintln!(
            "{} '{}' is not a dependency of this project.",
            "info:".yellow().bold(),
            pkg.yellow()
        );
        return Ok(());
    }

    let lock_path = config_path.with_file_name("hut.lock");
    let mut lockfile = Lockfile::load(&lock_path)?;
    let mut pending = config
        .dependencies
        .keys()
        .chain(config.build_dependencies.keys())
        .chain(config.test_dependencies.keys())
        .cloned()
        .collect::<Vec<_>>();
    let mut retained = BTreeSet::new();
    let cache = crate::commands::cache_dir();
    while let Some(name) = pending.pop() {
        if retained.insert(name.clone()) {
            if let Some(pin) = lockfile.get(&name) {
                pending.extend(pin.dependencies.keys().cloned());
            }
            if let Some(path) = linked_package_path(&cache, &name)? {
                let linked = HutConfig::load(&path.join("hut.toml"))?;
                pending.extend(
                    linked
                        .dependencies
                        .keys()
                        .chain(linked.build_dependencies.keys())
                        .cloned(),
                );
            }
        }
    }

    config.save(&config_path)?;
    if lock_path.is_file() {
        if lockfile.version >= 2 {
            lockfile.packages.retain(|name, _| retained.contains(name));
        } else if !retained.contains(pkg) {
            lockfile.remove(pkg);
        }
        lockfile.packages.retain(|_, pin| !pin.is_link());
        lockfile.save(&lock_path)?;
    }
    println!("{} {} from hut.toml", "Removed".green().bold(), pkg.bold());
    Ok(())
}

use colored::Colorize;

use crate::commands::cache_dir;
use hut::config::HutConfig;
use hut::error::{HutError, HutResult};
use hut::fetcher::{copy_locked_source, linked_package_path, package_cache_dir};
use hut::index::PackagesIndex;
use hut::lockfile::Lockfile;
use hut::package::LibraryTarget;

pub fn cmd_patch(pkg: &str) -> HutResult<()> {
    let (_, config_path) = HutConfig::find()?;
    let root = config_path.parent().expect("manifest parent");
    let lockfile = Lockfile::load(&root.join("hut.lock"))?;
    let locked = lockfile.get(pkg).ok_or_else(|| {
        HutError::Other(format!(
            "'{pkg}' is not in the lockfile. Run `hut install` first."
        ))
    })?;

    let cache = cache_dir();
    let pkg_dir = if locked.is_link() {
        linked_package_path(&cache, pkg)?
            .ok_or_else(|| HutError::PackageNotFound(pkg.to_owned()))?
    } else {
        let target = package_cache_dir(&root.join(".hut/patches"), pkg)?;
        if !target.is_dir() {
            let parent = target.parent().expect("patch parent");
            std::fs::create_dir_all(parent)?;
            let stage = tempfile::tempdir_in(parent)?;
            copy_locked_source(&cache, locked, lockfile.version, stage.path())?;
            let manifest = stage.path().join("hut.toml");
            if !manifest.is_file() {
                let index = PackagesIndex::load_builtin()?;
                let entry = index
                    .find(pkg)
                    .ok_or_else(|| HutError::PackageNotFound(pkg.to_owned()))?;
                let mut config = HutConfig::default_template(pkg);
                config.package.version = hut::fetcher::strip_tag_prefix(&locked.version);
                config.package.includes = entry.includes.clone();
                config.package.sources = entry.sources.clone();
                config.build.extra_cflags = entry.cflags.clone();
                config.build.extra_ldflags = entry.ldflags.clone();
                for define in &entry.defines {
                    let (key, value) = define.split_once('=').unwrap_or((define, ""));
                    config
                        .build
                        .defines
                        .insert(key.to_owned(), value.to_owned());
                }
                if !entry.build.is_empty() {
                    config.scripts.insert("build".into(), entry.build.clone());
                    config
                        .libraries
                        .extend(entry.libs.iter().map(|name| LibraryTarget {
                            name: name.clone(),
                            sources: Vec::new(),
                            lib_type: "static".into(),
                        }));
                }
                config.save(&manifest)?;
            }
            std::fs::rename(stage.path(), &target)?;
        }
        target
    };

    println!(
        "{} {}@{} at:",
        "Patch".bold(),
        pkg.bold(),
        locked.version.bold()
    );
    println!("  {}", pkg_dir.display());
    println!("Apply your edits there, then run `hut link` with that path.");
    Ok(())
}

use std::path::{Path, PathBuf};

use colored::Colorize;
use sha2::{Digest, Sha256};

use crate::commands::cache_dir;
use hut::config::HutConfig;
use hut::error::{HutError, HutResult};
use hut::fetcher::{linked_package_path, package_cache_dir, strip_tag_prefix};
use hut::index::PackagesIndex;
use hut::lockfile::{LockedPackage, Lockfile};
use hut::package::LibraryTarget;

pub fn cmd_patch(pkg: &str) -> HutResult<()> {
    let (_, config_path) = HutConfig::find()?;
    let root = config_path.parent().expect("manifest parent");
    let cache = cache_dir();
    let (version, pkg_dir) = if let Some(path) = linked_package_path(&cache, pkg)? {
        let config = HutConfig::load(&path.join("hut.toml"))?;
        (config.package.version, path)
    } else {
        let lockfile = Lockfile::load(&root.join("hut.lock"))?;
        let locked = lockfile
            .get(pkg)
            .filter(|pin| !pin.is_link())
            .ok_or_else(|| {
                HutError::Other(format!(
                    "'{pkg}' is not pinned in the lockfile. Run `hut install` first."
                ))
            })?;
        let path = extract_patch(
            &root.join(".hut/patches"),
            &cache,
            pkg,
            locked,
            lockfile.version,
        )?;
        (locked.version.clone(), path)
    };

    println!("{} {}@{} at:", "Patch".bold(), pkg.bold(), version.bold());
    println!("  {}", pkg_dir.display());
    println!("Apply your edits there, then run `hut link` with that path.");
    Ok(())
}

fn extract_patch(
    patches: &Path,
    cache: &Path,
    pkg: &str,
    locked: &LockedPackage,
    lock_version: u32,
) -> HutResult<PathBuf> {
    let version = strip_tag_prefix(&locked.version);
    let version_key = hex::encode(Sha256::digest(&version));
    let path_for_revision =
        |commit: &str| package_cache_dir(&patches.join(commit).join(&version_key), pkg);
    let existing_patch = |commit: &str| -> HutResult<Option<PathBuf>> {
        let target = path_for_revision(commit)?;
        if target.is_dir() {
            return Ok(Some(target));
        }
        let legacy = package_cache_dir(&patches.join(commit), pkg)?;
        let matches_release = HutConfig::load(&legacy.join("hut.toml"))
            .is_ok_and(|config| config.package.name == pkg && config.package.version == version);
        Ok(matches_release.then_some(legacy))
    };
    if lock_version >= 2
        && matches!(locked.source.len(), 40 | 64)
        && locked.source.bytes().all(|byte| byte.is_ascii_hexdigit())
        && let Some(target) = existing_patch(&locked.source)?
    {
        return Ok(target);
    }

    std::fs::create_dir_all(patches)?;
    let stage = tempfile::tempdir_in(patches)?;
    let commit = locked.copy_git_source(cache, lock_version, stage.path())?;
    if let Some(target) = existing_patch(&commit)? {
        return Ok(target);
    }
    let target = path_for_revision(&commit)?;
    let manifest = stage.path().join("hut.toml");
    if manifest.is_file() {
        let mut config = HutConfig::load(&manifest)?;
        config.package.name = pkg.to_owned();
        config.package.version = version;
        config.save(&manifest)?;
    } else {
        write_patch_manifest(pkg, &locked.version, &manifest)?;
    }
    let parent = target.parent().expect("patch parent");
    std::fs::create_dir_all(parent)?;
    if let Err(error) = std::fs::rename(stage.path(), &target) {
        if !target.is_dir() {
            return Err(error.into());
        }
    }
    Ok(target)
}

fn write_patch_manifest(pkg: &str, version: &str, path: &Path) -> HutResult<()> {
    let index = PackagesIndex::load_builtin()?;
    let entry = index
        .find(pkg)
        .ok_or_else(|| HutError::PackageNotFound(pkg.to_owned()))?;
    let mut config = HutConfig::default_template(pkg);
    config.package.version = strip_tag_prefix(version);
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
    config.save(path)
}

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use colored::Colorize;
use walkdir::WalkDir;

use hut::builder::is_source_file;
use hut::config::HutConfig;
use hut::error::HutResult;

use super::build::build_targets;
use super::{cache_dir, find_project_root};

pub fn cmd_dev() -> HutResult<()> {
    let root = find_project_root()?;
    let manifest = root.join("hut.toml");
    let mut files = watched_files(&root);

    println!("{}", "Dev mode (watch + rebuild)".bold().underline());
    rebuild(&manifest);
    println!("Watching for changes (press Ctrl+C to stop)...");

    loop {
        std::thread::sleep(Duration::from_secs(1));
        let current = watched_files(&root);
        if current == files {
            continue;
        }

        files = current;
        println!();
        println!("{}", "Files changed, rebuilding...".yellow().bold());
        rebuild(&manifest);
    }
}

fn rebuild(manifest: &Path) {
    match HutConfig::load(manifest).and_then(|config| build_targets(&config, false)) {
        Ok(()) => println!("{} Build succeeded.", "✓".green().bold()),
        Err(error) => eprintln!("{} Build failed: {error}", "✗".red().bold()),
    }
}

fn watched_files(root: &Path) -> BTreeMap<PathBuf, SystemTime> {
    let cache = cache_dir();
    let mut files = BTreeMap::new();
    let mut seen = BTreeSet::new();
    let mut include_dirs = BTreeSet::new();
    let mut pending = vec![root.to_owned()];
    let mut names = BTreeSet::new();
    if let Ok(lock) = hut::Lockfile::load(&root.join("hut.lock")) {
        names.extend(lock.packages.into_keys());
    }
    while let Some(dir) = pending.pop() {
        if !seen.insert(dir.clone()) {
            continue;
        }
        files.extend(source_files(&dir));
        if let Ok(config) = HutConfig::load(&dir.join("hut.toml")) {
            include_dirs.extend(
                config
                    .build
                    .include_dirs
                    .iter()
                    .chain(&config.package.includes)
                    .filter_map(|path| dir.join(path).canonicalize().ok())
                    .filter(|path| path.is_dir() && !path.starts_with(&dir)),
            );
            names.extend(config.dependencies.into_keys());
            names.extend(config.build_dependencies.into_keys());
            if dir == root {
                names.extend(config.test_dependencies.into_keys());
            }
        }
        for name in std::mem::take(&mut names) {
            if let Ok(Some(path)) = hut::fetcher::linked_package_path(&cache, &name) {
                pending.push(path);
            }
        }
    }
    for dir in include_dirs.difference(&seen) {
        files.extend(source_files(dir));
    }
    files
}

fn source_files(root: &Path) -> impl Iterator<Item = (PathBuf, SystemTime)> {
    WalkDir::new(root)
        .into_iter()
        .filter_entry(|entry| {
            entry.file_name() != ".git" && !(entry.depth() == 1 && entry.file_name() == "target")
        })
        .filter_map(Result::ok)
        .filter(|entry| entry.path().is_file())
        .filter(|entry| {
            let path = entry.path();
            entry.file_name() == "hut.toml"
                || entry.file_name() == "hut.lock"
                || is_source_file(path)
                || matches!(
                    path.extension().and_then(|ext| ext.to_str()),
                    Some("h" | "hpp" | "hxx" | "hh" | "inc" | "inl" | "ipp" | "tpp")
                )
        })
        .filter_map(|entry| {
            let modified = entry.metadata().ok()?.modified().ok()?;
            Some((entry.into_path(), modified))
        })
}

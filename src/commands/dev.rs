use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use colored::Colorize;
use walkdir::WalkDir;

use hut::builder::is_source_file;
use hut::config::HutConfig;
use hut::error::HutResult;

use super::build::build_targets;
use super::find_project_root;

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
        .collect()
}

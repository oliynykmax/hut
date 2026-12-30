// ── cmd_fmt, cmd_lint, cmd_clean ──────────────────────────────────────────────────────────

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::process::Command;

use colored::Colorize;
use walkdir::WalkDir;

use hut::builder;
use hut::config::HutConfig;
use hut::error::{HutError, HutResult};
use hut::targets::{project_targets, test_targets};

use crate::commands::find_project_root;

use super::helpers::find_command;

fn project_root_and_config() -> HutResult<(PathBuf, HutConfig)> {
    let cwd = std::env::current_dir()?;
    for ancestor in cwd.ancestors() {
        let path = ancestor.join("hut.toml");
        if path.exists() {
            let config = HutConfig::load(&path)?;
            return Ok((ancestor.to_path_buf(), config));
        }
    }
    let name = cwd
        .file_name()
        .unwrap_or_default()
        .to_string_lossy()
        .to_string();
    Ok((cwd, HutConfig::default_template(&name)))
}

fn source_configs(config: &HutConfig, root: &Path) -> HutResult<Vec<HutConfig>> {
    Ok(project_targets(config)?
        .into_iter()
        .map(|target| target.config_for(config))
        .chain(
            test_targets(config, root)?
                .into_iter()
                .map(|test| test.config_for(config)),
        )
        .collect())
}

fn formatting_files(project_root: &Path, config: &HutConfig) -> HutResult<BTreeSet<PathBuf>> {
    let project_root = project_root.canonicalize()?;
    let generated = ["target", ".hut", ".git"].map(|dir| project_root.join(dir));
    let is_project_file = |path: &Path| {
        path.starts_with(&project_root) && !generated.iter().any(|dir| path.starts_with(dir))
    };

    let mut configs: Vec<_> = project_targets(config)?
        .into_iter()
        .map(|target| target.config_for(config))
        .collect();
    let mut files = BTreeSet::new();
    if !config.tests.is_empty() {
        for test in &config.tests {
            let mut test_config = config.clone();
            test_config.build.sources = test.sources.clone();
            configs.push(test_config);
        }
    } else {
        let tests_dir = project_root.join("tests");
        if tests_dir.is_dir() {
            for entry in WalkDir::new(&tests_dir)
                .into_iter()
                .filter_entry(|entry| is_project_file(entry.path()))
            {
                let entry = entry
                    .map_err(|error| HutError::Other(format!("Cannot scan tests: {error}")))?;
                if entry.path().is_file() && builder::is_source_file(entry.path()) {
                    let path = entry.path().canonicalize()?;
                    if is_project_file(&path) {
                        files.insert(path);
                    }
                }
            }
        }
    }

    let directories = ["include", "src"]
        .into_iter()
        .chain(config.build.include_dirs.iter().map(String::as_str))
        .chain(config.package.includes.iter().map(String::as_str))
        .chain(
            configs
                .iter()
                .flat_map(|config| {
                    if config.build.sources.is_empty() {
                        &config.package.sources
                    } else {
                        &config.build.sources
                    }
                })
                .map(String::as_str),
        )
        .map(|dir| project_root.join(dir))
        .filter(|dir| dir.is_dir());
    let mut header_dirs = BTreeMap::new();
    for dir in directories {
        let dir = dir.canonicalize()?;
        if is_project_file(&dir) {
            header_dirs.insert(dir, usize::MAX);
        }
    }

    for config in configs {
        for path in builder::collect_sources(&config, &project_root)? {
            let path = path.canonicalize()?;
            if is_project_file(&path) {
                files.insert(path);
            }
        }
    }

    for path in &files {
        if let Some(parent) = path.parent()
            && !parent
                .ancestors()
                .any(|dir| header_dirs.get(dir) == Some(&usize::MAX))
        {
            header_dirs.entry(parent.to_owned()).or_insert(1);
        }
    }

    for (dir, depth) in header_dirs {
        for entry in WalkDir::new(dir)
            .max_depth(depth)
            .into_iter()
            .filter_entry(|entry| is_project_file(entry.path()))
        {
            let entry =
                entry.map_err(|error| HutError::Other(format!("Cannot scan headers: {error}")))?;
            let path = entry.path();
            if matches!(
                path.extension().and_then(|ext| ext.to_str()),
                Some("h" | "H" | "hh" | "hpp" | "hxx" | "h++")
            ) && path.is_file()
            {
                let path = path.canonicalize()?;
                if is_project_file(&path) {
                    files.insert(path);
                }
            }
        }
    }
    Ok(files)
}

pub fn cmd_fmt(check: bool) -> HutResult<()> {
    let Some(formatter) = find_command("clang-format") else {
        return Err(HutError::Other(
            "clang-format not found. Install it:\n  • Ubuntu/Debian:  sudo apt install clang-format\n  • macOS:          brew install clang-format\n  • Arch:           sudo pacman -S clang".into(),
        ));
    };

    let (project_root, config) = project_root_and_config()?;
    let files = formatting_files(&project_root, &config)?;
    if files.is_empty() {
        println!("{} No C/C++ source files found.", "info:".dimmed());
        return Ok(());
    }

    let flags: &[&str] = if check {
        println!("{} Checking formatting...", "→".dimmed());
        &["--dry-run", "--Werror"]
    } else {
        &["-i"]
    };
    let mut failed = 0;
    for file in &files {
        if !check {
            println!("{} {}", "fmt".green(), file.display());
        }
        let status = Command::new(&formatter).args(flags).arg(file).status()?;
        if !status.success() {
            eprintln!("  {} {}", "✗".red(), file.display());
            failed += 1;
        }
    }

    if failed != 0 {
        return Err(HutError::Other(format!(
            "clang-format failed for {failed} of {} files.",
            files.len()
        )));
    }
    if check {
        println!(
            "{} All {} file(s) are properly formatted.",
            "✓".green(),
            files.len()
        );
    } else {
        println!("{} Formatted {} file(s).", "✓".green(), files.len());
    }
    Ok(())
}

pub fn cmd_lint() -> HutResult<()> {
    let (root, config) = project_root_and_config()?;
    let configs = source_configs(&config, &root)?;
    let deps = super::build::resolve_project_dependencies(&config)?;
    let (cc, cxx) = builder::compiler_drivers(&config.build.compiler)?;
    let tidy = find_command("clang-tidy");
    let mut checked = 0;
    let mut failed = 0;
    for config in configs {
        let includes = builder::project_includes(&config, &deps, &root);
        for src in builder::collect_sources(&config, &root)? {
            let flags = hut::flags::collect_flags(
                &config,
                &deps,
                &config.package.name,
                &includes,
                &src,
                false,
            );
            let mut cmd = if let Some(tidy) = &tidy {
                let mut cmd = Command::new(tidy);
                cmd.arg("--allow-no-checks").arg(&src).arg("--");
                cmd
            } else {
                let mut cmd = builder::driver_command(if builder::is_cpp_file(&src) {
                    &cxx
                } else {
                    &cc
                });
                cmd.args(["-fsyntax-only", "-Wall", "-Wextra", "-Wpedantic"])
                    .arg(&src);
                cmd
            };
            println!("  {} {}", "lint".green(), src.display());
            checked += 1;
            if !cmd.args(flags.cflags).status()?.success() {
                failed += 1;
            }
        }
    }
    if failed != 0 {
        return Err(HutError::Other(format!(
            "Lint failed for {failed} of {checked} files"
        )));
    }
    println!("{} Linted {checked} source file(s).", "✓".green());
    Ok(())
}

/// 25. `hut clean` — remove build artifacts (target/)
pub fn cmd_clean() -> HutResult<()> {
    let project_root = find_project_root()?;
    let target_dir = project_root.join("target");

    if !target_dir.exists() {
        println!("{} No build artifacts to clean.", "info:".dimmed());
        return Ok(());
    }

    let size = hut::fetcher::cache_size_human(&target_dir).ok();

    std::fs::remove_dir_all(&target_dir)?;
    print!("{} Removed target/", "Cleaned".green().bold());
    if let Some(ref s) = size {
        println!(" ({s})");
    } else {
        println!();
    }
    Ok(())
}

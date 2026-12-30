// ── cmd_fmt, cmd_lint, cmd_clean ──────────────────────────────────────────────────────────

use std::path::PathBuf;

use colored::Colorize;

use hut::builder;
use hut::config::HutConfig;
use hut::error::{HutError, HutResult};
use hut::targets::project_targets;
use std::process::Command;

use crate::commands::{command_exists, find_project_root};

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

pub fn cmd_fmt(check: bool) -> HutResult<()> {
    if !command_exists("clang-format") {
        return Err(HutError::Other(
            "clang-format not found. Install it:\n  • Ubuntu/Debian:  sudo apt install clang-format\n  • macOS:          brew install clang-format\n  • Arch:           sudo pacman -S clang".into(),
        ));
    }

    let (project_root, config) = project_root_and_config()?;

    let mut files = Vec::new();
    for target in project_targets(&config)? {
        files.extend(builder::collect_sources(
            &target.config_for(&config),
            &project_root,
        )?);
    }

    // Also format headers in include dirs
    for inc in &["include", "src"] {
        let dir = project_root.join(inc);
        if dir.exists() {
            if let Ok(entries) = std::fs::read_dir(&dir) {
                for entry in entries.flatten() {
                    let path = entry.path();
                    if path.is_file() {
                        if let Some(ext) = path.extension() {
                            if ext == "h" || ext == "hpp" || ext == "hxx" {
                                files.push(path);
                            }
                        }
                    }
                }
            }
        }
    }

    files.sort();
    files.dedup();

    if files.is_empty() {
        println!("{} No C/C++ source files found.", "info:".dimmed());
        return Ok(());
    }

    if check {
        println!("{} Checking formatting...", "→".dimmed());
        let mut failed = Vec::new();
        for file in &files {
            let output = std::process::Command::new("clang-format")
                .args(["--dry-run", "--Werror"])
                .arg(file)
                .output()?;
            if !output.status.success() {
                failed.push(file.clone());
            }
        }
        if failed.is_empty() {
            println!(
                "{} All {} file(s) are properly formatted.",
                "✓".green(),
                files.len()
            );
        } else {
            for f in &failed {
                eprintln!("  {} {}", "M".red(), f.display());
            }
            return Err(HutError::Other(format!(
                "{} file(s) need formatting. Run `hut fmt` to fix.",
                failed.len()
            )));
        }
    } else {
        for file in &files {
            print!("{} {}", "fmt".green(), file.display());
            let output = std::process::Command::new("clang-format")
                .arg("-i")
                .arg(file)
                .output()?;
            if output.status.success() {
                println!();
            } else {
                println!("  {} failed", "✗".red());
            }
        }
        println!("{} Formatted {} file(s).", "✓".green(), files.len());
    }

    Ok(())
}

pub fn cmd_lint() -> HutResult<()> {
    let (root, config) = project_root_and_config()?;
    let targets = project_targets(&config)?;
    let deps = super::build::resolve_project_dependencies(&config)?;
    let (cc, cxx) = builder::compiler_drivers(&config.build.compiler)?;
    let tidy = command_exists("clang-tidy");
    let mut checked = 0;
    let mut failed = 0;
    for target in targets {
        let config = target.config_for(&config);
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
            let mut cmd = if tidy {
                let mut cmd = Command::new("clang-tidy");
                cmd.arg("--allow-no-checks").arg(&src).arg("--");
                cmd
            } else {
                let mut cmd = Command::new(if builder::is_cpp_file(&src) {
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

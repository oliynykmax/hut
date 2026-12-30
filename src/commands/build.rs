use std::io::{BufRead, IsTerminal, Write};

use colored::Colorize;

use hut::builder::build_project;
use hut::config::HutConfig;
use hut::error::HutResult;
use hut::lockfile::Lockfile;
use hut::package::ResolvedDependency;
use hut::targets::project_targets;

use crate::commands::{available_compilers, cache_dir, lockfile_path};

pub fn cmd_build(release: bool, compiler_override: Option<&str>) -> HutResult<()> {
    let (mut config, config_path) = HutConfig::find()?;
    if let Some(compiler) = compiler_override {
        config.build.compiler = if compiler == "auto" {
            select_automatic_compiler()
        } else {
            compiler.to_owned()
        };
        hut::builder::compiler_drivers(&config.build.compiler)?;
    }

    build_targets(&config, release)?;

    if compiler_override.is_some() {
        config.save(&config_path)?;
        println!(
            "{} Saved compiler preference '{}' to hut.toml",
            "✓".green().bold(),
            config.build.compiler.bold()
        );
    }

    Ok(())
}

fn select_automatic_compiler() -> String {
    if !std::io::stdin().is_terminal()
        && ["CC", "CXX"]
            .iter()
            .any(|key| std::env::var_os(key).is_some())
    {
        return "auto".into();
    }
    let available = available_compilers();
    if available.len() <= 1 || !std::io::stdin().is_terminal() {
        return available
            .into_iter()
            .next()
            .unwrap_or_else(|| "auto".into());
    }

    println!(
        "{} Available compilers:",
        "Select compiler:".bold().yellow()
    );
    for (index, compiler) in available.iter().enumerate() {
        println!("  {}) {}", index + 1, compiler.bold());
    }
    print!("  choice [1-{}]: ", available.len());
    let _ = std::io::stdout().flush();

    let mut line = String::new();
    if std::io::stdin().lock().read_line(&mut line).is_ok()
        && let Ok(choice) = line.trim().parse::<usize>()
        && let Some(chosen) = choice.checked_sub(1).and_then(|index| available.get(index))
    {
        return chosen.clone();
    }

    "auto".to_owned()
}

pub(super) fn build_targets(config: &HutConfig, release: bool) -> HutResult<()> {
    let targets = project_targets(config)?;
    let resolved = resolve_project_dependencies(config)?;
    for target in targets {
        build_project(&target.config_for(config), &resolved, release)?;
    }
    Ok(())
}

pub(super) fn resolve_project_dependencies(
    config: &HutConfig,
) -> HutResult<Vec<ResolvedDependency>> {
    let lockfile = Lockfile::load(&lockfile_path())?;
    if config.dependencies.is_empty()
        && config.build_dependencies.is_empty()
        && config.test_dependencies.is_empty()
    {
        return Ok(Vec::new());
    }

    let index = hut::index::PackagesIndex::load_builtin()?;
    let (resolved, updated) =
        hut::resolver::resolve_and_lock_dependencies(config, &lockfile, &index, &cache_dir())?;
    if updated != lockfile {
        updated.save(&lockfile_path())?;
    }
    Ok(resolved)
}

use std::path::Path;
use std::process::Command;

use colored::Colorize;

use hut::builder::build_project;
use hut::config::HutConfig;
use hut::error::{HutError, HutResult};
use hut::package::ResolvedDependency;
use hut::targets::{TestCase, test_targets};

use super::build::resolve_project_dependencies;

pub fn cmd_test() -> HutResult<()> {
    let (config, config_path) = HutConfig::find()?;
    let root = config_path
        .parent()
        .expect("manifest has a parent directory");
    let tests = test_targets(&config, root)?;
    if tests.is_empty() {
        println!("No tests found.");
        return Ok(());
    }

    let resolved = resolve_project_dependencies(&config)?;
    let mut failures = 0;
    for test in &tests {
        match run_test(test, &config, root, &resolved) {
            Ok(()) => println!("{} {}", "PASS".green().bold(), test.name),
            Err(error) => {
                failures += 1;
                eprintln!("{} {} ({error})", "FAIL".red().bold(), test.name);
            }
        }
    }

    println!("{} passed, {} failed", tests.len() - failures, failures);
    if failures > 0 {
        return Err(HutError::Other("Test run failed.".into()));
    }
    Ok(())
}

fn run_test(
    test: &TestCase,
    config: &HutConfig,
    root: &Path,
    resolved: &[ResolvedDependency],
) -> HutResult<()> {
    println!("{} {}", "   Testing".green().bold(), test.name);
    build_project(&test.config_for(config), resolved, false)?;

    let binary = test.binary_path(root);
    let status = Command::new(&binary)
        .current_dir(root)
        .status()
        .map_err(|error| HutError::Other(format!("Failed to run {}: {error}", binary.display())))?;
    if !status.success() {
        return Err(HutError::Other(status.to_string()));
    }
    Ok(())
}

// ── cmd_run ──────────────────────────────────────────────────────────────

use std::process::Command;

use colored::Colorize;

use hut::builder::build_project;
use hut::config::HutConfig;
use hut::error::{HutError, HutResult};
use hut::package::BuildKind;
use hut::targets::project_targets;

use super::build::resolve_project_dependencies;

pub fn cmd_run(target: Option<String>, args: Vec<String>, release: bool) -> HutResult<()> {
    let (config, config_path) = HutConfig::find()?;
    let project_root = config_path
        .parent()
        .expect("manifest has a parent directory");
    let targets = project_targets(&config)?;
    let executables: Vec<_> = targets
        .iter()
        .filter(|target| target.kind == BuildKind::Executable)
        .collect();

    let executable = if let Some(name) = target.as_deref() {
        let executable = executables
            .iter()
            .copied()
            .find(|target| target.name == name);
        if executable.is_none()
            && let Some(script) = config.scripts.get(name)
        {
            return run_script(name, script, &args);
        }
        executable
            .ok_or_else(|| HutError::Config(format!("Unknown executable target '{name}'.")))?
    } else {
        match executables.as_slice() {
            [] => return Err(HutError::Config("No executable targets.".into())),
            [only] => only,
            _ => executables
                .iter()
                .copied()
                .find(|target| target.name == config.package.name)
                .ok_or_else(|| {
                    let names = executables
                        .iter()
                        .map(|target| target.name.as_str())
                        .collect::<Vec<_>>()
                        .join(", ");
                    HutError::Config(format!(
                        "Choose an executable with `hut run <target>`. Available targets: {names}."
                    ))
                })?,
        }
    };
    let target_name = &executable.name;
    let target_config = executable.config_for(&config);

    let resolved = resolve_project_dependencies(&config)?;
    build_project(&target_config, &resolved, release)?;
    let binary = executable.artifact_path(project_root, release);

    println!(
        "{} {} {}",
        "   Running".bold().green(),
        target_name.bold(),
        args.join(" ").dimmed()
    );

    let status = Command::new(&binary)
        .args(&args)
        .status()
        .map_err(|e| HutError::Other(format!("Failed to run {}: {}", binary.display(), e)))?;

    if !status.success() {
        return Err(HutError::ChildExit {
            context: "Process exited".into(),
            status,
        });
    }

    Ok(())
}

fn run_script(name: &str, script: &str, args: &[String]) -> HutResult<()> {
    println!("{} {}", "Running script:".bold().dimmed(), name.bold());
    let mut command = if cfg!(windows) {
        let mut command = Command::new("cmd");
        command.arg("/C").arg(script);
        command
    } else {
        let mut command = Command::new("sh");
        command.arg("-c").arg(script).arg(name);
        command
    };

    let status = command
        .args(args)
        .status()
        .map_err(|error| HutError::Other(format!("Failed to run script '{name}': {error}")))?;
    if !status.success() {
        return Err(HutError::ChildExit {
            context: format!("Script '{name}' failed"),
            status,
        });
    }
    Ok(())
}

// ── cmd_run ──────────────────────────────────────────────────────────────

use std::process::Command;

use colored::Colorize;

use hut::builder::build_project;
use hut::config::HutConfig;
use hut::error::{HutError, HutResult};
use hut::package::BuildKind;
use hut::targets::project_targets;

use super::build::resolve_project_dependencies;

pub fn cmd_run(
    target: Option<String>,
    args: Vec<String>,
    release: bool,
    jit: bool,
) -> HutResult<()> {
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
            && !jit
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

    // ── JIT path (via libtcc, in-process) ────────────────────────────────
    if jit {
        let sources = hut::builder::collect_sources(&target_config, project_root)?;

        if sources.is_empty() {
            return Err(HutError::Other(
                "No source files found for JIT compilation. Add .c/.cpp files to src/.".into(),
            ));
        }

        let mut tcc = hut::jit::Tcc::new().ok_or_else(|| {
            HutError::Other(
                "libtcc not found.\n\n\
                 Install TCC (Tiny C Compiler) to use `hut run --jit`:\n\
                   • Ubuntu/Debian:  sudo apt install tcc libtcc-dev\n\
                   • Fedora:         sudo dnf install tcc\n\
                   • Arch:           sudo pacman -S tcc\n\
                   • macOS:          brew install tcc\n\
                   • From source:\n\
                       git clone https://repo.or.cz/tinycc.git\n\
                       cd tinycc && ./configure && make && sudo make install"
                    .into(),
            )
        })?;

        println!(
            "{} {} source file(s)...",
            "   JIT".bold().magenta(),
            sources.len().to_string().bold()
        );

        // ── Add C++ include paths if any source file is C++ ──────────────
        let has_cxx = sources.iter().any(|s| {
            let ext = s.extension().and_then(|e| e.to_str()).unwrap_or("");
            matches!(ext, "cpp" | "cc" | "cxx" | "CPP" | "hpp" | "hh" | "hxx")
        });
        if has_cxx {
            let cxx_paths = hut::jit::Tcc::discover_cxx_include_paths();
            for path in &cxx_paths {
                let added = tcc.add_include_path(&path.display().to_string());
                if added {
                    println!(
                        "{} include path: {}",
                        "   JIT".bold().magenta(),
                        path.display().to_string().dimmed()
                    );
                }
            }
        }

        let mut combined_source = String::new();
        for src in &sources {
            let content = std::fs::read_to_string(src)
                .map_err(|e| HutError::Other(format!("Failed to read {}: {e}", src.display())))?;
            combined_source.push_str(&content);
            combined_source.push('\n');
        }

        // ── Compile all source files ────────────────────────────────────
        tcc.compile(&combined_source)
            .map_err(|e| HutError::Other(format!("JIT compilation failed: {e}")))?;

        tcc.relocate()
            .map_err(|e| HutError::Other(format!("JIT relocation failed: {e}")))?;

        println!(
            "{} {} (JIT)",
            "   Running".bold().green(),
            target_name.bold(),
        );

        let exit_code = tcc
            .run_main(&args)
            .map_err(|e| HutError::Other(format!("JIT execution failed: {e}")))?;

        // Flush stdout — JIT'ed code and hut share the same output buffer
        use std::io::Write;
        std::io::stdout().flush().ok();

        if exit_code != 0 {
            return Err(HutError::Other(format!(
                "Process exited with code {exit_code}"
            )));
        }

        return Ok(());
    }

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

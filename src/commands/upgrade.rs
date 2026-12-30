// ── cmd_upgrade ──────────────────────────────────────────────────────────────

use std::path::{Path, PathBuf};

use colored::Colorize;

use hut::error::{HutError, HutResult};

pub fn cmd_upgrade() -> HutResult<()> {
    use std::process::Command;

    let current_version = env!("CARGO_PKG_VERSION");

    // Find hut's source directory
    let source_dir = find_hut_source();

    let Some(src_dir) = source_dir else {
        eprintln!(
            "{} Could not find hut's git source directory.",
            "error:".red().bold()
        );
        eprintln!();
        eprintln!("  hut upgrade needs the source repo to git pull + rebuild.");
        eprintln!("  Clone it once and hut will self-update from there:");
        eprintln!();
        eprintln!(
            "    {}",
            "git clone git@github.com:oliynykmax/hut.git ~/.hut".dimmed()
        );
        eprintln!("    {}", "cd ~/.hut && cargo build --release".dimmed());
        eprintln!("    {}", "cp target/release/hut ~/.local/bin/".dimmed());
        return Err(HutError::Other(
            "hut source directory not found. Clone to ~/.hut for self-update support.".into(),
        ));
    };

    println!("→ Checking for the latest version...");
    run_git(&src_dir, &["fetch", "origin"])?;
    let upstream = run_git(
        &src_dir,
        &["rev-parse", "--verify", "refs/remotes/origin/main"],
    )?;
    let upstream = upstream.trim();
    let manifest = run_git(&src_dir, &["show", &format!("{upstream}:Cargo.toml")])?;
    let manifest: toml::Value = toml::from_str(&manifest)?;
    let new_version = manifest
        .get("package")
        .and_then(|package| package.get("version"))
        .and_then(toml::Value::as_str)
        .ok_or_else(|| HutError::Other("Missing package.version in upstream Cargo.toml".into()))?;

    if semver::Version::parse(new_version)? <= semver::Version::parse(current_version)? {
        println!(
            "{} hut v{} is already the latest version",
            "✓".green(),
            current_version
        );
        return Ok(());
    }

    run_git(&src_dir, &["merge-base", "--is-ancestor", "HEAD", upstream]).map_err(|e| {
        HutError::Other(format!(
            "Cannot fast-forward the Hut source checkout to origin/main: {e}"
        ))
    })?;
    let dirty = !run_git(&src_dir, &["status", "--porcelain"])?.is_empty();
    if dirty {
        run_git(
            &src_dir,
            &["stash", "push", "--include-untracked", "-m", "hut upgrade"],
        )?;
        println!("Saved local changes in the Hut source checkout's Git stash.");
    }
    run_git(&src_dir, &["merge", "--ff-only", upstream])?;

    println!("{} Building hut v{}...", "→".dimmed(), new_version);
    let build = Command::new("cargo")
        .args(["build", "--release", "--manifest-path"])
        .arg(src_dir.join("Cargo.toml"))
        .output()?;

    if !build.status.success() {
        let stderr = String::from_utf8_lossy(&build.stderr);
        return Err(HutError::Other(format!("build failed: {}", stderr.trim())));
    }

    let current_exe = std::env::current_exe()?;
    let new_binary = src_dir.join("target/release/hut");
    let stage = tempfile::NamedTempFile::new_in(current_exe.parent().unwrap())?;
    std::fs::copy(new_binary, stage.path())?;
    stage.persist(&current_exe).map_err(|error| error.error)?;

    println!(
        "{} hut upgraded from v{} to v{}",
        "✓".green(),
        current_version,
        new_version
    );

    // Reseed ~/.config/hut/packages.toml with new entries from
    // the just-built binary's embedded index.
    let _ = hut::index::PackagesIndex::reseed_user_index();
    Ok(())
}

/// Try to find hut's source directory by checking common locations.
fn find_hut_source() -> Option<PathBuf> {
    let home = dirs::home_dir()?;
    let candidates = [
        home.join(".hut"), // default git clone location
        PathBuf::from("/usr/local/lib/hut"),
        home.join("hut"), // cloned as ~/hut
        std::env::current_dir().ok()?,
    ];

    for cand in &candidates {
        if cand.join("Cargo.toml").exists() && cand.join(".git").exists() {
            return Some(cand.clone());
        }
    }
    None
}

fn run_git(source_dir: &Path, args: &[&str]) -> HutResult<String> {
    let output = std::process::Command::new("git")
        .current_dir(source_dir)
        .args(args)
        .output()?;
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        return Err(HutError::Other(format!(
            "git {} failed: {}",
            args.join(" "),
            stderr.trim()
        )));
    }
    Ok(String::from_utf8_lossy(&output.stdout).into_owned())
}

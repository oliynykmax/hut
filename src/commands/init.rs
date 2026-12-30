// ── cmd_init ──────────────────────────────────────────────────────────────

use std::fs::{self, File};
use std::io::{BufRead, ErrorKind, IsTerminal, Write};

use colored::Colorize;

use hut::builder;
use hut::config::HutConfig;
use hut::error::HutResult;
use hut::targets::source_defines_main;

use crate::commands::{HELLO_WORLD_C, HELLO_WORLD_CPP, available_compilers};

pub fn cmd_init(name: Option<String>) -> HutResult<()> {
    let project_dir = std::env::current_dir()?.join(name.as_deref().unwrap_or("."));
    fs::create_dir_all(&project_dir)?;
    let project_dir = project_dir.canonicalize()?;
    let project_name = project_dir
        .file_name()
        .map(|name| name.to_string_lossy())
        .unwrap_or_else(|| "my-project".into());

    let config_path = project_dir.join("hut.toml");
    if config_path.exists() {
        eprintln!(
            "{} a hut.toml already exists in this directory",
            "warning:".yellow().bold()
        );
        return Ok(());
    }

    let mut config = HutConfig::default_template(&project_name);

    // ── Interactive prompts (TTY only; non-TTY keeps defaults: C, auto) ────
    if std::io::stdout().is_terminal() {
        let stdin = std::io::stdin();
        let mut lines = stdin.lock();

        // Language
        println!();
        println!("{} Select language:", "→".dimmed());
        println!("  1) C  (default)");
        println!("  2) C++");
        print!("  choice [1]: ");
        std::io::stdout().flush().ok();

        let mut buf = String::new();
        let _ = lines.read_line(&mut buf);
        match buf.trim() {
            "2" => {
                config.package.language = "c++".to_string();
                if config.build.cpp_standard.is_none() {
                    config.build.cpp_standard = Some("c++17".to_string());
                }
            }
            _ => {} // default: C
        }

        // Compiler
        let available = available_compilers();
        println!();
        println!("{} Select compiler:", "→".dimmed());
        for (i, cc) in available.iter().enumerate() {
            println!("  {}) {}", i + 1, cc.bold());
        }
        println!("  a) auto (detect: {})", available.join("→").dimmed());
        print!("  choice [a]: ");
        std::io::stdout().flush().ok();

        buf.clear();
        let _ = lines.read_line(&mut buf);
        let choice = buf.trim();
        match choice.parse::<usize>() {
            Ok(n) if n >= 1 && n <= available.len() => {
                config.build.compiler = available[n - 1].clone();
            }
            _ => {} // default: auto
        }
        println!();
    }

    let mut has_entry_point = false;
    for source in builder::collect_sources(&config, &project_dir)? {
        if source_defines_main(&source)? {
            has_entry_point = true;
            break;
        }
    }

    config.save(&config_path)?;
    println!("{} {}", "Created".green().bold(), config_path.display());

    if !has_entry_point {
        let src_dir = project_dir.join("src");
        fs::create_dir_all(&src_dir)?;
        let (source_ext, template) = if config.package.language == "c++" {
            ("cpp", HELLO_WORLD_CPP)
        } else {
            ("c", HELLO_WORLD_C)
        };
        let source_path = src_dir.join(format!("main.{source_ext}"));
        match File::create_new(source_path) {
            Ok(mut file) => {
                let source = template.replace("{NAME}", &escape_string_literal(&project_name));
                file.write_all(source.as_bytes())?;
                println!(
                    "{} src/main.{source_ext} (hello world)",
                    "Created".green().bold()
                );
            }
            Err(error) if error.kind() == ErrorKind::AlreadyExists => {}
            Err(error) => return Err(error.into()),
        }
    }

    // Create a basic .gitignore
    let gitignore = project_dir.join(".gitignore");
    if !gitignore.exists() {
        std::fs::write(&gitignore, "target/\n*.o\n*.a\n*.so\n")?;
    }

    // Initialize a git repository
    let git_dir = project_dir.join(".git");
    if !git_dir.exists() {
        match std::process::Command::new("git")
            .arg("init")
            .arg("-q")
            .current_dir(&project_dir)
            .status()
        {
            Ok(status) if status.success() => {
                println!("{} .git repository", "Initialized".green().bold());
            }
            _ => {
                // git not installed — that's fine
            }
        }
    }

    println!();
    println!("{} Run:", "Next steps:".bold());
    println!("  hut build");
    println!("  hut run");
    Ok(())
}

fn escape_string_literal(name: &str) -> String {
    let mut escaped = String::new();
    for byte in name.bytes() {
        match byte {
            b'"' | b'\\' | b'?' => {
                escaped.push('\\');
                escaped.push(char::from(byte));
            }
            b' '..=b'~' => escaped.push(char::from(byte)),
            _ => {
                use std::fmt::Write as _;
                write!(escaped, "\\{byte:03o}").unwrap();
            }
        }
    }
    escaped
}

// ── cmd_create ──────────────────────────────────────────────────────────────

use std::collections::BTreeSet;
use std::fs::{self, File};
use std::io::{ErrorKind, Write};

use colored::Colorize;

use hut::config::HutConfig;
use hut::error::{HutError, HutResult};
use hut::package::BuildKind;

use crate::commands::{APP_MAIN_C, LIB_HEADER, LIB_SOURCE, RAYLIB_GAME_C};

pub fn cmd_create(template: &str) -> HutResult<()> {
    let cwd = std::env::current_dir()?;

    let (config, sources): (_, &[(&str, &str)]) = match template {
        "lib" => {
            let mut config = HutConfig::default_template("mylib");
            config.build.kind = BuildKind::StaticLib;
            (
                config,
                &[("include/mylib.h", LIB_HEADER), ("src/mylib.c", LIB_SOURCE)],
            )
        }
        "app" => (
            HutConfig::default_template("myapp"),
            &[("src/main.c", APP_MAIN_C)],
        ),
        "raylib-game" => {
            let mut config = HutConfig::default_template("raylib-game");
            config.dependencies.insert("raylib".into(), "^5.0".into());
            (config, &[("src/main.c", RAYLIB_GAME_C)])
        }
        _ => {
            return Err(HutError::Other(format!(
                "unknown template '{template}'. Available: lib, app, raylib-game"
            )));
        }
    };

    let manifest = toml::to_string_pretty(&config)?;
    let files = [("hut.toml", manifest.as_str())]
        .into_iter()
        .chain(sources.iter().copied());
    let conflict =
        |name| HutError::Other(format!("Cannot create '{name}' because it already exists."));

    let parents: BTreeSet<_> = files
        .clone()
        .filter_map(|(name, _)| std::path::Path::new(name).parent())
        .filter(|path| !path.as_os_str().is_empty())
        .map(|path| cwd.join(path))
        .collect();
    for path in &parents {
        match fs::symlink_metadata(path) {
            Ok(_) if path.is_dir() => {}
            Ok(_) => {
                return Err(HutError::Other(format!(
                    "Cannot create files in '{}': expected a directory.",
                    path.display()
                )));
            }
            Err(error) if error.kind() == ErrorKind::NotFound => {}
            Err(error) => return Err(error.into()),
        }
    }

    for (name, _) in files.clone() {
        match fs::symlink_metadata(cwd.join(name)) {
            Ok(_) => return Err(conflict(name)),
            Err(error) if error.kind() == ErrorKind::NotFound => {}
            Err(error) => return Err(error.into()),
        }
    }

    let mut created_dirs = Vec::new();
    let mut created_files = Vec::new();
    let result = (|| -> HutResult<()> {
        for path in parents {
            match fs::create_dir(&path) {
                Ok(()) => created_dirs.push(path),
                Err(error) if error.kind() == ErrorKind::AlreadyExists && path.is_dir() => {}
                Err(error) => return Err(error.into()),
            }
        }
        for (name, content) in files.clone() {
            let path = cwd.join(name);
            let mut file = File::create_new(&path).map_err(|error| {
                if error.kind() == ErrorKind::AlreadyExists {
                    conflict(name)
                } else {
                    error.into()
                }
            })?;
            created_files.push(path);
            file.write_all(content.as_bytes())?;
        }
        Ok(())
    })();

    if let Err(error) = result {
        for path in created_files.into_iter().rev() {
            let _ = fs::remove_file(path);
        }
        for path in created_dirs.into_iter().rev() {
            let _ = fs::remove_dir(path);
        }
        return Err(error);
    }

    for (name, _) in files {
        println!("{} {name}", "Created".green().bold());
    }

    println!();
    println!("{} Run `hut build` to compile.", "Done!".green().bold());
    Ok(())
}

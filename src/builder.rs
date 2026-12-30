use std::collections::HashSet;
use std::fs::{self, File};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Instant, SystemTime};

use colored::Colorize;
use rayon::prelude::*;
use sha2::{Digest, Sha256};
use walkdir::WalkDir;

use crate::config::HutConfig;
use crate::error::{HutError, HutResult};
use crate::flags;
use crate::include;
use crate::package::{BuildKind, ResolvedDependency};

mod cache;
pub(crate) use cache::{dependencies, tool_state};

pub const NAMED_COMPILERS: &[&str] = &["gcc", "clang", "ftlc"];

pub fn compiler_drivers(preference: &str) -> HutResult<(String, String)> {
    if preference != "auto" {
        if command_exists(preference) {
            return Ok((preference.to_owned(), infer_cxx(preference)));
        }
        return Err(match preference {
            "ftlc" => HutError::FtlcUnavailable,
            "gcc" | "clang" => HutError::NoCompiler,
            _ => HutError::Config(format!(
                "Unsupported compiler '{preference}': executable not found."
            )),
        });
    }

    let cc = compiler_from_env("CC")
        .or_else(|| {
            NAMED_COMPILERS
                .iter()
                .copied()
                .chain(["cc"])
                .find(|cmd| command_exists(cmd))
                .map(str::to_owned)
        })
        .ok_or(HutError::NoCompiler)?;
    let cxx = compiler_from_env("CXX").unwrap_or_else(|| infer_cxx(&cc));
    Ok((cc, cxx))
}

fn compiler_from_env(variable: &str) -> Option<String> {
    let command = std::env::var(variable).ok()?;
    let arguments = driver_arguments(&command);
    arguments
        .first()
        .filter(|program| command_exists(program))?;
    Some(command)
}

fn driver_arguments(command: &str) -> Vec<String> {
    if command_exists(command) {
        vec![command.to_owned()]
    } else {
        split_arguments(command)
    }
}

fn split_arguments(value: &str) -> Vec<String> {
    let mut chars = value.chars();
    let mut arguments = Vec::new();
    let mut word = None::<String>;
    let mut quote = None;
    while let Some(ch) = chars.next() {
        match (quote, ch) {
            (Some(active), ch) if ch == active => quote = None,
            (None, '\'' | '"') => {
                quote = Some(ch);
                word.get_or_insert_with(String::new);
            }
            (None, ch) if ch.is_ascii_whitespace() => arguments.extend(word.take()),
            (None | Some('"'), '\\') => {
                let next = chars.next().unwrap_or(ch);
                word.get_or_insert_with(String::new).push(next);
            }
            _ => word.get_or_insert_with(String::new).push(ch),
        }
    }
    arguments.extend(word);
    arguments
}

pub fn driver_command(driver: &str) -> Command {
    let arguments = driver_arguments(driver);
    let mut cmd = Command::new(arguments.first().map_or(driver, String::as_str));
    cmd.args(arguments.iter().skip(1));
    cmd
}

fn is_ftlc_driver(cmd: &str) -> bool {
    driver_arguments(cmd).iter().any(|arg| {
        !arg.starts_with('-')
            && Path::new(arg)
                .file_stem()
                .is_some_and(|name| name == "ftlc")
    })
}

pub(crate) fn detect_ar() -> &'static str {
    if command_exists("ar") || !command_exists("llvm-ar") {
        "ar"
    } else {
        "llvm-ar"
    }
}

fn command_exists(cmd: &str) -> bool {
    compiler_path(cmd).is_some()
}

fn compiler_path(cmd: &str) -> Option<PathBuf> {
    fn is_executable(path: &Path) -> bool {
        let Ok(metadata) = path.metadata() else {
            return false;
        };
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            if metadata.permissions().mode() & 0o111 == 0 {
                return false;
            }
        }
        metadata.is_file()
    }

    fn executable_path(path: PathBuf) -> Option<PathBuf> {
        if is_executable(&path) {
            return Some(path);
        }
        #[cfg(windows)]
        if path.extension().is_none() {
            let path = path.with_extension("exe");
            if is_executable(&path) {
                return Some(path);
            }
        }
        None
    }

    let path = Path::new(cmd);
    if path.components().count() > 1 || path.is_absolute() {
        return executable_path(path.to_path_buf());
    }
    std::env::split_paths(&std::env::var_os("PATH")?)
        .find_map(|dir| executable_path(dir.join(path)))
}

fn infer_cxx(cc: &str) -> String {
    let mut arguments = driver_arguments(cc);
    for argument in &mut arguments {
        if let Some(cxx) = cxx_driver(argument) {
            *argument = cxx;
            return if arguments.len() == 1 {
                arguments.pop().unwrap()
            } else {
                arguments
                    .iter()
                    .map(|arg| {
                        if arg.is_empty() {
                            r#""""#.to_owned()
                        } else {
                            escape_rsp_arg(arg)
                        }
                    })
                    .collect::<Vec<_>>()
                    .join(" ")
            };
        }
    }
    cc.to_owned()
}

fn cxx_driver(cc: &str) -> Option<String> {
    let path = Path::new(cc);
    let file = path.file_name()?.to_str()?;
    let (name, extension) = file
        .strip_suffix(".exe")
        .map_or((file, ""), |name| (name, ".exe"));
    let (name, version) = name
        .rsplit_once('-')
        .filter(|(_, suffix)| {
            suffix.starts_with(|ch: char| ch.is_ascii_digit())
                && suffix
                    .bytes()
                    .all(|byte| byte.is_ascii_digit() || byte == b'.')
        })
        .map_or((name, ""), |(base, _)| (base, &name[base.len()..]));
    let cxx = if let Some(prefix) = name.strip_suffix("gcc") {
        format!("{prefix}g++")
    } else if name == "cc" {
        "c++".to_owned()
    } else {
        let prefix = name.strip_suffix("clang")?;
        format!("{prefix}clang++")
    };
    Some(
        path.with_file_name(format!("{cxx}{version}{extension}"))
            .to_string_lossy()
            .into_owned(),
    )
}

fn is_c_file(path: &Path) -> bool {
    path.extension().is_some_and(|extension| extension == "c")
}

pub fn is_cpp_file(path: &Path) -> bool {
    matches!(
        path.extension().and_then(|e| e.to_str()),
        Some("cpp" | "cxx" | "cc" | "c++" | "C" | "c++m" | "cppm" | "CPP" | "CXX" | "CC")
    )
}

pub fn is_source_file(path: &Path) -> bool {
    is_c_file(path) || is_cpp_file(path)
}

fn collect_directory(dir: &Path, max_depth: usize) -> HutResult<Vec<PathBuf>> {
    WalkDir::new(dir)
        .max_depth(max_depth)
        .sort_by_file_name()
        .into_iter()
        .filter_map(|entry| match entry {
            Ok(entry) if is_source_file(entry.path()) && entry.path().is_file() => {
                Some(Ok(entry.into_path()))
            }
            Ok(_) => None,
            Err(error) => Some(Err(HutError::Build(format!(
                "Cannot scan sources: {error}"
            )))),
        })
        .collect()
}

/// Collect C and C++ source files for a single target.
pub fn collect_sources(config: &HutConfig, project_root: &Path) -> HutResult<Vec<PathBuf>> {
    let patterns = if config.build.sources.is_empty() {
        &config.package.sources
    } else {
        &config.build.sources
    };
    collect_source_patterns(project_root, patterns)
}

pub(crate) fn collect_source_patterns(
    project_root: &Path,
    patterns: &[String],
) -> HutResult<Vec<PathBuf>> {
    let mut files = Vec::new();
    if patterns.is_empty() {
        let src = project_root.join("src");
        if src.is_dir() {
            files = collect_directory(&src, usize::MAX)?;
        }
        if files.is_empty() {
            files = collect_directory(project_root, 1)?;
        }
    }

    for pattern in patterns {
        let path = project_root.join(pattern);
        if path.is_dir() {
            files.extend(collect_directory(&path, usize::MAX)?);
        } else if path.is_file() {
            if is_source_file(&path) {
                files.push(path);
            }
        } else if pattern.contains(['*', '?', '[']) {
            let glob_pattern = if Path::new(pattern).is_absolute() {
                pattern.clone()
            } else {
                format!(
                    "{}{sep}{pattern}",
                    glob::Pattern::escape(&project_root.to_string_lossy()),
                    sep = std::path::MAIN_SEPARATOR
                )
            };
            let options = glob::MatchOptions {
                require_literal_separator: true,
                ..glob::MatchOptions::new()
            };
            let matches = glob::glob_with(&glob_pattern, options).map_err(|error| {
                HutError::Build(format!("Invalid source glob {pattern:?}: {error}"))
            })?;
            for path in matches {
                let path = path.map_err(|error| {
                    HutError::Build(format!("Cannot expand source glob {pattern:?}: {error}"))
                })?;
                if path.is_dir() {
                    files.extend(collect_directory(&path, usize::MAX)?);
                } else if is_source_file(&path) && path.is_file() {
                    files.push(path);
                }
            }
        } else {
            return Err(HutError::Build(format!(
                "Source path {pattern:?} does not exist"
            )));
        }
    }

    let mut seen = HashSet::new();
    Ok(files
        .into_iter()
        .filter(|file| seen.insert(file.canonicalize().unwrap_or_else(|_| file.clone())))
        .collect())
}

pub fn project_includes(
    config: &HutConfig,
    deps: &[ResolvedDependency],
    project_root: &Path,
) -> Vec<PathBuf> {
    let explicit = config
        .build
        .include_dirs
        .iter()
        .chain(&config.package.includes)
        .map(|dir| project_root.join(dir));
    let defaults = ["include", "src"].map(|dir| project_root.join(dir));
    let dependencies = include::resolve_includes(deps, project_root);
    let mut seen = HashSet::new();
    explicit
        .chain(dependencies)
        .chain(defaults.into_iter().filter(|dir| dir.is_dir()))
        .filter(|dir| seen.insert(dir.clone()))
        .collect()
}

pub(crate) fn add_source_arg(cmd: &mut Command, source: &Path) {
    if matches!(
        source.extension().and_then(|ext| ext.to_str()),
        Some("CPP" | "CC" | "CXX")
    ) {
        cmd.args(["-x", "c++"]);
    }
    cmd.arg(source);
}

pub(crate) fn valid_target_name(name: &str) -> bool {
    !matches!(name, "" | "." | "..")
        && !name.contains(['/', '\\', '\0'])
        && !(cfg!(windows) && name.contains(':'))
}

fn output_name(name: &str, kind: BuildKind) -> HutResult<String> {
    if !valid_target_name(name) {
        return Err(HutError::Build(format!("Invalid target name {name:?}")));
    }
    Ok(match kind {
        BuildKind::Executable => name.to_owned(),
        BuildKind::StaticLib => format!("lib{name}.a"),
        BuildKind::SharedLib if cfg!(windows) => format!("{name}.dll"),
        BuildKind::SharedLib => format!("lib{name}{}", std::env::consts::DLL_SUFFIX),
    })
}

struct Object<'a> {
    source: &'a Path,
    path: PathBuf,
    driver: &'a str,
    flags: Vec<String>,
    expanded_flags: Vec<String>,
    signature: [u8; 32],
}

impl Object<'_> {
    fn compile(&self, project_root: &Path, executable: Option<&Path>) -> HutResult<()> {
        let stamp = self.path.with_extension("compile");
        let depfile = self.path.with_extension("d");
        cache::remove(&stamp)?;
        cache::remove(&depfile)?;
        cache::remove(&self.path)?;

        let relative = self
            .source
            .strip_prefix(project_root)
            .unwrap_or(self.source);
        println!(
            "{} {}",
            "   Compiling".bold().green(),
            relative.display().to_string().dimmed()
        );
        let mut cmd = driver_command(self.driver);
        if let Some(executable) = executable {
            println!(
                "{:>11} {}",
                "Linking",
                executable
                    .file_name()
                    .unwrap_or_default()
                    .to_string_lossy()
                    .dimmed()
            );
        } else {
            cmd.arg("-c");
        }
        add_source_arg(&mut cmd, self.source);
        cmd.arg("-o").arg(executable.unwrap_or(&self.path));
        push_flags(&mut cmd, &self.flags, &self.path.with_extension("rsp"))?;
        cmd.args(["-MD", "-MF"]).arg(&depfile);
        let started = SystemTime::now();
        let failure = format!("Compilation of {} failed", self.source.display());
        run_tool(
            &mut cmd,
            &failure,
            executable.is_some() && is_ftlc_driver(self.driver),
        )?;

        if let Some(signature) = cache::object_signature(self, project_root, started) {
            let mut file = File::create(stamp)?;
            file.write_all(&signature)?;
            file.set_modified(started)?;
        }
        Ok(())
    }
}

pub(crate) fn compile_environment() -> HutResult<impl serde::Serialize> {
    let root = std::env::current_dir()?;
    let includes = ["CPATH", "C_INCLUDE_PATH", "CPLUS_INCLUDE_PATH"].map(|variable| {
        std::env::var_os(variable).map(|paths| {
            std::env::split_paths(&paths)
                .map(|path| root.join(path).into_os_string().into_encoded_bytes())
                .collect::<Vec<_>>()
        })
    });
    let tools = cache::environment(&[
        "SOURCE_DATE_EPOCH",
        "SDKROOT",
        "MACOSX_DEPLOYMENT_TARGET",
        "GCC_EXEC_PREFIX",
        "COMPILER_PATH",
    ]);
    Ok((includes, tools))
}

fn build(
    config: &HutConfig,
    deps: &[ResolvedDependency],
    project_root: &Path,
    release: bool,
    output_path: &Path,
    cache_dir: &Path,
) -> HutResult<()> {
    fs::create_dir_all(cache_dir)?;
    let lock = File::options()
        .write(true)
        .create(true)
        .truncate(false)
        .open(cache_dir.join("lock"))?;
    lock.lock()?;

    let name = &config.package.name;
    let kind = config.build.kind;
    let sources = collect_sources(config, project_root)?;
    let Some(first_source) = sources.first() else {
        return Err(HutError::Build(
            "No C/C++ source files found. Check the configured sources or add files to src/."
                .to_string(),
        ));
    };
    let cxx_source = sources.iter().find(|source| is_cpp_file(source));
    let (cc, cxx) = compiler_drivers(&config.build.compiler)?;
    let link_driver = match kind {
        BuildKind::StaticLib => detect_ar(),
        _ if cxx_source.is_some() || deps.iter().any(|dep| dep.needs_cxx) => &cxx,
        _ => &cc,
    };
    let uses_ftlc = is_ftlc_driver(link_driver)
        || (is_ftlc_driver(&cc) && sources.iter().any(|source| is_c_file(source)))
        || (is_ftlc_driver(&cxx) && cxx_source.is_some());
    if kind == BuildKind::SharedLib && uses_ftlc {
        return Err(HutError::Build(format!(
            "FTLC cannot build shared libraries. Select GCC or Clang to build {name:?}."
        )));
    }

    let includes = project_includes(config, deps, project_root);
    let cc_state = cache::tool_state(&cc);
    let cxx_state = (cxx != cc).then(|| cache::tool_state(&cxx));
    let compile_env = compile_environment()?;
    let mut input_cache = cache::InputCache::default();
    let objects: Vec<Object<'_>> = sources
        .iter()
        .map(|source| {
            let (driver, state) = if is_cpp_file(source) {
                (&cxx, cxx_state.as_ref().unwrap_or(&cc_state))
            } else {
                (&cc, &cc_state)
            };
            let source_key = hex::encode(Sha256::digest(source.as_os_str().as_encoded_bytes()));
            let flags = flags::collect_flags(config, deps, name, &includes, source, release).cflags;
            let (expanded_flags, response_files) =
                cache::expand_response_files(&flags, project_root);
            let flags = hut_dependency_flags(flags, &expanded_flags);
            let signature = cache::signature((name, state, &flags, response_files, &compile_env))?;
            Ok(Object {
                source,
                path: cache_dir.join(format!("{source_key}.o")),
                driver,
                flags,
                expanded_flags,
                signature,
            })
        })
        .collect::<HutResult<_>>()?;

    let (link_flags, has_linker_flags) = if kind == BuildKind::StaticLib {
        (Vec::new(), false)
    } else {
        let flags = flags::collect_flags(
            config,
            deps,
            name,
            &includes,
            cxx_source.unwrap_or(first_source),
            release,
        );
        let (expanded_flags, _) = cache::expand_response_files(&flags.cflags, project_root);
        let has_linker_flags = !flags.ldflags.is_empty();
        let link_flags = hut_dependency_flags(flags.cflags, &expanded_flags)
            .into_iter()
            .chain(flags.ldflags)
            .collect();
        (link_flags, has_linker_flags)
    };
    let (expanded_flags, response_files) = cache::expand_response_files(&link_flags, project_root);
    let link_flags = driver_link_flags(link_flags, &expanded_flags);
    let (libraries, linker_responses) = cache::library_inputs(&expanded_flags, project_root);
    let link_env = cache::environment(&[
        "LIBRARY_PATH",
        "SDKROOT",
        "MACOSX_DEPLOYMENT_TARGET",
        "GCC_EXEC_PREFIX",
        "COMPILER_PATH",
    ]);
    let stamp = cache_dir.join("link");

    let single_step = kind == BuildKind::Executable
        && objects.len() == 1
        && deps.is_empty()
        && !has_linker_flags
        && libraries.is_empty()
        && link_driver == objects[0].driver
        && expanded_flags.iter().all(|flag| {
            !flag.starts_with("-l")
                && !flag.starts_with("-L")
                && !flag.starts_with("-gsplit-dwarf")
                && !flag.starts_with("-save-temps")
                && !flag.starts_with("-fprofile-")
                && !matches!(
                    flag.as_str(),
                    "--coverage" | "-ftest-coverage" | "-fprofile-arcs"
                )
        });
    if single_step {
        let object = &objects[0];
        let signature = cache::signature(("executable", object.signature, link_env))?;
        if cache::artifact_is_fresh(object, output_path, project_root, &mut input_cache)
            && cache::stamp_matches(
                &stamp,
                &cache::signature((signature, cache::file_state(output_path)))?,
            )
        {
            println!(
                "{} target(s) unchanged — nothing to do",
                "   Skipped".bold().dimmed()
            );
            return Ok(());
        }

        cache::remove(&stamp)?;
        let temp_dir = tempfile::tempdir_in(cache_dir)?;
        let temp_output = temp_dir.path().join(output_path.file_name().unwrap());
        object.compile(project_root, Some(&temp_output))?;
        fs::rename(temp_output, output_path)?;
        fs::write(
            &stamp,
            cache::signature((signature, cache::file_state(output_path)))?,
        )?;
        return Ok(());
    }

    let stale: Vec<_> = objects
        .iter()
        .filter(|object| !cache::object_is_fresh(object, project_root, &mut input_cache))
        .collect();
    let cached = objects.len() - stale.len();
    if cached > 0 {
        println!(
            "{} {cached} file(s) cached (unchanged)",
            "   Cached".bold().dimmed()
        );
    }
    stale
        .par_iter()
        .try_for_each(|object| object.compile(project_root, None))?;

    let object_paths = objects
        .iter()
        .map(|object| &object.path)
        .collect::<Vec<_>>();
    let link_inputs = object_paths
        .iter()
        .copied()
        .chain(libraries.iter())
        .map(|path| cache::file_state(path))
        .collect::<Vec<_>>();
    let signature = cache::signature((
        name,
        kind,
        cache::tool_state(link_driver),
        &link_flags,
        response_files,
        linker_responses,
        link_inputs,
        link_env,
    ))?;
    if stale.is_empty()
        && output_path.is_file()
        && cache::stamp_matches(
            &stamp,
            &cache::signature((signature, cache::file_state(output_path)))?,
        )
    {
        println!(
            "{} target(s) unchanged — nothing to do",
            "   Skipped".bold().dimmed()
        );
        return Ok(());
    }

    cache::remove(&stamp)?;
    let temp_dir = tempfile::tempdir_in(cache_dir)?;
    let temp_output = temp_dir.path().join(output_path.file_name().unwrap());
    let mut cmd = driver_command(link_driver);
    let operation = match kind {
        BuildKind::StaticLib => {
            cmd.arg("rcs").arg(&temp_output);
            "Archiving"
        }
        BuildKind::Executable | BuildKind::SharedLib => {
            cmd.arg("-o").arg(&temp_output);
            if kind == BuildKind::SharedLib {
                if cfg!(target_os = "macos") {
                    let install_name = format!(
                        "@rpath/{}",
                        output_path.file_name().unwrap().to_string_lossy()
                    );
                    cmd.args([
                        "-dynamiclib",
                        "-Xlinker",
                        "-install_name",
                        "-Xlinker",
                        &install_name,
                    ]);
                } else {
                    cmd.arg("-shared");
                }
            }
            "Linking"
        }
    };
    println!("{operation:>11} {}", name.dimmed());
    cmd.args(object_paths);
    push_flags(&mut cmd, &link_flags, &temp_dir.path().join("link.rsp"))?;
    run_tool(
        &mut cmd,
        &format!("{operation} {name:?} failed"),
        is_ftlc_driver(link_driver),
    )?;

    fs::rename(temp_output, output_path)?;
    fs::write(
        stamp,
        cache::signature((signature, cache::file_state(output_path)))?,
    )?;
    Ok(())
}

fn driver_link_flags(flags: Vec<String>, expanded: &[String]) -> Vec<String> {
    if !expanded
        .iter()
        .any(|flag| flag == "--script" || flag.starts_with("--script="))
    {
        return flags;
    }
    expanded
        .iter()
        .map(|flag| {
            if flag == "--script" {
                "-T".to_owned()
            } else if let Some(script) = flag.strip_prefix("--script=") {
                format!("-T{script}")
            } else {
                flag.clone()
            }
        })
        .collect()
}

fn run_tool(cmd: &mut Command, failure: &str, ftlc_link: bool) -> HutResult<()> {
    let output = cmd.output().map_err(|error| {
        HutError::Build(format!(
            "{failure}. Could not run {}: {error}",
            cmd.get_program().to_string_lossy()
        ))
    })?;
    if output.status.success() {
        io::stderr().write_all(&output.stderr)?;
        return Ok(());
    }
    let stderr = String::from_utf8_lossy(&output.stderr);
    let hint = if ftlc_link && stderr.contains("FTLC does not support shared libraries") {
        "\nBuild the library's sources into an FTLC static archive or select a native compiler such as GCC or Clang."
    } else if ftlc_link
        && (stderr.contains("not an object file produced by ftlc")
            || stderr.contains("does not link prebuilt"))
    {
        "\nRebuild these inputs with FTLC or select a native compiler such as GCC or Clang."
    } else {
        ""
    };
    Err(HutError::Build(format!("{failure}:\n{stderr}{hint}")))
}

fn dependency_option(flag: &str) -> bool {
    matches!(flag, "-M" | "-MM" | "-MD" | "-MMD" | "-MG" | "-MP")
        || ["-MF", "-MT", "-MQ"]
            .iter()
            .any(|option| flag.starts_with(option))
}

pub(crate) fn preprocess_flags(flags: &[String]) -> Vec<&str> {
    let mut arguments = flags.iter().map(String::as_str);
    let mut filtered = Vec::new();
    while let Some(flag) = arguments.next() {
        if matches!(flag, "-MF" | "-MT" | "-MQ") {
            arguments.next();
        } else if !dependency_option(flag) {
            filtered.push(flag);
        }
    }
    filtered
}

fn hut_dependency_flags(flags: Vec<String>, expanded: &[String]) -> Vec<String> {
    if expanded.iter().any(|flag| dependency_option(flag)) {
        preprocess_flags(expanded)
            .into_iter()
            .map(str::to_owned)
            .collect()
    } else {
        flags
    }
}

fn push_flags(cmd: &mut Command, flags: &[String], response_file: &Path) -> HutResult<()> {
    let length: usize = flags.iter().map(|flag| flag.len() + 1).sum();
    if length > 32 * 1024 {
        let content = flags
            .iter()
            .map(|flag| escape_rsp_arg(flag))
            .collect::<Vec<_>>()
            .join("\n");
        fs::write(response_file, content)?;
        cmd.arg(format!("@{}", response_file.display()));
    } else {
        cmd.args(flags);
    }
    Ok(())
}

fn escape_rsp_arg(arg: &str) -> String {
    if arg
        .bytes()
        .any(|byte| byte.is_ascii_whitespace() || b"\\\"'".contains(&byte))
    {
        format!("\"{}\"", arg.replace('\\', "\\\\").replace('"', "\\\""))
    } else {
        arg.to_owned()
    }
}

/// Build a single target at the current project root.
pub fn build_project(
    config: &HutConfig,
    deps: &[ResolvedDependency],
    release: bool,
) -> HutResult<()> {
    let project_root = std::env::current_dir()
        .map_err(|e| HutError::Build(format!("Cannot get current directory: {e}")))?;
    let artifact = output_name(&config.package.name, config.build.kind)?;
    let target_dir = project_root.join("target");
    let profile = if release { "release" } else { "debug" };
    let profile_color = if release {
        colored::Color::Yellow
    } else {
        colored::Color::BrightBlue
    };
    let output_dir = target_dir.join(profile);
    let output = output_dir.join(&artifact);
    let cache_dir = target_dir.join(".hut").join(profile).join(artifact);
    let started = Instant::now();
    println!(
        "{} [{profile}] {} v{}",
        "   Building".bold().cyan(),
        config.package.name.bold(),
        config.package.version.dimmed(),
        profile = profile.color(profile_color).bold()
    );

    fs::create_dir_all(output_dir)?;
    build(config, deps, &project_root, release, &output, &cache_dir)?;

    println!(
        "{} [{profile}] target(s) in {:.2}s",
        "    Finished".bold().green(),
        started.elapsed().as_secs_f64(),
        profile = profile.color(profile_color).bold()
    );
    let label = if config.build.kind == BuildKind::Executable {
        "Binary:"
    } else {
        "Library:"
    };
    println!(
        "  {} {}",
        label.dimmed(),
        output.display().to_string().bold()
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::{HutConfig, PackageMeta, WorkspaceConfig};
    use crate::package::BuildConfig;
    use std::collections::BTreeMap;
    use std::path::Path;
    use tempfile::TempDir;

    fn make_test_config(name: &str) -> HutConfig {
        HutConfig {
            package: PackageMeta {
                name: name.into(),
                version: "0.1.0".into(),
                description: None,
                authors: vec![],
                license: None,
                language: "c".into(),
                repository: None,
                homepage: None,
                sources: vec![],
                includes: vec!["include".into()],
            },
            dependencies: BTreeMap::new(),
            build_dependencies: BTreeMap::new(),
            test_dependencies: BTreeMap::new(),
            build: BuildConfig::default(),
            scripts: BTreeMap::new(),
            workspace: WorkspaceConfig::default(),
            libraries: Vec::new(),
            executables: Vec::new(),
            tests: Vec::new(),
        }
    }

    // -----------------------------------------------------------------------
    // is_source_file / is_c_file / is_cpp_file
    // -----------------------------------------------------------------------

    #[test]
    fn test_is_source_file_c() {
        assert!(is_source_file(Path::new("main.c")));
        assert!(is_source_file(Path::new("src/util.c")));
    }

    #[test]
    fn test_is_source_file_h_is_not_source() {
        // .h and .hpp are NOT source files (they're headers)
        assert!(!is_source_file(Path::new("header.h")));
        assert!(!is_source_file(Path::new("header.hpp")));
    }

    #[test]
    fn test_is_source_file_cpp_variants() {
        assert!(is_source_file(Path::new("main.cpp")));
        assert!(is_source_file(Path::new("main.cc")));
        assert!(is_source_file(Path::new("main.cxx")));
        assert!(is_source_file(Path::new("main.c++")));
    }

    #[test]
    fn test_is_c_file_only_matches_c() {
        assert!(is_c_file(Path::new("file.c")));
        assert!(!is_c_file(Path::new("file.h")));
        assert!(!is_c_file(Path::new("file.cpp")));
        assert!(!is_c_file(Path::new("file.cc")));
    }

    #[test]
    fn test_is_cpp_file_variants() {
        assert!(is_cpp_file(Path::new("file.cpp")));
        assert!(is_cpp_file(Path::new("file.cc")));
        assert!(is_cpp_file(Path::new("file.cxx")));
        assert!(is_cpp_file(Path::new("file.c++")));
        assert!(!is_cpp_file(Path::new("file.c")));
        assert!(!is_cpp_file(Path::new("file.h")));
    }

    // -----------------------------------------------------------------------
    // collect_sources
    // -----------------------------------------------------------------------

    #[test]
    fn test_collect_sources_empty_dir() {
        let tmp = TempDir::new().unwrap();
        // Create empty src/ directory
        std::fs::create_dir_all(tmp.path().join("src")).unwrap();
        let config = make_test_config("empty");
        let sources = collect_sources(&config, tmp.path()).unwrap();
        assert!(sources.is_empty());
    }

    #[test]
    fn test_collect_sources_single_c_file() {
        let tmp = TempDir::new().unwrap();
        let src_dir = tmp.path().join("src");
        std::fs::create_dir_all(&src_dir).unwrap();
        std::fs::write(src_dir.join("main.c"), "int main() { return 0; }").unwrap();

        let config = make_test_config("single");
        let sources = collect_sources(&config, tmp.path()).unwrap();
        assert_eq!(sources.len(), 1);
        assert!(sources[0].ends_with("main.c"));
    }

    #[test]
    fn test_collect_sources_mixed_c_and_cpp() {
        let tmp = TempDir::new().unwrap();
        let src_dir = tmp.path().join("src");
        std::fs::create_dir_all(&src_dir).unwrap();
        std::fs::write(src_dir.join("main.c"), "int main() { return 0; }").unwrap();
        std::fs::write(src_dir.join("util.cpp"), "int util() { return 0; }").unwrap();
        std::fs::write(src_dir.join("helper.h"), "// header").unwrap();

        let config = make_test_config("mixed");
        let sources = collect_sources(&config, tmp.path()).unwrap();
        assert_eq!(sources.len(), 2);
        let names: Vec<&str> = sources
            .iter()
            .map(|p| p.file_name().unwrap().to_str().unwrap())
            .collect();
        assert!(names.contains(&"main.c"));
        assert!(names.contains(&"util.cpp"));
    }

    #[test]
    fn test_collect_sources_nested_directories() {
        let tmp = TempDir::new().unwrap();
        let src_dir = tmp.path().join("src");
        std::fs::create_dir_all(src_dir.join("sub")).unwrap();
        std::fs::write(src_dir.join("main.c"), "int main() { return 0; }").unwrap();
        std::fs::write(src_dir.join("sub/deep.c"), "int deep() { return 0; }").unwrap();

        let config = make_test_config("nested");
        let sources = collect_sources(&config, tmp.path()).unwrap();
        assert_eq!(sources.len(), 2);
    }

    #[test]
    fn test_collect_sources_no_src_dir_falls_back_to_root() {
        let tmp = TempDir::new().unwrap();
        // No src/ directory — put file at project root
        std::fs::write(tmp.path().join("standalone.c"), "int main() { return 0; }").unwrap();

        let config = make_test_config("standalone");
        let sources = collect_sources(&config, tmp.path()).unwrap();
        assert_eq!(sources.len(), 1);
        assert!(sources[0].ends_with("standalone.c"));
    }

    // -----------------------------------------------------------------------
    // escape_rsp_arg
    // -----------------------------------------------------------------------

    #[test]
    fn test_escape_rsp_arg_plain() {
        assert_eq!(escape_rsp_arg("-O2"), "-O2");
        assert_eq!(escape_rsp_arg("-std=c17"), "-std=c17");
        assert_eq!(escape_rsp_arg("-DFOO=bar"), "-DFOO=bar");
    }

    #[test]
    fn test_escape_rsp_arg_with_spaces() {
        // Arguments containing spaces get quoted
        let escaped = escape_rsp_arg("-I/path with spaces/include");
        assert!(escaped.starts_with('"'));
        assert!(escaped.ends_with('"'));
    }

    #[test]
    fn test_escape_rsp_arg_with_quotes() {
        // Arguments with embedded quotes get escaped
        let escaped = escape_rsp_arg("-DFOO=\"bar\"");
        assert!(escaped.contains("\\\""));
    }

    #[test]
    fn test_escape_rsp_arg_empty() {
        assert_eq!(escape_rsp_arg(""), "");
    }

    // -----------------------------------------------------------------------
    // infer_cxx
    // -----------------------------------------------------------------------

    #[test]
    fn test_infer_cxx_gcc() {
        assert_eq!(infer_cxx("gcc"), "g++");
    }

    #[test]
    fn test_infer_cxx_clang() {
        assert_eq!(infer_cxx("clang"), "clang++");
    }

    #[test]
    fn test_infer_cxx_cc() {
        assert_eq!(infer_cxx("cc"), "c++");
    }

    #[test]
    fn test_infer_cxx_custom_suffix() {
        assert_eq!(infer_cxx("x86_64-linux-gnu-gcc"), "x86_64-linux-gnu-g++");
    }

    #[test]
    fn test_infer_cxx_custom_clang_suffix() {
        assert_eq!(
            infer_cxx("x86_64-linux-gnu-clang"),
            "x86_64-linux-gnu-clang++"
        );
    }

    #[test]
    fn test_infer_cxx_unknown() {
        // Unknown prefix is returned as-is
        assert_eq!(infer_cxx("zig-cc"), "zig-cc");
    }

    // -----------------------------------------------------------------------
    // command_exists
    // -----------------------------------------------------------------------

    #[test]
    fn test_command_exists_shell() {
        // 'sh' should exist on essentially all Unix systems
        let result = command_exists("sh");
        assert!(result, "expected 'sh' to exist on this system");
    }

    #[test]
    fn test_command_exists_nonexistent() {
        let result = command_exists("this_command_definitely_does_not_exist_xyzzy");
        assert!(!result);
    }

    // -----------------------------------------------------------------------
    // detect_ar
    // -----------------------------------------------------------------------

    #[test]
    fn test_detect_ar_returns_string() {
        let ar = detect_ar();
        assert!(!ar.is_empty());
        // Should be "ar" or "llvm-ar"
        assert!(
            ar == "ar" || ar == "llvm-ar",
            "Expected 'ar' or 'llvm-ar', got '{ar}'"
        );
    }

    // -----------------------------------------------------------------------
    // detect_compiler edge cases
    // -----------------------------------------------------------------------

    #[test]
    fn test_explicit_compiler_drivers() {
        for (cc, cxx) in [("gcc", "g++"), ("clang", "clang++"), ("ftlc", "ftlc")] {
            if command_exists(cc) {
                assert_eq!(
                    compiler_drivers(cc).unwrap(),
                    (cc.to_string(), cxx.to_string())
                );
            }
        }
    }

    // -----------------------------------------------------------------------
    // is_source_file edge cases
    // -----------------------------------------------------------------------

    #[test]
    fn test_is_source_file_cpp_edge_cases() {
        // .C (capital C) is a C++ source extension
        assert!(is_source_file(Path::new("main.C")));
        // .c++m and .cppm are C++ module extensions
        assert!(is_source_file(Path::new("module.cppm")));
        assert!(is_source_file(Path::new("module.c++m")));
        // Not source: object files, headers, etc
        assert!(!is_source_file(Path::new("file.o")));
        assert!(!is_source_file(Path::new("file.a")));
        assert!(!is_source_file(Path::new("file.h")));
        assert!(!is_source_file(Path::new("file.hpp")));
    }

    // -----------------------------------------------------------------------
    // escape_rsp_arg backslash edge case
    // -----------------------------------------------------------------------

    #[test]
    fn test_escape_rsp_arg_with_backslash() {
        // Arguments with backslashes get escaped+quoted
        let escaped = escape_rsp_arg(r"-DFOO=C:\path\to\something");
        assert!(escaped.contains('\\'));
    }
}

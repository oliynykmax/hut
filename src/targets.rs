use std::collections::{BTreeSet, HashSet};
use std::path::{Path, PathBuf};
use std::sync::LazyLock;

use regex::Regex;
use walkdir::WalkDir;

use crate::builder;
use crate::config::HutConfig;
use crate::error::{HutError, HutResult};
use crate::package::BuildKind;

const TEST_ARTIFACT_PREFIX: &str = ".hut-test-";

#[derive(Debug)]
pub struct ProjectTarget {
    pub name: String,
    pub kind: BuildKind,
    pub sources: Vec<String>,
}

impl ProjectTarget {
    pub fn config_for(&self, project: &HutConfig) -> HutConfig {
        let mut config = project.clone();
        config.package.name.clone_from(&self.name);
        config.build.kind = self.kind;
        config.build.sources.clone_from(&self.sources);
        config
    }

    fn artifact_name(&self) -> String {
        match self.kind {
            BuildKind::Executable => self.name.clone(),
            BuildKind::StaticLib => format!("lib{}.a", self.name),
            BuildKind::SharedLib if cfg!(windows) => format!("{}.dll", self.name),
            BuildKind::SharedLib => format!("lib{}{}", self.name, std::env::consts::DLL_SUFFIX),
        }
    }

    pub fn artifact_path(&self, root: &Path, release: bool) -> PathBuf {
        root.join("target")
            .join(if release { "release" } else { "debug" })
            .join(self.artifact_name())
    }
}

/// Normal build targets in build order, with libraries before executables.
pub fn project_targets(config: &HutConfig) -> HutResult<Vec<ProjectTarget>> {
    let targets = if config.libraries.is_empty() && config.executables.is_empty() {
        vec![ProjectTarget {
            name: config.package.name.clone(),
            kind: config.build.kind,
            sources: config.build.sources.clone(),
        }]
    } else {
        let mut targets = Vec::new();
        for lib in &config.libraries {
            let kind = match lib.lib_type.as_str() {
                "static" | "staticlib" | "library" => BuildKind::StaticLib,
                "shared" | "sharedlib" | "dylib" => BuildKind::SharedLib,
                other => {
                    return Err(HutError::Config(format!(
                        "Unknown library type '{other}' for '{}'. Use 'static' or 'shared'.",
                        lib.name
                    )));
                }
            };
            targets.push(ProjectTarget {
                name: lib.name.clone(),
                kind,
                sources: configured_sources(&lib.sources, config),
            });
        }
        targets.extend(config.executables.iter().map(|exe| ProjectTarget {
            name: exe.name.clone(),
            kind: BuildKind::Executable,
            sources: configured_sources(&exe.sources, config),
        }));
        targets
    };

    let mut artifacts = HashSet::new();
    for target in &targets {
        validate_name(&target.name)?;
        if !artifacts.insert(target.artifact_name()) {
            return Err(HutError::Config(format!(
                "Multiple targets produce '{}'.",
                target.artifact_name()
            )));
        }
    }
    Ok(targets)
}

fn configured_sources(sources: &[String], config: &HutConfig) -> Vec<String> {
    if sources.is_empty() {
        config.build.sources.clone()
    } else {
        sources.to_vec()
    }
}

fn validate_name(name: &str) -> HutResult<()> {
    if !builder::valid_target_name(name) {
        return Err(HutError::Config(format!("Invalid target name '{name}'.")));
    }
    Ok(())
}

pub struct TestCase {
    pub name: String,
    target: ProjectTarget,
}

impl TestCase {
    pub fn config_for(&self, project: &HutConfig) -> HutConfig {
        let mut config = self.target.config_for(project);
        config.package.sources.clear();
        if let Some(flags) = config.build.target_cflags.get(&self.name).cloned() {
            config
                .build
                .target_cflags
                .insert(self.target.name.clone(), flags);
        }
        if let Some(flags) = config.build.target_ldflags.get(&self.name).cloned() {
            config
                .build
                .target_ldflags
                .insert(self.target.name.clone(), flags);
        }
        config
    }

    pub fn binary_path(&self, root: &Path) -> PathBuf {
        self.target.artifact_path(root, false)
    }
}

/// Explicit test targets list all their sources. Discovered tests each define
/// an entry point and include support sources from the normal project targets.
pub fn test_targets(config: &HutConfig, root: &Path) -> HutResult<Vec<TestCase>> {
    let mut cases = Vec::new();
    if !config.tests.is_empty() {
        let mut names = HashSet::new();
        for test in &config.tests {
            if test.name.is_empty() {
                return Err(HutError::Config("Test name cannot be empty.".into()));
            }
            if !names.insert(&test.name) {
                return Err(HutError::Config(format!(
                    "Duplicate test target '{}'.",
                    test.name
                )));
            }
            if test.sources.is_empty() {
                return Err(HutError::Config(format!(
                    "Test target '{}' needs at least one source.",
                    test.name
                )));
            }
            cases.push((test.name.clone(), test.sources.clone()));
        }
    } else {
        let tests_dir = root.join("tests");
        if !tests_dir.try_exists()? {
            return Ok(Vec::new());
        }

        let mut files = Vec::new();
        for entry in WalkDir::new(&tests_dir).sort_by_file_name() {
            let entry =
                entry.map_err(|e| HutError::Build(format!("Cannot discover tests: {e}")))?;
            if entry.path().is_file() && builder::is_source_file(entry.path()) {
                files.push(entry.into_path());
            }
        }
        if files.is_empty() {
            return Ok(Vec::new());
        }

        let support = support_sources(config, root, &tests_dir)?;
        for file in files {
            let name = file
                .strip_prefix(root)
                .unwrap_or(&file)
                .display()
                .to_string();
            let mut sources = vec![literal_source(&file)?];
            sources.extend(support.iter().cloned());
            cases.push((name, sources));
        }
    }

    let mut artifacts = (0..)
        .map(|index| format!("{TEST_ARTIFACT_PREFIX}{index}"))
        .filter(|name| {
            &config.package.name != name && !config.executables.iter().any(|exe| &exe.name == name)
        });
    Ok(cases
        .into_iter()
        .map(|(name, sources)| TestCase {
            name,
            target: ProjectTarget {
                name: artifacts.next().unwrap(),
                kind: BuildKind::Executable,
                sources,
            },
        })
        .collect())
}

fn support_sources(config: &HutConfig, root: &Path, tests_dir: &Path) -> HutResult<Vec<String>> {
    let mut support = BTreeSet::new();
    let (cc, cxx) = builder::compiler_drivers(&config.build.compiler)?;
    let mut includes = builder::project_includes(config, &[], root);
    let namespace = root.join(".hut/include");
    if namespace.is_dir() {
        includes.push(namespace);
    }
    for target in project_targets(config)? {
        let target_config = target.config_for(config);
        for source in builder::collect_sources(&target_config, root)? {
            if source.starts_with(tests_dir) || support.contains(&source) {
                continue;
            }
            let driver = if builder::is_cpp_file(&source) {
                &cxx
            } else {
                &cc
            };
            let flags = crate::flags::collect_flags(
                &target_config,
                &[],
                &target.name,
                &includes,
                &source,
                false,
            );
            if !preprocessed_main(&source, root, driver, &flags.cflags)? {
                support.insert(source);
            }
        }
    }
    support.iter().map(|file| literal_source(file)).collect()
}

fn literal_source(path: &Path) -> HutResult<String> {
    path.to_str()
        .map(glob::Pattern::escape)
        .ok_or_else(|| HutError::Build(format!("Source path is not UTF-8: {}", path.display())))
}

pub fn source_defines_main(path: &Path) -> HutResult<bool> {
    let root = std::env::current_dir()?;
    if let Ok((cc, cxx)) = builder::compiler_drivers("auto") {
        let driver = if builder::is_cpp_file(path) {
            &cxx
        } else {
            &cc
        };
        return preprocessed_main(path, &root, driver, &[]);
    }
    Ok(contains_main(&std::fs::read(path)?))
}

fn preprocessed_main(path: &Path, root: &Path, driver: &str, flags: &[String]) -> HutResult<bool> {
    let mut cmd = builder::driver_command(driver);
    cmd.current_dir(root)
        .args(builder::preprocess_flags(flags))
        .args(["-E", "-o", "-"]);
    builder::add_source_arg(&mut cmd, path);
    if let Ok(output) = cmd.output() {
        if output.status.success() {
            return Ok(contains_main(&output.stdout));
        }
        if contains_main(&output.stdout) {
            return Ok(true);
        }
    }

    // Init and test discovery can run before dependency headers are available.
    Ok(contains_main(&std::fs::read(path)?))
}

fn contains_main(contents: &[u8]) -> bool {
    static NON_CODE: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r#"(?s)/\*.*?\*/|//[^\n]*|"(?:(?:\\.)|[^"\\])*"|'(?:(?:\\.)|[^'\\])*'"#).unwrap()
    });
    static MAIN: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"\bmain\s*\([^;{}]*\)\s*(?:noexcept(?:\s*\([^;{}]*\))?\s*)?(?:->\s*int\s*)?\{")
            .unwrap()
    });
    let source = String::from_utf8_lossy(contents);
    MAIN.is_match(&NON_CODE.replace_all(&source, " "))
}

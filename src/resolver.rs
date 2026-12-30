use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use semver::{Version, VersionReq};
use sha2::{Digest, Sha256};

use crate::config::HutConfig;
use crate::error::{HutError, HutResult};
use crate::fetcher::{self, GitRevision, RemoteRefs, strip_tag_prefix};
use crate::index::{PackageEntry, PackagesIndex};
use crate::lockfile::{CURRENT_LOCK_VERSION, LockedPackage, Lockfile};
use crate::package::{BuildKind, Package, ResolvedDependency};

pub fn resolve_dependencies(
    config: &HutConfig,
    lockfile: &Lockfile,
    index: &PackagesIndex,
    cache_dir: &Path,
) -> HutResult<Vec<ResolvedDependency>> {
    resolve_and_lock_dependencies(config, lockfile, index, cache_dir).map(|(resolved, _)| resolved)
}

pub fn resolve_and_lock_dependencies(
    config: &HutConfig,
    lockfile: &Lockfile,
    index: &PackagesIndex,
    cache_dir: &Path,
) -> HutResult<(Vec<ResolvedDependency>, Lockfile)> {
    let mut resolver = Resolver {
        lockfile,
        index,
        cache_dir,
        refs: BTreeMap::new(),
        unlocked: None,
    };
    let mut selected = resolver.select_graph(config)?;

    let linked = selected
        .values()
        .filter(|selection| selection.pin.is_link())
        .map(|selection| selection.pin.name.as_str());
    let preserved = lockfile.git_pins_reachable_from(linked);

    let mut lock = Lockfile::new();
    let mut includes = BTreeMap::new();
    let mut dependencies = Vec::new();
    while !selected.is_empty() {
        let next = selected
            .iter()
            .find(|(_, package)| {
                package
                    .pin
                    .dependencies
                    .keys()
                    .all(|dep| includes.contains_key(dep))
            })
            .map(|(name, _)| name.clone())
            .ok_or_else(|| {
                HutError::Resolution(format!(
                    "Dependency cycle among {}",
                    selected.keys().cloned().collect::<Vec<_>>().join(", ")
                ))
            })?;
        let selection = selected.remove(&next).unwrap();
        if !selection.pin.is_link() {
            lock.insert(selection.pin.clone());
        }
        let built = selection.build(cache_dir, &config.build.compiler, &includes)?;
        includes.insert(next, built.include_paths.clone());
        dependencies.push(built);
    }
    // Keep the Git graph available after unlink, even if the local graph needs other versions.
    for mut pin in preserved.into_values() {
        if lockfile.version < CURRENT_LOCK_VERSION {
            let (revision, _, integrity) =
                fetcher::fetch_locked_revision(cache_dir, &pin, lockfile.version)?;
            pin.source = revision.commit;
            pin.integrity = integrity;
        }
        lock.insert(pin);
    }
    // Static linkers search an archive for symbols referenced by earlier inputs.
    dependencies.reverse();
    Ok((dependencies, lock))
}

#[derive(Clone)]
struct Requirement {
    parent: String,
    raw: String,
    semver: Option<VersionReq>,
}

type Requirements = BTreeMap<String, Vec<Requirement>>;

fn add_requirements<'a>(
    requirements: &mut Requirements,
    parent: &str,
    dependencies: impl Iterator<Item = (&'a String, &'a String)>,
) -> HutResult<()> {
    for (name, raw) in dependencies {
        let semver = match raw.trim() {
            "" | "*" | "latest" | "x" => None,
            constraint => Some(VersionReq::parse(constraint).map_err(|e| {
                HutError::Config(format!(
                    "Dependency {name} in {parent} has invalid version constraint {raw:?}: {e}"
                ))
            })?),
        };
        requirements
            .entry(name.clone())
            .or_default()
            .push(Requirement {
                parent: parent.to_owned(),
                raw: raw.clone(),
                semver,
            });
    }
    Ok(())
}

fn matches_requirements(version: &str, requirements: &[Requirement]) -> bool {
    let version = Version::parse(&strip_tag_prefix(version)).ok();
    requirements
        .iter()
        .filter_map(|requirement| requirement.semver.as_ref())
        .all(|req| version.as_ref().is_some_and(|version| req.matches(version)))
}

fn describe_requirements(requirements: &[Requirement]) -> String {
    requirements
        .iter()
        .map(|req| format!("{:?} from {}", req.raw, req.parent))
        .collect::<Vec<_>>()
        .join(", ")
}

fn semver_requirements(requirements: &[Requirement]) -> Vec<VersionReq> {
    requirements
        .iter()
        .filter_map(|req| req.semver.clone())
        .collect()
}

enum SelectionError {
    Conflict(HutError),
    Fatal(HutError),
}

impl From<HutError> for SelectionError {
    fn from(error: HutError) -> Self {
        Self::Fatal(error)
    }
}

impl From<SelectionError> for HutError {
    fn from(error: SelectionError) -> Self {
        match error {
            SelectionError::Conflict(error) | SelectionError::Fatal(error) => error,
        }
    }
}

struct Resolver<'a> {
    lockfile: &'a Lockfile,
    index: &'a PackagesIndex,
    cache_dir: &'a Path,
    refs: BTreeMap<String, RemoteRefs>,
    unlocked: Option<&'a str>,
}

impl Resolver<'_> {
    fn select_graph(
        &mut self,
        config: &HutConfig,
    ) -> Result<BTreeMap<String, Selection>, SelectionError> {
        let mut requirements = Requirements::new();
        add_requirements(
            &mut requirements,
            &config.package.name,
            config
                .dependencies
                .iter()
                .chain(&config.build_dependencies)
                .chain(&config.test_dependencies),
        )?;
        let mut selected = BTreeMap::new();
        self.select(requirements, &mut selected)?;
        Ok(selected)
    }

    fn select(
        &mut self,
        requirements: Requirements,
        selected: &mut BTreeMap<String, Selection>,
    ) -> Result<(), SelectionError> {
        for (name, selection) in selected.iter() {
            if !matches_requirements(&selection.pin.version, &requirements[name]) {
                return Err(SelectionError::Conflict(HutError::VersionNotFound(
                    name.clone(),
                    describe_requirements(&requirements[name]),
                )));
            }
        }
        let Some((name, constraints)) = requirements
            .iter()
            .find(|(name, _)| !selected.contains_key(*name))
        else {
            return Ok(());
        };

        if let Some(path) = fetcher::linked_package_path(self.cache_dir, name)? {
            let config = HutConfig::load(&path.join("hut.toml"))?;
            if config.package.name != *name {
                return Err(HutError::Config(format!(
                    "Linked package {name} at {} declares package {}",
                    path.display(),
                    config.package.name
                ))
                .into());
            }
            let pin = LockedPackage {
                name: name.clone(),
                version: config.package.version.clone(),
                source: "link".into(),
                integrity: String::new(),
                resolved: path.display().to_string(),
                dependencies: BTreeMap::new(),
            };
            let package = fetcher::manifest_package(config, Some(pin.resolved.clone()));
            return self.try_candidate(
                requirements.clone(),
                selected,
                Selection::new(pin, path, package, None),
            );
        }

        let entry = self.index.find(name);
        let mut first_conflict = None;
        let mut attempted = None;
        if let Some(pin) = self.lockfile.get(name).filter(|pin| {
            self.unlocked != Some(name.as_str())
                && !pin.is_link()
                && matches_requirements(&pin.version, constraints)
        }) {
            let (revision, path, integrity) =
                fetcher::fetch_locked_revision(self.cache_dir, pin, self.lockfile.version)?;
            if entry.is_some() || path.join("hut.toml").is_file() {
                let candidate =
                    Selection::git(name, &pin.resolved, &revision, path, integrity, entry)?;
                match self.try_candidate(requirements.clone(), selected, candidate) {
                    Ok(()) => return Ok(()),
                    Err(SelectionError::Conflict(e)) => first_conflict = Some(e),
                    Err(e) => return Err(e),
                }
                attempted = Some((pin.resolved.as_str(), revision));
            }
        }

        let Some(entry) = entry else {
            return Err(SelectionError::Conflict(
                first_conflict.unwrap_or_else(|| HutError::PackageNotFound(name.clone())),
            ));
        };
        let repo = self.index.repo_url(name)?;
        if !self.refs.contains_key(&repo) {
            self.refs.insert(repo.clone(), RemoteRefs::load(&repo)?);
        }
        let versions = self.refs[&repo].candidates(&semver_requirements(constraints));
        for revision in versions {
            if attempted.as_ref().is_some_and(|(source, tried)| {
                *source == repo
                    && tried.version == revision.version
                    && tried.commit == revision.commit
            }) {
                continue;
            }
            let (path, integrity) =
                fetcher::fetch_revision(self.cache_dir, name, &repo, &revision, None)?;
            let candidate = Selection::git(name, &repo, &revision, path, integrity, Some(entry))?;
            match self.try_candidate(requirements.clone(), selected, candidate) {
                Ok(()) => return Ok(()),
                Err(SelectionError::Conflict(e)) => {
                    first_conflict.get_or_insert(e);
                }
                Err(e) => return Err(e),
            }
        }

        Err(SelectionError::Conflict(first_conflict.unwrap_or_else(
            || HutError::VersionNotFound(name.clone(), describe_requirements(constraints)),
        )))
    }

    fn try_candidate(
        &mut self,
        mut requirements: Requirements,
        selected: &mut BTreeMap<String, Selection>,
        selection: Selection,
    ) -> Result<(), SelectionError> {
        let name = selection.pin.name.clone();
        let package = &selection.package;
        add_requirements(
            &mut requirements,
            &name,
            package
                .dependencies
                .iter()
                .chain(&package.build_dependencies),
        )?;

        let mut pending = selection.pin.dependencies.keys().collect::<Vec<_>>();
        let mut visited = BTreeSet::new();
        while let Some(dependency) = pending.pop() {
            if dependency == &name {
                return Err(SelectionError::Conflict(HutError::Resolution(format!(
                    "Dependency cycle involving {name}"
                ))));
            }
            if visited.insert(dependency)
                && let Some(previous) = selected.get(dependency)
            {
                pending.extend(previous.pin.dependencies.keys());
            }
        }

        selected.insert(name.clone(), selection);
        let result = self.select(requirements, selected);
        if result.is_err() {
            selected.remove(&name);
        }
        result
    }
}

struct Selection {
    pin: LockedPackage,
    path: PathBuf,
    package: Package,
    recipe: Option<PackageEntry>,
}

impl Selection {
    fn new(
        mut pin: LockedPackage,
        path: PathBuf,
        package: Package,
        recipe: Option<PackageEntry>,
    ) -> Self {
        pin.dependencies = package
            .dependencies
            .iter()
            .chain(&package.build_dependencies)
            .map(|(name, requirement)| (name.clone(), requirement.clone()))
            .collect();
        Self {
            pin,
            path,
            package,
            recipe,
        }
    }

    fn git(
        name: &str,
        repo: &str,
        revision: &GitRevision,
        path: PathBuf,
        integrity: String,
        entry: Option<&PackageEntry>,
    ) -> HutResult<Self> {
        let manifest = path.join("hut.toml");
        let config = if manifest.is_file() {
            HutConfig::load(&manifest)?
        } else {
            let mut config = HutConfig::default_template(name);
            config.package.version = revision.version.clone();
            let entry = entry.ok_or_else(|| HutError::PackageNotFound(name.to_owned()))?;
            config.package.includes = entry.includes.clone();
            config.package.description = Some(entry.description.clone());
            config
        };
        let package = fetcher::manifest_package(config, Some(repo.to_owned()));
        let pin = LockedPackage {
            name: name.to_owned(),
            version: revision.version.clone(),
            source: revision.commit.clone(),
            integrity,
            resolved: repo.to_owned(),
            dependencies: BTreeMap::new(),
        };
        Ok(Self::new(pin, path, package, entry.cloned()))
    }

    fn configured_includes(&self) -> impl Iterator<Item = &String> {
        self.recipe
            .iter()
            .flat_map(|entry| &entry.includes)
            .chain(&self.package.includes)
            .chain(&self.package.build.include_dirs)
    }

    fn include_paths(&self) -> Vec<PathBuf> {
        let mut includes: Vec<_> = self
            .configured_includes()
            .map(|include| self.path.join(include))
            .filter(|path| path.is_dir())
            .collect::<BTreeSet<_>>()
            .into_iter()
            .collect();
        if includes.is_empty() {
            includes.push(self.path.clone());
        }
        includes
    }

    fn build(
        self,
        cache: &Path,
        preference: &str,
        includes_by_name: &BTreeMap<String, Vec<PathBuf>>,
    ) -> HutResult<ResolvedDependency> {
        let mut include_paths = self.include_paths();
        let mut seen: BTreeSet<_> = include_paths.iter().cloned().collect();
        for dependency in self.pin.dependencies.keys() {
            for path in &includes_by_name[dependency] {
                if seen.insert(path.clone()) {
                    include_paths.push(path.clone());
                }
            }
        }
        let mut cflags = self
            .recipe
            .iter()
            .flat_map(|entry| entry.cflags.iter().cloned())
            .collect::<Vec<_>>();
        let mut ldflags = self
            .recipe
            .iter()
            .flat_map(|entry| entry.ldflags.iter().cloned())
            .collect::<Vec<_>>();
        let mut libs = self
            .recipe
            .iter()
            .flat_map(|entry| entry.libs.iter().cloned())
            .collect::<Vec<_>>();
        let mut defines = self
            .recipe
            .iter()
            .flat_map(|entry| entry.defines.iter().cloned())
            .collect::<Vec<_>>();
        let is_link = self.pin.is_link();
        if is_link || !self.package.build.sources.is_empty() || !self.package.libraries.is_empty() {
            cflags.extend(self.package.build.extra_cflags.iter().cloned());
            ldflags.extend(self.package.build.extra_ldflags.iter().cloned());
            defines.extend(self.package.build.defines.iter().map(|(name, value)| {
                if value.is_empty() {
                    name.clone()
                } else {
                    format!("{name}={value}")
                }
            }));
        }
        let script = self
            .recipe
            .as_ref()
            .map(|recipe| recipe.build.as_str())
            .filter(|script| !script.is_empty())
            .or_else(|| {
                if is_link {
                    self.package.scripts.get("build").map(String::as_str)
                } else {
                    None
                }
            });
        let mut libraries = Vec::new();
        if script.is_none() {
            for (library, patterns) in self.libraries() {
                let sources = fetcher::expand_sources(&library, &self.path, &patterns)?;
                libraries.push((library, sources));
            }
        }
        let needs_cxx = libraries.iter().any(|(_, sources)| {
            sources
                .iter()
                .any(|source| crate::builder::is_cpp_file(source))
        });
        let mut library_paths = Vec::new();
        if script.is_some() || !libraries.is_empty() {
            let (cc, cxx) = crate::builder::compiler_drivers(preference)?;
            let build = self
                .path
                .join("hut.toml")
                .is_file()
                .then_some(&self.package.build);
            let compiler = fetcher::ArchiveCompiler {
                includes: &include_paths,
                defines: &defines,
                cflags: &cflags,
                drivers: (&cc, &cxx),
                build,
            };
            let environment_headers =
                compiler.environment_headers(libraries.iter().flat_map(|(_, sources)| sources))?;
            let source_integrity = if is_link {
                fetcher::hash_directory(&self.path)?
            } else {
                self.pin.integrity.clone()
            };
            let include_integrities = include_paths
                .iter()
                .map(|path| fetcher::hash_directory(path).map(|integrity| (path, integrity)))
                .collect::<HutResult<Vec<_>>>()?;
            let build_key = serde_json::to_vec(&(
                &self.pin.resolved,
                &self.pin.source,
                source_integrity,
                (
                    crate::builder::tool_state(&cc),
                    crate::builder::tool_state(&cxx),
                    crate::builder::tool_state(crate::builder::detect_ar()),
                ),
                crate::builder::compile_environment()?,
                environment_headers,
                script,
                &libraries,
                build.map(|build| (build.standard_flag(false), build.standard_flag(true))),
                &cflags,
                &defines,
                include_integrities,
            ))?;
            let build_cache = fetcher::package_cache_dir(cache, &self.pin.name)?.join("builds");
            let path = build_cache.join(hex::encode(Sha256::digest(build_key)));
            if !path.is_dir() {
                std::fs::create_dir_all(&build_cache)?;
                let stage = tempfile::tempdir_in(&build_cache)?;
                if let Some(script) = script {
                    fetcher::copy_source(&self.path, stage.path())?;
                    fetcher::run_build_script(
                        &self.pin.name,
                        stage.path(),
                        script,
                        Some((&cc, &cxx)),
                    )?;
                } else {
                    for (library, sources) in &libraries {
                        compiler.compile(&self.archive_name(library), sources, stage.path())?;
                    }
                }
                if let Err(e) = std::fs::rename(stage.path(), &path) {
                    if !path.is_dir() {
                        return Err(e.into());
                    }
                }
            } else {
                eprintln!("{:>12} {} archive", "Cached", self.pin.name);
            }

            library_paths = fetcher::scan_lib_dirs(&path)?;
            if script.is_some() {
                include_paths.extend(
                    self.configured_includes()
                        .map(|include| path.join(include))
                        .filter(|path| path.is_dir()),
                );
                if libs.is_empty() {
                    libs.extend(
                        self.package
                            .libraries
                            .iter()
                            .map(|library| library.name.clone()),
                    );
                }
                if libs.is_empty() {
                    for directory in &library_paths {
                        for file in std::fs::read_dir(directory)? {
                            let name = file?.file_name();
                            if let Some(name) = name
                                .to_str()
                                .and_then(|name| name.strip_prefix("lib")?.strip_suffix(".a"))
                            {
                                libs.push(name.to_owned());
                            }
                        }
                    }
                    libs.sort();
                    libs.dedup();
                }
            } else if libs.is_empty() {
                libs.extend(libraries.iter().map(|(name, _)| self.archive_name(name)));
            } else {
                for lib in &mut libs {
                    if libraries.iter().any(|(name, _)| name == lib) {
                        *lib = self.archive_name(lib);
                    }
                }
            }
        } else if !libs.is_empty() && !is_link {
            let build_path = self.path.join("build");
            library_paths.push(if build_path.is_dir() {
                build_path
            } else {
                self.path.clone()
            });
        }

        Ok(ResolvedDependency {
            name: self.pin.name,
            version: self.pin.version,
            path: self.path,
            package: self.package,
            include_paths,
            library_paths,
            needs_cxx,
            link_libraries: libs,
            cflags,
            ldflags,
        })
    }

    fn libraries(&self) -> Vec<(String, Vec<String>)> {
        if let Some(recipe) = self
            .recipe
            .as_ref()
            .filter(|recipe| !recipe.sources.is_empty())
        {
            return vec![(self.library_name(), recipe.sources.clone())];
        }
        if !self.package.libraries.is_empty() {
            return self
                .package
                .libraries
                .iter()
                .map(|library| (library.name.clone(), self.source_patterns(&library.sources)))
                .collect();
        }
        if !self.package.build.sources.is_empty()
            || matches!(
                self.package.build.kind,
                BuildKind::StaticLib | BuildKind::SharedLib
            )
            || (self.pin.is_link() && !self.package.sources.is_empty())
        {
            return vec![(self.library_name(), self.source_patterns(&[]))];
        }
        Vec::new()
    }

    fn source_patterns(&self, explicit: &[String]) -> Vec<String> {
        for sources in [explicit, &self.package.build.sources, &self.package.sources] {
            if !sources.is_empty() {
                return sources.to_vec();
            }
        }
        Vec::new()
    }

    fn library_name(&self) -> String {
        self.pin
            .name
            .rsplit('/')
            .next()
            .unwrap_or(&self.pin.name)
            .to_owned()
    }

    fn archive_name(&self, library: &str) -> String {
        if self.pin.name.contains('/') {
            let scope = hex::encode(self.pin.name.as_bytes());
            format!("{library}-{scope}")
        } else {
            library.to_owned()
        }
    }
}

pub struct DependencyUpdate {
    pub name: String,
    pub current: Option<String>,
    pub available: String,
    pub revision_changed: bool,
}

pub fn outdated_dependencies(
    config: &HutConfig,
    lock: &Lockfile,
    index: &PackagesIndex,
    cache: &Path,
) -> HutResult<Vec<DependencyUpdate>> {
    let direct = config
        .dependencies
        .keys()
        .chain(config.build_dependencies.keys())
        .chain(config.test_dependencies.keys())
        .map(String::as_str)
        .collect::<BTreeSet<_>>();
    let mut resolver = Resolver {
        lockfile: lock,
        index,
        cache_dir: cache,
        refs: BTreeMap::new(),
        unlocked: None,
    };
    let mut updates = Vec::new();
    for name in direct {
        if fetcher::linked_package_path(cache, name)?.is_some() {
            continue;
        }
        let current = lock.get(name).filter(|pin| !pin.is_link());
        if current.is_some() && index.find(name).is_none() {
            continue;
        }
        resolver.unlocked = Some(name);
        let selected = match resolver.select_graph(config) {
            Ok(selected) => selected,
            Err(SelectionError::Conflict(_)) if current.is_some() => continue,
            Err(error) => return Err(error.into()),
        };
        let available = &selected[name].pin;
        let revision_changed = current.is_some_and(|pin| {
            lock.version >= 2 && pin.version == available.version && pin.source != available.source
        });
        let newer = current.is_none_or(|pin| {
            let current = Version::parse(&strip_tag_prefix(&pin.version)).ok();
            let upstream = Version::parse(&strip_tag_prefix(&available.version)).ok();
            upstream > current
        });
        if newer || revision_changed {
            updates.push(DependencyUpdate {
                name: name.to_owned(),
                current: current.map(|pin| pin.version.clone()),
                available: available.version.clone(),
                revision_changed,
            });
        }
    }
    Ok(updates)
}

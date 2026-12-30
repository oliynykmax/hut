use std::collections::{BTreeMap, BTreeSet};
use std::path::{Component, Path, PathBuf};
use std::process::Command;

use colored::Colorize;
use semver::{Version, VersionReq};
use sha2::{Digest, Sha256};
use walkdir::WalkDir;

use crate::config::HutConfig;
use crate::error::{HutError, HutResult};
use crate::lockfile::LockedPackage;
use crate::package::{BuildConfig, Package};

pub fn default_cache_dir() -> PathBuf {
    dirs::cache_dir()
        .unwrap_or_else(|| PathBuf::from(".hut"))
        .join("hut")
        .join("cache")
}

pub fn get_default_cache_dir() -> PathBuf {
    default_cache_dir()
}

pub fn cache_size_human(path: &Path) -> HutResult<String> {
    let output = Command::new("du").arg("-sh").arg(path).output()?;
    if output.status.success() {
        let s = String::from_utf8_lossy(&output.stdout);
        Ok(s.split_whitespace().next().unwrap_or("?").to_owned())
    } else {
        Ok("?".to_owned())
    }
}

pub fn package_cache_dir(cache_dir: &Path, name: &str) -> HutResult<PathBuf> {
    let path = Path::new(name);
    if name.is_empty()
        || name.split('/').any(|part| matches!(part, "" | "." | ".."))
        || !path
            .components()
            .all(|part| matches!(part, Component::Normal(_)))
    {
        return Err(HutError::Config(format!("Invalid package name {name:?}")));
    }
    Ok(cache_dir.join(path))
}

pub fn cached_packages(cache: &Path) -> HutResult<BTreeMap<String, BTreeSet<String>>> {
    let mut packages: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    if !cache.try_exists()? {
        return Ok(packages);
    }
    let mut entries = WalkDir::new(cache).min_depth(2).into_iter();
    while let Some(entry) = entries.next() {
        let entry = entry.map_err(|error| HutError::Other(error.to_string()))?;
        let path = entry.path();
        let name = path
            .parent()
            .expect("cache subdirectory")
            .strip_prefix(cache)
            .expect("path beneath cache")
            .to_string_lossy();
        if entry.file_name() == "linked" {
            let version = linked_package_path(cache, &name)
                .ok()
                .flatten()
                .and_then(|path| HutConfig::load(&path.join("hut.toml")).ok())
                .map(|config| format!("linked {}", config.package.version))
                .unwrap_or_else(|| "broken link".to_owned());
            packages
                .entry(name.into_owned())
                .or_default()
                .insert(version);
        } else if entry.file_name() == "git" && entry.file_type().is_dir() {
            for checkout in WalkDir::new(path).min_depth(2).max_depth(2) {
                let checkout = checkout.map_err(|error| HutError::Other(error.to_string()))?;
                let commit = checkout.file_name().to_string_lossy();
                if !is_git_id(&commit) {
                    continue;
                }
                let metadata = checkout.path().join(".git");
                if !metadata.join("hut-checksum").is_file() {
                    continue;
                }
                let version = match std::fs::read_to_string(metadata.join("hut-version")) {
                    Ok(version) if version == "HEAD" => format!("HEAD@{}", &commit[..12]),
                    Ok(version) => version,
                    Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                        commit[..12].to_string()
                    }
                    Err(error) => return Err(error.into()),
                };
                packages
                    .entry(name.to_string())
                    .or_default()
                    .insert(version);
            }
        } else if entry.file_name() != "builds" {
            continue;
        }
        if entry.file_type().is_dir() {
            entries.skip_current_dir();
        }
    }
    Ok(packages)
}

pub fn linked_package_path(cache_dir: &Path, name: &str) -> HutResult<Option<PathBuf>> {
    let path = package_cache_dir(cache_dir, name)?.join("linked");
    match std::fs::symlink_metadata(&path) {
        Ok(_) => {}
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e.into()),
    }

    #[cfg(not(unix))]
    let path = if path.is_file() {
        PathBuf::from(std::fs::read_to_string(path)?)
    } else {
        path
    };

    let target = std::fs::canonicalize(&path).map_err(|e| {
        HutError::Config(format!(
            "Cannot open linked package {name} at {}: {e}",
            path.display()
        ))
    })?;
    Ok(Some(target))
}

fn status(label: &str, msg: &str) {
    eprintln!("{:>12} {}", label.bold(), msg);
}

fn git(dir: Option<&Path>, args: &[&str]) -> HutResult<String> {
    let mut cmd = Command::new("git");
    if let Some(dir) = dir {
        cmd.current_dir(dir);
    }
    let output = cmd
        .args(["-c", "core.autocrlf=false"])
        .args(args)
        .output()?;
    if !output.status.success() {
        return Err(HutError::Other(format!(
            "git {} failed: {}",
            args.join(" "),
            String::from_utf8_lossy(&output.stderr).trim()
        )));
    }
    Ok(String::from_utf8_lossy(&output.stdout).trim().to_owned())
}

#[derive(Clone, Debug)]
pub(crate) struct GitRevision {
    pub version: String,
    pub commit: String,
}

#[derive(Default)]
pub(crate) struct RemoteRefs {
    refs: BTreeMap<String, String>,
}

impl RemoteRefs {
    pub fn load(repo: &str) -> HutResult<Self> {
        let output = git(None, &["ls-remote", "--", repo])?;
        let refs = output
            .lines()
            .filter_map(|line| {
                let (commit, name) = line.split_once('\t')?;
                Some((name.to_owned(), commit.to_owned()))
            })
            .collect();
        Ok(Self { refs })
    }

    pub fn version(&self, version: &str) -> Option<GitRevision> {
        let tag = format!("refs/tags/{version}");
        let commit = if matches!(version, "main" | "HEAD" | "*" | "latest") {
            self.refs.get("HEAD")
        } else {
            self.refs
                .get(&format!("{tag}^{{}}"))
                .or_else(|| self.refs.get(&tag))
                .or_else(|| self.refs.get(&format!("refs/heads/{version}")))
        }?;
        Some(GitRevision {
            version: version.to_owned(),
            commit: commit.clone(),
        })
    }

    pub fn candidates(&self, requirements: &[VersionReq]) -> Vec<GitRevision> {
        let mut tags: Vec<_> = self
            .tags()
            .filter_map(|tag| {
                let version = Version::parse(&strip_tag_prefix(tag)).ok()?;
                requirements
                    .iter()
                    .all(|req| req.matches(&version))
                    .then_some((version, tag))
            })
            .collect();
        tags.sort_by(|(version_a, tag_a), (version_b, tag_b)| {
            version_b
                .cmp_precedence(version_a)
                .then_with(|| tag_a.cmp(tag_b))
        });
        if tags.is_empty() && requirements.is_empty() {
            return self.version("HEAD").into_iter().collect();
        }
        tags.into_iter()
            .filter_map(|(_, tag)| self.version(tag))
            .collect()
    }

    fn tags(&self) -> impl Iterator<Item = &str> {
        self.refs
            .keys()
            .filter_map(|name| name.strip_prefix("refs/tags/"))
            .filter(|tag| !tag.ends_with("^{}"))
    }
}

pub fn git_ls_remote_tags(repo_url: &str) -> HutResult<Vec<String>> {
    Ok(RemoteRefs::load(repo_url)?
        .tags()
        .map(str::to_owned)
        .collect())
}

/// Normalize common release tag prefixes and abbreviated versions.
pub fn strip_tag_prefix(tag: &str) -> String {
    let version = ["release-", "lib-v", "version-", "ver-", "lib-", "v"]
        .iter()
        .filter_map(|prefix| tag.strip_prefix(prefix))
        .find(|version| version.starts_with(|c: char| c.is_ascii_digit()))
        .unwrap_or(tag);
    let suffix_start = version.find(['-', '+']).unwrap_or(version.len());
    let (core, suffix) = version.split_at(suffix_start);
    let parts: Vec<_> = core.split('.').collect();
    if parts.len() < 3
        && parts
            .iter()
            .all(|part| !part.is_empty() && part.bytes().all(|byte| byte.is_ascii_digit()))
    {
        let zeros = ".0".repeat(3 - parts.len());
        format!("{core}{zeros}{suffix}")
    } else {
        version.to_owned()
    }
}

pub fn resolve_best_version(repo_url: &str, constraint: &Option<VersionReq>) -> HutResult<String> {
    let requirements = constraint.as_slice();
    RemoteRefs::load(repo_url)?
        .candidates(requirements)
        .into_iter()
        .next()
        .map(|revision| revision.version)
        .ok_or_else(|| {
            HutError::VersionNotFound(
                repo_url.to_owned(),
                constraint
                    .as_ref()
                    .map(ToString::to_string)
                    .unwrap_or_else(|| "HEAD".into()),
            )
        })
}

fn is_git_id(commit: &str) -> bool {
    matches!(commit.len(), 40 | 64) && commit.bytes().all(|byte| byte.is_ascii_hexdigit())
}

fn tree_entries(path: &Path) -> impl Iterator<Item = HutResult<walkdir::DirEntry>> {
    WalkDir::new(path)
        .min_depth(1)
        .sort_by_file_name()
        .into_iter()
        .filter_entry(|entry| entry.file_name() != ".git")
        .map(|entry| entry.map_err(|e| HutError::Other(e.to_string())))
}

fn hash_field(hasher: &mut Sha256, data: &[u8]) {
    hasher.update((data.len() as u64).to_le_bytes());
    hasher.update(data);
}

pub(crate) fn hash_directory(path: &Path) -> HutResult<String> {
    let mut hasher = Sha256::new();
    for entry in tree_entries(path) {
        let entry = entry?;
        let relative = entry.path().strip_prefix(path).expect("entry beneath root");
        let kind = entry.file_type();
        if kind.is_symlink() {
            hasher.update(b"L");
            hash_field(&mut hasher, relative.as_os_str().as_encoded_bytes());
            let target = std::fs::read_link(entry.path())?;
            hash_field(&mut hasher, target.as_os_str().as_encoded_bytes());
        } else if kind.is_file() {
            hasher.update(b"F");
            hash_field(&mut hasher, relative.as_os_str().as_encoded_bytes());
            hash_field(&mut hasher, &std::fs::read(entry.path())?);
        }
    }
    Ok(hex::encode(hasher.finalize()))
}

fn check_integrity(name: &str, path: &Path, actual: &str, expected: Option<&str>) -> HutResult<()> {
    if expected.is_some_and(|expected| actual != expected) {
        return Err(HutError::Resolution(format!(
            "Source integrity mismatch for {name} at {}",
            path.display()
        )));
    }
    Ok(())
}

pub(crate) fn fetch_revision(
    cache: &Path,
    name: &str,
    repo: &str,
    revision: &GitRevision,
    expected: Option<&str>,
) -> HutResult<(PathBuf, String)> {
    let commit = &revision.commit;
    if !is_git_id(commit) {
        return Err(HutError::Resolution(format!(
            "Invalid Git commit for {name}: {commit:?}"
        )));
    }
    let source_key = hex::encode(Sha256::digest(repo));
    let parent = package_cache_dir(cache, name)?.join("git").join(source_key);
    let path = parent.join(commit);
    if !path.exists() {
        std::fs::create_dir_all(&parent)?;
        let stage = tempfile::tempdir_in(&parent)?;
        status(
            "Fetching",
            &format!("{name}@{} ({})", revision.version, &commit[..12]),
        );
        let object_format = if commit.len() == 64 { "sha256" } else { "sha1" };
        git(
            Some(stage.path()),
            &["init", "-q", "--object-format", object_format],
        )?;
        git(
            Some(stage.path()),
            &["fetch", "--no-tags", "--depth=1", "--", repo, commit],
        )?;
        git(
            Some(stage.path()),
            &["checkout", "-q", "--detach", "FETCH_HEAD"],
        )?;
        let actual_commit = git(Some(stage.path()), &["rev-parse", "HEAD"])?;
        if actual_commit != *commit {
            return Err(HutError::Resolution(format!(
                "Expected Git commit {commit} for {name}, fetched {actual_commit}"
            )));
        }
        let integrity = hash_directory(stage.path())?;
        check_integrity(name, stage.path(), &integrity, expected)?;
        std::fs::write(stage.path().join(".git/hut-checksum"), &integrity)?;
        std::fs::write(stage.path().join(".git/hut-version"), &revision.version)?;
        if let Err(e) = std::fs::rename(stage.path(), &path) {
            if !path.is_dir() {
                return Err(e.into());
            }
        }
    } else {
        status("Cached", &format!("{name}@{}", revision.version));
    }

    let actual = hash_directory(&path)?;
    let cached = std::fs::read_to_string(path.join(".git/hut-checksum"))?;
    check_integrity(name, &path, &actual, Some(&cached))?;
    check_integrity(name, &path, &actual, expected)?;
    Ok((path, actual))
}

pub(crate) fn fetch_locked_revision(
    cache: &Path,
    entry: &LockedPackage,
    lock_version: u32,
) -> HutResult<(GitRevision, PathBuf, String)> {
    let (revision, expected) = if lock_version >= 2 {
        if entry.integrity.len() != 64
            || !entry.integrity.bytes().all(|byte| byte.is_ascii_hexdigit())
        {
            return Err(HutError::Resolution(format!(
                "Invalid source integrity for {}",
                entry.name
            )));
        }
        (
            GitRevision {
                version: entry.version.clone(),
                commit: entry.source.clone(),
            },
            Some(entry.integrity.as_str()),
        )
    } else {
        let revision = RemoteRefs::load(&entry.resolved)?
            .version(&entry.version)
            .ok_or_else(|| HutError::VersionNotFound(entry.name.clone(), entry.version.clone()))?;
        (revision, None)
    };
    let (path, integrity) =
        fetch_revision(cache, &entry.name, &entry.resolved, &revision, expected)?;
    Ok((revision, path, integrity))
}

/// Copy a locked package into an editable directory outside the shared source cache.
pub fn copy_locked_source(
    cache: &Path,
    entry: &LockedPackage,
    lock_version: u32,
    dest: &Path,
) -> HutResult<()> {
    let (_, source, _) = fetch_locked_revision(cache, entry, lock_version)?;
    copy_source(&source, dest)
}

pub fn fetch_package_source(name: &str, repo_url: &str, version: &str) -> HutResult<PathBuf> {
    let revision = RemoteRefs::load(repo_url)?
        .version(version)
        .ok_or_else(|| HutError::VersionNotFound(name.to_owned(), version.to_owned()))?;
    fetch_revision(&default_cache_dir(), name, repo_url, &revision, None).map(|(path, _)| path)
}

pub fn fetch_package_metadata(
    name: &str,
    repo_url: &str,
    version: &str,
) -> HutResult<(Package, PathBuf)> {
    let path = fetch_package_source(name, repo_url, version)?;
    let config = HutConfig::load(&path.join("hut.toml"))?;
    Ok((manifest_package(config, Some(repo_url.to_owned())), path))
}

pub(crate) fn manifest_package(cfg: HutConfig, repository: Option<String>) -> Package {
    Package {
        name: cfg.package.name,
        version: cfg.package.version,
        description: cfg.package.description,
        authors: cfg.package.authors,
        license: cfg.package.license,
        repository,
        homepage: cfg.package.homepage,
        sources: cfg.package.sources,
        includes: cfg.package.includes,
        dependencies: cfg.dependencies,
        build_dependencies: cfg.build_dependencies,
        test_dependencies: cfg.test_dependencies,
        build: cfg.build,
        scripts: cfg.scripts,
        libraries: cfg.libraries,
        executables: cfg.executables,
        tests: cfg.tests,
        cflags: vec![],
        ldflags: vec![],
    }
}

pub fn install_dependencies(config: &HutConfig, cache_dir: &Path) -> HutResult<()> {
    for name in config
        .dependencies
        .keys()
        .chain(config.build_dependencies.keys())
        .chain(config.test_dependencies.keys())
    {
        if !package_cache_dir(cache_dir, name)?.is_dir() {
            return Err(HutError::Other(format!(
                "Package {name} not found in cache. Run `hut install` first."
            )));
        }
    }
    Ok(())
}

pub(crate) fn copy_source(source: &Path, dest: &Path) -> HutResult<()> {
    std::fs::create_dir_all(dest)?;
    for item in tree_entries(source) {
        let item = item?;
        let relative = item
            .path()
            .strip_prefix(source)
            .expect("entry beneath root");
        let target = dest.join(relative);
        if item.file_type().is_dir() {
            std::fs::create_dir(&target)?;
        } else if item.file_type().is_file() {
            std::fs::copy(item.path(), &target)?;
        } else if item.file_type().is_symlink() {
            let link = std::fs::read_link(item.path())?;
            #[cfg(unix)]
            std::os::unix::fs::symlink(link, target)?;
            #[cfg(windows)]
            if item.path().is_dir() {
                std::os::windows::fs::symlink_dir(link, target)?;
            } else {
                std::os::windows::fs::symlink_file(link, target)?;
            }
        }
    }
    Ok(())
}

pub(crate) fn scan_lib_dirs(path: &Path) -> HutResult<Vec<PathBuf>> {
    let mut dirs = BTreeSet::new();
    for entry in WalkDir::new(path)
        .into_iter()
        .filter_entry(|entry| entry.file_name() != ".git")
    {
        let entry = entry.map_err(|e| HutError::Other(e.to_string()))?;
        if entry.file_type().is_file() && entry.path().extension().is_some_and(|ext| ext == "a") {
            dirs.insert(entry.path().parent().expect("archive parent").to_owned());
        }
    }
    Ok(dirs.into_iter().collect())
}

pub fn build_package_source(name: &str, path: &Path, command: &str) -> HutResult<Vec<PathBuf>> {
    run_build_script(name, path, command, None)?;
    scan_lib_dirs(path)
}

pub(crate) fn run_build_script(
    name: &str,
    path: &Path,
    script: &str,
    compiler: Option<(&str, &str)>,
) -> HutResult<()> {
    status("Building", &format!("{name} with: {script}"));
    let mut command = Command::new("sh");
    command.args(["-c", script]).current_dir(path);
    if let Some((cc, cxx)) = compiler {
        command.env("CC", cc).env("CXX", cxx);
    }
    let exit = command.status()?;
    if !exit.success() {
        return Err(HutError::Build(format!(
            "Build command failed for {name} ({exit})"
        )));
    }
    Ok(())
}

pub fn auto_build_package_source(
    name: &str,
    pkg_path: &Path,
    sources: &[String],
    includes: &[String],
    defines: &[String],
    cflags: &[String],
) -> HutResult<Vec<PathBuf>> {
    let sources = expand_sources(name, pkg_path, sources)?;
    let includes = includes
        .iter()
        .map(|inc| pkg_path.join(inc))
        .collect::<Vec<_>>();
    ArchiveCompiler {
        includes: &includes,
        defines,
        cflags,
        drivers: ("cc", "c++"),
        build: None,
    }
    .compile(name.rsplit('/').next().unwrap_or(name), &sources, pkg_path)?;
    Ok(vec![pkg_path.to_owned()])
}

pub(crate) fn expand_sources(
    name: &str,
    root: &Path,
    patterns: &[String],
) -> HutResult<Vec<PathBuf>> {
    let sources = crate::builder::collect_source_patterns(root, patterns)?;
    if sources.is_empty() {
        return Err(HutError::Build(format!(
            "No source files matched for {name}. Checked: {}",
            patterns.join(", ")
        )));
    }
    Ok(sources)
}

pub(crate) struct ArchiveCompiler<'a> {
    pub includes: &'a [PathBuf],
    pub defines: &'a [String],
    pub cflags: &'a [String],
    pub drivers: (&'a str, &'a str),
    pub build: Option<&'a BuildConfig>,
}

impl ArchiveCompiler<'_> {
    fn command(&self, source: &Path) -> Command {
        let is_cpp = crate::builder::is_cpp_file(source);
        let mut command = crate::builder::driver_command(if is_cpp {
            self.drivers.1
        } else {
            self.drivers.0
        });
        command
            .arg("-fPIC")
            .args(
                self.includes
                    .iter()
                    .map(|path| format!("-I{}", path.display())),
            )
            .args(self.defines.iter().map(|define| format!("-D{define}")));
        if let Some(build) = self.build
            && let Some(standard) = build.standard_flag(is_cpp)
        {
            command.arg(standard);
        }
        command.args(self.cflags).arg(source);
        command
    }

    pub(crate) fn environment_headers<'a>(
        &self,
        sources: impl Iterator<Item = &'a PathBuf>,
    ) -> HutResult<Option<String>> {
        if ["CPATH", "C_INCLUDE_PATH", "CPLUS_INCLUDE_PATH"]
            .iter()
            .all(|variable| std::env::var_os(variable).is_none())
        {
            return Ok(None);
        }
        let mut paths = BTreeSet::new();
        for source in sources {
            let output = self.command(source).args(["-M", "-MT", "hut"]).output()?;
            if !output.status.success() {
                return Err(HutError::Build(format!(
                    "Dependency scan of {} failed:\n{}",
                    source.display(),
                    String::from_utf8_lossy(&output.stderr)
                )));
            }
            paths.extend(dependency_paths(&output.stdout).ok_or_else(|| {
                HutError::Build(format!("Invalid dependency list for {}", source.display()))
            })?);
        }
        let mut hasher = Sha256::new();
        for path in paths {
            hash_field(&mut hasher, path.as_os_str().as_encoded_bytes());
            hash_field(&mut hasher, &std::fs::read(path)?);
        }
        Ok(Some(hex::encode(hasher.finalize())))
    }

    pub(crate) fn compile(&self, name: &str, sources: &[PathBuf], dest: &Path) -> HutResult<()> {
        let lib_name = format!("lib{name}.a");
        let work_dir = tempfile::tempdir_in(dest)?;
        let mut object_files = Vec::new();
        for (index, source) in sources.iter().enumerate() {
            let object = work_dir.path().join(format!("{index}.o"));
            let output = self
                .command(source)
                .args(["-c", "-o"])
                .arg(&object)
                .output()?;
            if !output.status.success() {
                return Err(HutError::Build(format!(
                    "Compilation of {} for {name} failed:\n{}",
                    source.display(),
                    String::from_utf8_lossy(&output.stderr)
                )));
            }
            object_files.push(object);
        }
        let archive = work_dir.path().join(&lib_name);
        let output = Command::new(crate::builder::detect_ar())
            .arg("rcs")
            .arg(&archive)
            .args(object_files)
            .output()?;
        if !output.status.success() {
            return Err(HutError::Build(format!(
                "Archiving {name} failed:\n{}",
                String::from_utf8_lossy(&output.stderr)
            )));
        }
        std::fs::rename(archive, dest.join(lib_name))?;
        Ok(())
    }
}

fn dependency_paths(output: &[u8]) -> Option<Vec<PathBuf>> {
    let mut bytes = output.strip_prefix(b"hut:")?.iter().copied().peekable();
    let mut paths = Vec::new();
    let mut word = Vec::new();
    while let Some(byte) = bytes.next() {
        match (byte, bytes.peek()) {
            (b'\\', Some(b'\n')) => {
                bytes.next();
            }
            (b'\\', Some(b'\r')) => {
                bytes.next();
                if bytes.next() != Some(b'\n') {
                    return None;
                }
            }
            (b'\\', Some(b' ' | b'\t' | b'#' | b':' | b'\\')) | (b'$', Some(b'$')) => {
                word.push(bytes.next()?);
            }
            (b'\n' | b'\r' | b'#', _) => break,
            (b' ' | b'\t', _) if !word.is_empty() => {
                paths.push(dependency_path(std::mem::take(&mut word))?);
            }
            (b' ' | b'\t', _) => (),
            _ => word.push(byte),
        }
    }
    if !word.is_empty() {
        paths.push(dependency_path(word)?);
    }
    (!paths.is_empty()).then_some(paths)
}

#[cfg(unix)]
fn dependency_path(bytes: Vec<u8>) -> Option<PathBuf> {
    use std::os::unix::ffi::OsStringExt;
    Some(std::ffi::OsString::from_vec(bytes).into())
}

#[cfg(not(unix))]
fn dependency_path(bytes: Vec<u8>) -> Option<PathBuf> {
    String::from_utf8(bytes).ok().map(PathBuf::from)
}

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::ffi::OsStr;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::LazyLock;
use std::time::SystemTime;

use regex::bytes::Regex;

use serde::Serialize;
use sha2::{Digest, Sha256};

use crate::error::HutResult;

use super::{
    Object, compiler_path, driver_arguments, driver_command, is_cpp_file, split_arguments,
};

#[derive(Clone, Serialize)]
pub(crate) struct FileState {
    path: Vec<u8>,
    resolved: Option<Vec<u8>>,
    metadata: Option<(SystemTime, u64)>,
    digest: Option<[u8; 32]>,
}

impl FileState {
    fn metadata(path: &Path) -> Self {
        Self {
            path: path.as_os_str().as_encoded_bytes().to_vec(),
            resolved: path
                .canonicalize()
                .ok()
                .map(|path| path.into_os_string().into_encoded_bytes()),
            metadata: fs::metadata(path)
                .ok()
                .and_then(|metadata| Some((metadata.modified().ok()?, metadata.len()))),
            digest: None,
        }
    }
}

pub(super) fn file_state(path: &Path) -> FileState {
    let mut state = FileState::metadata(path);
    if state.metadata.is_some() && path.is_file() {
        let mut digest = Sha256::new();
        if fs::File::open(path)
            .and_then(|mut file| io::copy(&mut file, &mut digest))
            .is_ok()
        {
            state.digest = Some(digest.finalize().into());
        }
    }
    state
}

pub(crate) fn tool_state(command: &str) -> (&str, Option<FileState>) {
    let arguments = driver_arguments(command);
    let state = arguments
        .first()
        .and_then(|program| compiler_path(program))
        .map(|path| {
            let mut state = FileState::metadata(&path);
            let wrapped_drivers = arguments
                .iter()
                .skip(1)
                .filter(|arg| super::cxx_driver(arg).is_some())
                .filter_map(|arg| compiler_path(arg))
                .map(|path| FileState::metadata(&path))
                .collect::<Vec<_>>();
            if !wrapped_drivers.is_empty() {
                state.digest = signature(wrapped_drivers).ok();
            }
            state
        });
    (command, state)
}

pub(super) fn expand_response_files(
    flags: &[String],
    root: &Path,
) -> (Vec<String>, Vec<FileState>) {
    fn expand(
        flags: impl IntoIterator<Item = String>,
        root: &Path,
        pending: &mut BTreeSet<PathBuf>,
        expanded: &mut Vec<String>,
        states: &mut Vec<FileState>,
    ) {
        for flag in flags {
            if let Some(name) = flag.strip_prefix('@').filter(|name| !name.is_empty()) {
                let path = root.join(name);
                let mut state = FileState::metadata(&path);
                if let Ok(bytes) = fs::read(&path) {
                    state.digest = Some(Sha256::digest(&bytes).into());
                    states.push(state);
                    let key = path.canonicalize().unwrap_or(path);
                    if pending.insert(key.clone()) {
                        expand(
                            split_arguments(&String::from_utf8_lossy(&bytes)),
                            root,
                            pending,
                            expanded,
                            states,
                        );
                        pending.remove(&key);
                    }
                    continue;
                }
                states.push(state);
            }
            expanded.push(flag);
        }
    }

    let mut expanded = Vec::new();
    let mut states = Vec::new();
    expand(
        flags.iter().cloned(),
        root,
        &mut BTreeSet::new(),
        &mut expanded,
        &mut states,
    );
    (expanded, states)
}

pub(super) fn environment(names: &[&str]) -> Vec<Option<Vec<u8>>> {
    names
        .iter()
        .map(|name| std::env::var_os(name).map(|value| value.into_encoded_bytes()))
        .collect()
}

pub(super) fn signature(inputs: impl Serialize) -> HutResult<[u8; 32]> {
    Ok(Sha256::digest(serde_json::to_vec(&inputs)?).into())
}

pub(super) fn remove(path: &Path) -> io::Result<()> {
    match fs::remove_file(path) {
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
        result => result,
    }
}

pub(super) fn stamp_matches(path: &Path, signature: &[u8]) -> bool {
    fs::read(path).is_ok_and(|stamp| stamp == signature)
}

#[derive(Default)]
pub(super) struct InputCache {
    files: HashMap<PathBuf, Option<(FileState, BTreeSet<PathBuf>)>>,
    search_paths: HashMap<([u8; 32], bool), Vec<PathBuf>>,
    header_metadata: HashMap<PathBuf, Option<fs::Metadata>>,
}

impl InputCache {
    fn file(&mut self, path: &Path) -> Option<&(FileState, BTreeSet<PathBuf>)> {
        self.files
            .entry(path.to_path_buf())
            .or_insert_with(|| {
                let mut state = FileState::metadata(path);
                state.metadata?;
                let bytes = fs::read(path).ok()?;
                state.digest = Some(Sha256::digest(&bytes).into());
                let mut probes = BTreeSet::new();
                optional_headers(&bytes, &mut probes)?;
                Some((state, probes))
            })
            .as_ref()
    }

    fn header_metadata(&mut self, path: &Path) -> Option<&fs::Metadata> {
        self.header_metadata
            .entry(path.to_path_buf())
            .or_insert_with(|| fs::metadata(path).ok())
            .as_ref()
    }

    fn default_search_paths(&mut self, object: &Object<'_>, root: &Path) -> &[PathBuf] {
        let key = (object.signature, is_cpp_file(object.source));
        self.search_paths
            .entry(key)
            .or_insert_with(|| default_header_search_paths(object, root))
    }
}

pub(super) fn object_is_fresh(object: &Object<'_>, root: &Path, cache: &mut InputCache) -> bool {
    artifact_is_fresh(object, &object.path, root, cache)
}

pub(super) fn artifact_is_fresh(
    object: &Object<'_>,
    artifact: &Path,
    root: &Path,
    cache: &mut InputCache,
) -> bool {
    let stamp = object.path.with_extension("compile");
    if !artifact.is_file() {
        return false;
    }
    let Ok(started) = stamp.metadata().and_then(|metadata| metadata.modified()) else {
        return false;
    };
    object_signature_cached(object, root, started, cache)
        .is_some_and(|signature| stamp_matches(&stamp, &signature))
}

pub(super) fn object_signature(
    object: &Object<'_>,
    root: &Path,
    started: SystemTime,
) -> Option<[u8; 32]> {
    object_signature_cached(object, root, started, &mut InputCache::default())
}

fn object_signature_cached(
    object: &Object<'_>,
    root: &Path,
    started: SystemTime,
    cache: &mut InputCache,
) -> Option<[u8; 32]> {
    let depfile = fs::read(object.path.with_extension("d")).ok()?;
    let inputs = dependencies(&depfile)?
        .iter()
        .map(|path| root.join(path))
        .chain([object.source.to_path_buf()])
        .collect::<BTreeSet<_>>();
    let mut states = Vec::with_capacity(inputs.len());
    let mut probes = BTreeSet::new();
    for path in &inputs {
        let (state, file_probes) = cache.file(path)?;
        if state.metadata?.0 > started {
            return None;
        }
        states.push(state.clone());
        probes.extend(file_probes.iter().cloned());
    }

    let mut search_paths = header_search_paths(object, root);
    if !probes.is_empty() {
        search_paths.extend(cache.default_search_paths(object, root).iter().cloned());
    }
    let alternatives = alternate_headers(object, &search_paths, &inputs, &probes, started, cache)?;
    signature((object.signature, states, alternatives)).ok()
}

fn optional_headers(bytes: &[u8], names: &mut BTreeSet<PathBuf>) -> Option<()> {
    static PROBE: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r#"(?-u:\b__has_include(?:_next)?)[\s]*(?:\\\r?\n[\s]*)?\([\s]*(?:\\\r?\n[\s]*)?(?:"([^"\r\n]+)"|<([^>\r\n]+)>)[\s]*\)"#).unwrap()
    });
    for capture in PROBE.captures_iter(bytes) {
        let name = capture.get(1).or_else(|| capture.get(2))?.as_bytes();
        names.insert(path_from_bytes(name.to_vec())?);
    }
    Some(())
}

fn default_header_search_paths(object: &Object<'_>, root: &Path) -> Vec<PathBuf> {
    let language = if is_cpp_file(object.source) {
        "c++"
    } else {
        "c"
    };
    let output = driver_command(object.driver)
        .current_dir(root)
        .args(super::preprocess_flags(&object.expanded_flags))
        .args(["-E", "-v", "-o", "-", "-x", language, "-"])
        .env("LC_ALL", "C")
        .stdin(Stdio::null())
        .output();
    let Ok(output) = output else {
        return Vec::new();
    };
    String::from_utf8_lossy(&output.stderr)
        .lines()
        .skip_while(|line| !line.ends_with("search starts here:"))
        .skip(1)
        .take_while(|line| *line != "End of search list.")
        .filter_map(|line| line.strip_prefix(' '))
        .map(|line| root.join(line))
        .collect()
}

fn header_search_paths(object: &Object<'_>, root: &Path) -> BTreeSet<PathBuf> {
    let mut paths = BTreeSet::new();
    let command = driver_arguments(object.driver);
    let mut flags = command.iter().skip(1).chain(object.expanded_flags.iter());
    while let Some(flag) = flags.next() {
        if let Some(dir) = ["-I", "-isystem", "-iquote", "-idirafter"]
            .iter()
            .find_map(|option| flag.strip_prefix(option))
        {
            if dir.is_empty() {
                paths.extend(flags.next().map(|dir| root.join(dir)));
            } else if flag != "-I-" {
                paths.insert(root.join(dir));
            }
        } else if flag == "-include" || flag == "-imacros" {
            flags.next();
            paths.insert(root.to_path_buf());
        }
    }
    let language_path = if is_cpp_file(object.source) {
        "CPLUS_INCLUDE_PATH"
    } else {
        "C_INCLUDE_PATH"
    };
    for variable in ["CPATH", language_path] {
        if let Some(value) = std::env::var_os(variable) {
            paths.extend(std::env::split_paths(&value).map(|path| root.join(path)));
        }
    }
    paths
}

fn alternate_headers(
    object: &Object<'_>,
    search_paths: &BTreeSet<PathBuf>,
    inputs: &BTreeSet<PathBuf>,
    probes: &BTreeSet<PathBuf>,
    started: SystemTime,
    cache: &mut InputCache,
) -> Option<BTreeSet<Vec<u8>>> {
    // A depfile gives the selected path, but omits both the include spelling
    // and failed lookups. Probe its possible suffixes in each search directory.
    let names = inputs
        .iter()
        .filter(|path| path.as_path() != object.source)
        .flat_map(|path| {
            let search_root = search_paths
                .iter()
                .filter(|root| path.starts_with(root))
                .min_by_key(|root| root.components().count());
            path.ancestors()
                .skip(1)
                .take_while(move |parent| search_root.is_none_or(|root| parent.starts_with(root)))
                .filter_map(|parent| path.strip_prefix(parent).ok())
        })
        .chain(probes.iter().map(PathBuf::as_path))
        .collect::<BTreeSet<_>>();

    let directories = search_paths
        .iter()
        .map(PathBuf::as_path)
        .chain(inputs.iter().filter_map(|path| path.parent()))
        .collect::<BTreeSet<_>>();
    let mut alternatives = BTreeSet::new();
    let mut directory_exists = BTreeMap::new();
    for dir in directories {
        for name in &names {
            let Some((parent, file)) = name.parent().zip(name.file_name()) else {
                continue;
            };
            let parent = dir.join(parent);
            if !*directory_exists.entry(parent.clone()).or_insert_with(|| {
                cache
                    .header_metadata(&parent)
                    .is_some_and(fs::Metadata::is_dir)
            }) {
                continue;
            }
            let candidate = parent.join(file);
            if inputs.contains(&candidate) {
                continue;
            }
            if let Some(metadata) = cache.header_metadata(&candidate)
                && metadata.is_file()
            {
                if metadata.modified().ok()? > started {
                    return None;
                }
                alternatives.insert(candidate.into_os_string().into_encoded_bytes());
            }
        }
    }
    Some(alternatives)
}

// Read the first Make rule. -MP can add empty rules for headers after it.
pub(crate) fn dependencies(depfile: &[u8]) -> Option<Vec<PathBuf>> {
    let mut bytes = skip_dep_target(depfile)?.iter().copied().peekable();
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
                paths.push(path_from_bytes(std::mem::take(&mut word))?);
            }
            (b' ' | b'\t', _) => (),
            _ => word.push(byte),
        }
    }
    if !word.is_empty() {
        paths.push(path_from_bytes(word)?);
    }
    (!paths.is_empty()).then_some(paths)
}

fn skip_dep_target(depfile: &[u8]) -> Option<&[u8]> {
    let mut index = 0;
    while index < depfile.len() {
        match depfile[index] {
            b'\\' => index += 2,
            b':' => {
                let rest = &depfile[index + 1..];
                if rest
                    .first()
                    .is_none_or(|b| matches!(b, b' ' | b'\t' | b'\r' | b'\n'))
                {
                    return Some(rest);
                }
                index += 1;
            }
            b'\n' | b'\r' => return None,
            _ => index += 1,
        }
    }
    None
}

#[cfg(unix)]
fn path_from_bytes(bytes: Vec<u8>) -> Option<PathBuf> {
    use std::os::unix::ffi::OsStringExt;
    Some(std::ffi::OsString::from_vec(bytes).into())
}

#[cfg(not(unix))]
fn path_from_bytes(bytes: Vec<u8>) -> Option<PathBuf> {
    String::from_utf8(bytes).ok().map(PathBuf::from)
}

pub(super) fn library_inputs(flags: &[String], root: &Path) -> (Vec<PathBuf>, Vec<FileState>) {
    let mut arguments = Vec::new();
    for flag in flags {
        if let Some(linker_flags) = flag.strip_prefix("-Wl,") {
            arguments.extend(linker_flags.split(',').map(str::to_owned));
        } else {
            arguments.push(flag.clone());
        }
    }
    let (arguments, response_files) = expand_response_files(&arguments, root);
    let mut flags = arguments.iter().map(String::as_str);
    let mut search_paths = Vec::new();
    let mut libraries = Vec::new();
    let mut scripts = Vec::new();
    let mut inputs = BTreeSet::new();
    while let Some(flag) = flags.next() {
        if let Some(dir) = flag.strip_prefix("-L") {
            search_paths.extend(
                (if dir.is_empty() {
                    flags.next()
                } else {
                    Some(dir)
                })
                .map(|dir| root.join(dir)),
            );
        } else if let Some(library) = flag.strip_prefix("-l") {
            libraries.extend(if library.is_empty() {
                flags.next()
            } else {
                Some(library)
            });
        } else if matches!(flag, "-T" | "--script") {
            scripts.extend(flags.next());
        } else if let Some(script) = flag
            .strip_prefix("--script=")
            .or_else(|| flag.strip_prefix("-T"))
        {
            scripts.push(script);
        } else if !flag.starts_with('-') && is_link_file(Path::new(flag)) {
            inputs.insert(root.join(flag));
        }
    }
    if let Some(paths) = std::env::var_os("LIBRARY_PATH") {
        search_paths.extend(std::env::split_paths(&paths).map(|dir| root.join(dir)));
    }
    for script in scripts {
        inputs.insert(root.join(script));
        if Path::new(script).is_relative() {
            inputs.extend(
                search_paths
                    .iter()
                    .map(|dir| dir.join(script))
                    .filter(|path| path.is_file()),
            );
        }
    }
    for name in libraries {
        let names = match name.strip_prefix(':') {
            Some(file) => vec![file.to_owned()],
            None => vec![
                format!("lib{name}.a"),
                format!("lib{name}{}", std::env::consts::DLL_SUFFIX),
            ],
        };
        for path in &search_paths {
            inputs.extend(
                names
                    .iter()
                    .map(|file| path.join(file))
                    .filter(|candidate| candidate.is_file()),
            );
        }
    }
    (inputs.into_iter().collect(), response_files)
}

fn is_link_file(path: &Path) -> bool {
    matches!(
        path.extension().and_then(OsStr::to_str),
        Some("a" | "o" | "so" | "dylib" | "dll" | "obj" | "lib")
    ) || path
        .file_name()
        .and_then(OsStr::to_str)
        .is_some_and(|name| name.contains(".so."))
}

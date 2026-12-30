use std::collections::BTreeSet;
use std::ffi::OsStr;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

use serde::Serialize;
use sha2::{Digest, Sha256};

use crate::error::HutResult;

use super::{Object, compiler_path};

#[derive(Serialize)]
pub(super) struct FileState {
    path: Vec<u8>,
    resolved: Option<Vec<u8>>,
    metadata: Option<(SystemTime, u64)>,
}

pub(super) fn file_state(path: &Path) -> FileState {
    FileState {
        path: path.as_os_str().as_encoded_bytes().to_vec(),
        resolved: path
            .canonicalize()
            .ok()
            .map(|path| path.into_os_string().into_encoded_bytes()),
        metadata: fs::metadata(path)
            .ok()
            .and_then(|metadata| Some((metadata.modified().ok()?, metadata.len()))),
    }
}

pub(super) fn tool_state(command: &str) -> (&str, Option<FileState>) {
    (command, compiler_path(command).as_deref().map(file_state))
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

pub(super) fn object_is_fresh(object: &Object<'_>) -> bool {
    let stamp = object.path.with_extension("compile");
    if !object.path.is_file() || !stamp_matches(&stamp, &object.signature) {
        return false;
    }
    let Ok(started) = stamp.metadata().and_then(|metadata| metadata.modified()) else {
        return false;
    };
    let Ok(depfile) = fs::read(object.path.with_extension("d")) else {
        return false;
    };
    let Some(dependencies) = dependencies(&depfile) else {
        return false;
    };
    dependencies
        .iter()
        .map(PathBuf::as_path)
        .chain([object.source])
        .all(|path| {
            fs::metadata(path)
                .and_then(|metadata| metadata.modified())
                .is_ok_and(|modified| modified <= started)
        })
}

// Read the first Make rule. -MP can add empty rules for headers after it.
fn dependencies(depfile: &[u8]) -> Option<Vec<PathBuf>> {
    let mut bytes = depfile.strip_prefix(b"hut:")?.iter().copied().peekable();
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

#[cfg(unix)]
fn path_from_bytes(bytes: Vec<u8>) -> Option<PathBuf> {
    use std::os::unix::ffi::OsStringExt;
    Some(std::ffi::OsString::from_vec(bytes).into())
}

#[cfg(not(unix))]
fn path_from_bytes(bytes: Vec<u8>) -> Option<PathBuf> {
    String::from_utf8(bytes).ok().map(PathBuf::from)
}

pub(super) fn library_inputs(flags: &[String], root: &Path) -> Vec<PathBuf> {
    let mut arguments = Vec::new();
    for flag in flags {
        if let Some(linker_flags) = flag.strip_prefix("-Wl,") {
            arguments.extend(linker_flags.split(','));
        } else {
            arguments.push(flag.as_str());
        }
    }
    let mut flags = arguments.into_iter();
    let mut search_paths = Vec::new();
    let mut libraries = Vec::new();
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
        } else if !flag.starts_with('-') && is_link_file(Path::new(flag)) {
            inputs.insert(root.join(flag));
        }
    }
    if let Some(paths) = std::env::var_os("LIBRARY_PATH") {
        search_paths.extend(std::env::split_paths(&paths).map(|dir| root.join(dir)));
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
    inputs.into_iter().collect()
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

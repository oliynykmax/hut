#![cfg(unix)]
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::process::{Command, Output};

fn lint(root: &Path) -> Output {
    Command::new(env!("CARGO_BIN_EXE_hut"))
        .current_dir(root)
        .arg("lint")
        .env("PATH", root.join("bin"))
        .env_remove("CC")
        .env_remove("CXX")
        .output()
        .unwrap()
}

fn project() -> tempfile::TempDir {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    for folder in ["src", "headers", "bin"] {
        fs::create_dir(root.join(folder)).unwrap();
    }
    fs::write(
        root.join("hut.toml"),
        r#"
[package]
name = "lint-demo"
version = "1.0.0"

[build]
compiler = "gcc"
include-dirs = ["headers"]
cpp_standard = "c++17"
[build.defines]
SET_BY_HUT = "1"
"#,
    )
    .unwrap();
    fs::write(
        root.join("headers/api.h"),
        "#if !SET_BY_HUT\n#error missing define\n#endif\n",
    )
    .unwrap();
    let path = std::env::var_os("PATH").unwrap();
    for tool in ["gcc", "g++"] {
        let executable = std::env::split_paths(&path)
            .map(|dir| dir.join(tool))
            .find(|path| path.is_file())
            .unwrap_or_else(|| panic!("missing {tool}"));
        std::os::unix::fs::symlink(executable, root.join("bin").join(tool)).unwrap();
    }
    dir
}

#[test]
fn compiler_fallback_checks_cpp_with_build_flags_and_fails_on_invalid_c() {
    let project = project();
    let root = project.path();
    fs::write(
        root.join("src/main.cpp"),
        "#include <api.h>\nstatic_assert(__cplusplus >= 201703L);\n",
    )
    .unwrap();
    let valid = lint(root);
    assert!(
        valid.status.success(),
        "{}",
        String::from_utf8_lossy(&valid.stderr)
    );
    fs::write(root.join("src/broken.c"), "#error broken-source\n").unwrap();
    let invalid = lint(root);
    assert!(!invalid.status.success());
    assert!(String::from_utf8_lossy(&invalid.stderr).contains("broken-source"));
}

#[test]
fn tidy_uses_manifest_flags_and_reports_failure() {
    let project = project();
    let root = project.path();
    fs::write(root.join("src/main.cpp"), "int main(){}").unwrap();
    let tool = root.join("bin/clang-tidy");
    fs::write(&tool, "#!/bin/sh\nprintf '%s\\n' \"$@\" > args\nexit 2\n").unwrap();
    fs::set_permissions(&tool, fs::Permissions::from_mode(0o755)).unwrap();
    let failed = lint(root);
    assert!(!failed.status.success());
    let args = fs::read_to_string(root.join("args")).unwrap();
    assert!(args.contains("-std=c++17"), "{args}");
    assert!(args.contains("headers"), "{args}");
    assert!(args.contains("-DSET_BY_HUT=1"), "{args}");
}

#[test]
fn lint_checks_all_named_targets_outside_src() {
    let dir = project();
    let root = dir.path();
    let manifest = root.join("hut.toml");
    let mut text = fs::read_to_string(&manifest).unwrap();
    text.push_str(
        r#"
[[executables]]
name = "good"
sources = ["tools/good.c"]
[[executables]]
name = "bad"
sources = ["tools/bad.cpp"]
"#,
    );
    fs::write(manifest, text).unwrap();
    fs::create_dir(root.join("tools")).unwrap();
    fs::write(root.join("tools/good.c"), "int main(void){return 0;}").unwrap();
    fs::write(root.join("tools/bad.cpp"), "#error broken-target\n").unwrap();
    let result = lint(root);
    assert!(!result.status.success());
    assert!(String::from_utf8_lossy(&result.stderr).contains("broken-target"));
}

#[test]
fn lint_checks_discovered_and_explicit_test_sources() {
    let dir = project();
    let root = dir.path();
    fs::write(root.join("src/main.c"), "int main(void) { return 0; }\n").unwrap();
    fs::create_dir(root.join("tests")).unwrap();
    fs::write(
        root.join("tests/check.c"),
        "#error broken-discovered-test\n",
    )
    .unwrap();
    let discovered = lint(root);
    assert!(!discovered.status.success());
    assert!(String::from_utf8_lossy(&discovered.stderr).contains("broken-discovered-test"));

    let manifest = root.join("hut.toml");
    let mut text = fs::read_to_string(&manifest).unwrap();
    text.push_str("\n[[tests]]\nname = 'check'\nsources = ['custom-check.c']\n");
    fs::write(manifest, text).unwrap();
    fs::write(root.join("custom-check.c"), "#error broken-explicit-test\n").unwrap();
    let explicit = lint(root);
    assert!(!explicit.status.success());
    assert!(String::from_utf8_lossy(&explicit.stderr).contains("broken-explicit-test"));
}

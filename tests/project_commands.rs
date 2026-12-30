use std::fs;
use std::path::Path;
use std::process::{Command, Output};

use tempfile::tempdir;

const PACKAGE: &str = "[package]\nname = \"demo\"\nversion = \"0.1.0\"\n";
const UNFORMATTED: &str = "int   value( void );\n";

fn write(root: &Path, path: &str, content: &str) {
    let path = root.join(path);
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, content).unwrap();
}

fn hut(root: &Path, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_hut"))
        .args(args)
        .current_dir(root)
        .env_remove("CC")
        .env_remove("CXX")
        .output()
        .unwrap()
}

#[track_caller]
fn succeeded(output: Output) -> String {
    assert!(
        output.status.success(),
        "stdout: {}\nstderr: {}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8(output.stdout).unwrap()
}

#[track_caller]
fn failed(output: Output) -> String {
    assert!(!output.status.success(), "{output:?}");
    String::from_utf8(output.stderr).unwrap()
}

fn has_clang_format() -> bool {
    Command::new("clang-format")
        .arg("--version")
        .output()
        .is_ok_and(|output| output.status.success())
}

fn check_create_collisions(template: &str, paths: &[&str]) {
    for conflict in paths {
        let dir = tempdir().unwrap();
        let root = dir.path();
        let original = "original user file\n";
        write(root, conflict, original);

        let output = hut(root, &["create", template]);
        assert_eq!(
            fs::read_to_string(root.join(conflict)).unwrap(),
            original,
            "create {template} overwrote {conflict}"
        );
        let stderr = failed(output);
        assert!(stderr.contains(conflict), "{stderr}");
        for other in paths.iter().filter(|other| *other != conflict) {
            assert!(
                !root.join(other).exists(),
                "create {template} wrote {other} despite {conflict}"
            );
        }
    }
}

#[test]
fn create_app_refuses_collisions_before_writing() {
    check_create_collisions("app", &["src/main.c", "hut.toml"]);
}

#[test]
fn create_raylib_game_refuses_collisions_before_writing() {
    check_create_collisions("raylib-game", &["src/main.c", "hut.toml"]);
}

#[test]
fn create_lib_refuses_collisions_before_writing() {
    check_create_collisions("lib", &["src/mylib.c", "include/mylib.h", "hut.toml"]);
}

#[test]
#[cfg(unix)]
fn create_can_retry_after_a_dangling_parent_is_removed() {
    let dir = tempdir().unwrap();
    let root = dir.path();
    std::os::unix::fs::symlink("missing", root.join("src")).unwrap();
    failed(hut(root, &["create", "lib"]));
    assert!(!root.join("hut.toml").exists());
    assert!(!root.join("include").exists());
    assert!(root.join("src").is_symlink());

    fs::remove_file(root.join("src")).unwrap();
    succeeded(hut(root, &["create", "lib"]));
}

#[test]
#[cfg(target_os = "linux")]
fn create_removes_its_files_and_directories_after_a_write_failure() {
    let dir = tempdir().unwrap();
    let root = dir.path();
    write(root, "src/keep.txt", "keep");
    let output = Command::new("sh")
        .current_dir(root)
        .args([
            "-c",
            "ulimit -f 0 && trap '' XFSZ && exec \"$@\"",
            "sh",
            env!("CARGO_BIN_EXE_hut"),
            "create",
            "lib",
        ])
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(1), "{output:?}");
    assert!(!root.join("hut.toml").exists());
    assert!(!root.join("include").exists());
    assert_eq!(
        fs::read_to_string(root.join("src/keep.txt")).unwrap(),
        "keep"
    );
    succeeded(hut(root, &["create", "lib"]));
}

#[test]
#[cfg(unix)]
fn init_prints_quotes_and_percent_characters_in_project_names() {
    let dir = tempdir().unwrap();
    let name = "demo\"100%free";
    succeeded(hut(dir.path(), &["init", name]));
    let output = succeeded(hut(&dir.path().join(name), &["run"]));
    assert!(
        output
            .lines()
            .any(|line| line == format!("Hello from {name}!"))
    );
}

#[test]
fn run_propagates_binary_and_script_exit_codes() {
    let dir = tempdir().unwrap();
    let root = dir.path();
    write(
        root,
        "hut.toml",
        &format!("{PACKAGE}\n[scripts]\nstatus = 'exit 42'\n"),
    );
    write(root, "src/main.c", "int main(void) { return 42; }\n");
    for args in [&["run"][..], &["run", "status"][..]] {
        let output = hut(root, args);
        assert_eq!(output.status.code(), Some(42), "{output:?}");
    }
}

#[test]
fn completions_reports_an_unknown_shell() {
    let dir = tempdir().unwrap();
    let output = hut(dir.path(), &["completions", "bogus"]);
    assert_eq!(output.status.code(), Some(1));
    assert!(failed(output).contains("Unknown shell 'bogus'"));
    assert!(!succeeded(hut(dir.path(), &["completions", "bash"])).is_empty());
}

#[test]
#[cfg(target_os = "linux")]
fn completions_reports_a_stdout_write_failure() {
    let output = Command::new(env!("CARGO_BIN_EXE_hut"))
        .args(["completions", "bash"])
        .stdout(fs::File::options().write(true).open("/dev/full").unwrap())
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(1), "{output:?}");
    assert!(failed(output).contains("IO error"));
}

#[test]
#[cfg(unix)]
fn fmt_checks_tests_and_custom_source_headers_without_which() {
    use std::os::unix::fs::PermissionsExt;

    let dir = tempdir().unwrap();
    let root = dir.path();
    write(
        root,
        "hut.toml",
        &format!("{PACKAGE}\n[build]\nsources = ['app']\n"),
    );
    write(root, "app/main.c", "int main(void) { return 0; }\n");
    write(root, "app/local.h", UNFORMATTED);
    write(root, "tests/check.c", UNFORMATTED);
    write(
        root,
        "bin/clang-format",
        "#!/bin/sh\nfor arg do file=$arg; done\ncase $file in\n  */main.c) exit 0 ;;\n  *) printf '%s\\n' \"$file\" >&2; exit 1 ;;\nesac\n",
    );
    fs::set_permissions(
        root.join("bin/clang-format"),
        fs::Permissions::from_mode(0o755),
    )
    .unwrap();
    let output = Command::new(env!("CARGO_BIN_EXE_hut"))
        .current_dir(root)
        .args(["fmt", "--check"])
        .env("PATH", root.join("bin"))
        .output()
        .unwrap();
    let stderr = failed(output);
    assert!(stderr.contains("app/local.h"), "{stderr}");
    assert!(stderr.contains("tests/check.c"), "{stderr}");
}

#[test]
fn init_uses_the_nested_directory_basename() {
    let dir = tempdir().unwrap();
    succeeded(hut(dir.path(), &["init", "apps/demo"]));
    let root = dir.path().join("apps/demo");
    let stdout = succeeded(hut(&root, &["run"]));
    assert!(stdout.contains("Hello from demo!"), "{stdout}");
}

#[test]
fn init_keeps_an_existing_cpp_entry_point() {
    let dir = tempdir().unwrap();
    let root = dir.path().join("demo");
    let file = "src/app/start.cc";
    let source = "#include <cstdio>\nint main() { std::puts(\"existing entry point\"); }\n";
    write(&root, file, source);
    succeeded(hut(&root, &["init"]));

    assert!(!root.join("src/main.c").exists());
    assert!(!root.join("src/main.cpp").exists());
    assert_eq!(fs::read_to_string(root.join(file)).unwrap(), source);
    let stdout = succeeded(hut(&root, &["run"]));
    assert!(stdout.contains("existing entry point"), "{stdout}");
}

#[test]
fn discovered_tests_exclude_the_noexcept_project_entry_point() {
    let dir = tempdir().unwrap();
    let root = dir.path();
    write(root, "hut.toml", PACKAGE);
    write(root, "src/main.cpp", "int main() noexcept { return 0; }\n");
    write(root, "src/value.cpp", "int value() { return 42; }\n");
    write(
        root,
        "tests/check.cpp",
        "int value();\nint main() { return value() != 42; }\n",
    );

    let stdout = succeeded(hut(root, &["test"]));
    assert!(stdout.contains("tests/check.cpp"), "{stdout}");
}

#[test]
fn fmt_fails_and_reports_invalid_clang_format_configuration() {
    if !has_clang_format() {
        return;
    }
    let dir = tempdir().unwrap();
    let root = dir.path();
    write(root, "hut.toml", PACKAGE);
    write(root, "src/main.c", "int main(void) { return 0; }\n");
    write(root, ".clang-format", "HutInvalidFormattingOption: true\n");

    for args in [&["fmt"][..], &["fmt", "--check"][..]] {
        let stderr = failed(hut(root, args));
        assert!(stderr.contains("HutInvalidFormattingOption"), "{stderr}");
    }
}

#[test]
fn fmt_checks_and_formats_nested_project_headers() {
    if !has_clang_format() {
        return;
    }
    let dir = tempdir().unwrap();
    let root = dir.path();
    write(
        root,
        "hut.toml",
        &format!(
            "{PACKAGE}includes = [\"api\"]\n[build]\nsources = [\".\"]\ninclude-dirs = [\"headers\"]\n"
        ),
    );
    write(root, ".clang-format", "BasedOnStyle: LLVM\n");
    let headers = [
        "include/sub/default.h",
        "src/sub/local.hpp",
        "api/sub/public.hxx",
        "headers/sub/configured.hh",
    ];
    let generated = [
        "target/debug/generated.h",
        ".hut/patches/pkg/header.h",
        "target/debug/generated.c",
    ];
    for path in headers.iter().chain(&generated) {
        write(root, path, UNFORMATTED);
    }

    let stderr = failed(hut(root, &["fmt", "--check"]));
    for path in headers {
        assert!(stderr.contains(path), "{stderr}");
    }
    succeeded(hut(root, &["fmt"]));
    succeeded(hut(root, &["fmt", "--check"]));
    for path in headers {
        assert_ne!(fs::read_to_string(root.join(path)).unwrap(), UNFORMATTED);
    }
    for path in generated {
        assert_eq!(fs::read_to_string(root.join(path)).unwrap(), UNFORMATTED);
    }
}

#[test]
fn fmt_keeps_external_include_directories_read_only() {
    if !has_clang_format() {
        return;
    }
    let dir = tempdir().unwrap();
    let root = dir.path().join("app");
    write(
        &root,
        "hut.toml",
        &format!("{PACKAGE}[build]\ninclude-dirs=['../sdk']\n"),
    );
    write(&root, "include/api.h", UNFORMATTED);
    write(dir.path(), "sdk/vendor.h", UNFORMATTED);
    #[cfg(unix)]
    std::os::unix::fs::symlink(
        dir.path().join("sdk/vendor.h"),
        root.join("include/vendor.h"),
    )
    .unwrap();
    succeeded(hut(&root, &["fmt"]));
    assert_ne!(
        fs::read_to_string(root.join("include/api.h")).unwrap(),
        UNFORMATTED
    );
    assert_eq!(
        fs::read_to_string(dir.path().join("sdk/vendor.h")).unwrap(),
        UNFORMATTED
    );
}

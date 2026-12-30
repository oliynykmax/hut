use std::fs;
use std::path::Path;
use std::process::{Command, Output};

use tempfile::tempdir;

const PACKAGE: &str = "[package]\nname = \"demo\"\nversion = \"0.1.0\"\n";

fn write(root: &Path, path: &str, content: &str) {
    let path = root.join(path);
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, content).unwrap();
}

fn hut(root: &Path, args: &[&str]) -> Output {
    command(root, args).output().unwrap()
}

fn command(root: &Path, args: &[&str]) -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_hut"));
    command
        .args(args)
        .current_dir(root)
        .env_remove("CC")
        .env_remove("CXX");
    command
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

#[test]
fn build_declared_targets_and_run_only_the_selected_executable() {
    let dir = tempdir().unwrap();
    let root = dir.path();
    let manifest = format!(
        r#"{PACKAGE}
[[libraries]]
name = "support"
sources = ["lib/*.c"]

[[libraries]]
name = "plugin"
lib_type = "shared"
sources = ["lib/support.c"]

[[executables]]
name = "other"
sources = ["bin/other.c"]

[[executables]]
name = "demo"
sources = ["bin/main.c"]
"#
    );
    write(root, "hut.toml", &manifest);
    write(root, "lib/support.c", "int value(void) { return 12; }");
    write(
        root,
        "bin/main.c",
        "#include <stdio.h>\nint main(void) { puts(\"default app\"); }",
    );
    write(
        root,
        "bin/other.c",
        "#include <stdio.h>\nint main(int argc, char **argv) { if (argc > 1) puts(argv[1]); }",
    );

    succeeded(hut(root, &["build"]));
    assert!(root.join("target/debug/libsupport.a").is_file());
    let shared = if cfg!(windows) {
        "plugin.dll".to_owned()
    } else {
        format!("libplugin{}", std::env::consts::DLL_SUFFIX)
    };
    assert!(root.join("target/debug").join(shared).is_file());
    assert!(root.join("target/debug/demo").is_file());
    assert!(root.join("target/debug/other").is_file());
    assert!(succeeded(hut(root, &["run"])).contains("default app"));

    write(root, "bin/main.c", "invalid C");
    assert!(succeeded(hut(root, &["run", "other", "--", "named app"])).contains("named app"));

    let without_other = manifest.replace(
        "[[executables]]\nname = \"other\"\nsources = [\"bin/other.c\"]\n",
        "",
    );
    write(root, "hut.toml", &without_other);
    assert!(root.join("target/debug/other").is_file());
    assert!(failed(hut(root, &["run", "other"])).contains("Unknown executable target 'other'"));
}

#[test]
fn create_lib_builds_an_archive_without_main() {
    let dir = tempdir().unwrap();
    let root = dir.path();

    succeeded(hut(root, &["create", "lib"]));
    assert!(
        fs::read_to_string(root.join("hut.toml"))
            .unwrap()
            .contains("kind = \"staticlib\"")
    );
    succeeded(hut(root, &["build"]));
    assert!(
        fs::read(root.join("target/debug/libmylib.a"))
            .unwrap()
            .starts_with(b"!<arch>\n")
    );
}

#[test]
fn discovered_tests_run_recursively_with_project_support_sources() {
    let dir = tempdir().unwrap();
    let root = dir.path();
    write(root, "hut.toml", PACKAGE);
    write(
        root,
        "src/app.c",
        "int main /* entry point */ (void) { return 0; }",
    );
    write(root, "src/value.c", "int value(void) { return 12; }");
    write(
        root,
        "tests/unit/check.c",
        r#"#include <stdio.h>
        int value(void);
        int main(void) { puts("test ran"); return value() != 12; }"#,
    );

    let output = succeeded(hut(root, &["test"]));
    assert!(output.contains("test ran"));
    assert!(output.contains("PASS tests/unit/check.c"));
    assert!(output.contains("1 passed, 0 failed"));
}

#[test]
fn discovered_tests_can_use_library_sources() {
    let dir = tempdir().unwrap();
    let root = dir.path();
    write(
        root,
        "hut.toml",
        &format!("{PACKAGE}\n[[libraries]]\nname = \"support\"\nsources = [\"lib/*.c\"]\n"),
    );
    write(root, "lib/value.c", "int value(void) { return 12; }");
    write(
        root,
        "tests/verify.c",
        "int value(void); int main(void) { return value() != 12; }",
    );

    assert!(succeeded(hut(root, &["test"])).contains("1 passed, 0 failed"));
}

#[test]
fn explicit_tests_replace_discovery_and_report_compile_and_execution_failures() {
    let dir = tempdir().unwrap();
    let root = dir.path();
    write(
        root,
        "hut.toml",
        &format!(
            r#"{PACKAGE}
[build.target-cflags]
"parser/core" = ["-DMARKER=12"]

[[tests]]
name = "parser/core"
sources = ["checks/smoke.c"]

[[tests]]
name = "broken"
sources = ["checks/broken.c"]

[[tests]]
name = "failing"
sources = ["checks/failing.c"]
"#
        ),
    );
    write(root, "tests/unlisted.c", "#error must not be discovered");
    write(
        root,
        "checks/smoke.c",
        "int main(void) { return MARKER != 12; }",
    );
    write(
        root,
        "checks/broken.c",
        "#error intentional compile failure",
    );
    write(root, "checks/failing.c", "int main(void) { return 23; }");

    let out = hut(root, &["test"]);
    let stdout = String::from_utf8_lossy(&out.stdout).into_owned();
    let stderr = failed(out);
    assert!(stdout.contains("PASS parser/core"));
    assert!(stdout.contains("1 passed, 2 failed"));
    assert!(stderr.contains("intentional compile failure"));
    assert!(stderr.contains("FAIL failing (exit status: 23)"));
}

#[test]
fn no_tests_reports_that_nothing_ran() {
    let dir = tempdir().unwrap();
    let root = dir.path();
    write(root, "hut.toml", PACKAGE);
    write(root, "src/main.c", "#error test should not build the app");

    let stdout = succeeded(hut(root, &["test"]));
    assert!(stdout.contains("No tests found."));
    assert!(!root.join("target").exists());
}

#[test]
fn compiler_override_is_saved_only_after_a_successful_build() {
    let dir = tempdir().unwrap();
    let root = dir.path();
    let manifest = format!("{PACKAGE}\n[build]\ncompiler = \"auto\"\n");
    write(root, "hut.toml", &manifest);
    write(root, "src/main.c", "#error intentional compile failure");

    assert!(
        failed(hut(root, &["build", "--compiler", "unknown"])).contains("Unsupported compiler")
    );
    failed(hut(root, &["build", "--compiler", "gcc"]));
    assert_eq!(fs::read_to_string(root.join("hut.toml")).unwrap(), manifest);

    write(root, "src/main.c", "int main(void) { return 0; }");
    let stdout = succeeded(
        command(root, &["build", "--compiler", "gcc"])
            .env("CC", "false")
            .output()
            .unwrap(),
    );
    assert!(stdout.contains("Saved compiler preference 'gcc'"));
    assert!(
        fs::read_to_string(root.join("hut.toml"))
            .unwrap()
            .contains("compiler = \"gcc\"")
    );
}

#[test]
fn single_named_executable_uses_package_sources_as_fallback() {
    let dir = tempdir().unwrap();
    let root = dir.path();
    write(
        root,
        "hut.toml",
        &format!(
            r#"{PACKAGE}sources = ["app/*.c"]

[[executables]]
name = "app"
sources = []
"#
        ),
    );
    write(
        root,
        "src/main.c",
        "#error default sources must not be used",
    );
    write(
        root,
        "app/main.c",
        "#include <stdio.h>\nint main(void) { puts(\"selected package sources\"); }",
    );

    assert!(succeeded(hut(root, &["run"])).contains("selected package sources"));
}

#[cfg(unix)]
#[test]
fn run_selects_a_script_without_building_an_executable() {
    let dir = tempdir().unwrap();
    let root = dir.path();
    write(
        root,
        "hut.toml",
        &format!("{PACKAGE}\n[scripts]\nshow = 'echo \"$1\"'\n"),
    );
    write(root, "src/main.c", "#error script should not build the app");

    assert!(
        succeeded(hut(root, &["run", "show", "--", "first argument"])).contains("first argument")
    );
}

#[test]
fn failed_test_rebuild_does_not_run_the_previous_binary() {
    let dir = tempdir().unwrap();
    let root = dir.path();
    write(root, "hut.toml", PACKAGE);
    write(
        root,
        "tests/check.c",
        r#"#include <stdio.h>
        int main(void) {
            FILE *marker = fopen("test-ran", "w");
            if (!marker) return 1;
            return fclose(marker);
        }"#,
    );
    assert!(succeeded(hut(root, &["test"])).contains("1 passed, 0 failed"));
    fs::remove_file(root.join("test-ran")).unwrap();

    write(root, "tests/check.c", "#error intentional compile failure");
    assert!(failed(hut(root, &["test"])).contains("intentional compile failure"));
    assert!(!root.join("test-ran").exists());
}

#[test]
fn discovered_tests_use_preprocessed_entry_points() {
    let dir = tempdir().unwrap();
    let root = dir.path();
    write(
        root,
        "hut.toml",
        &format!("{PACKAGE}\n[build.defines]\nBUILD_APP = '9'"),
    );
    write(
        root,
        "src/app.c",
        "#if BUILD_APP == 9\n#define ENTRY main\nint ENTRY(void) { return 0; }\n#endif",
    );
    write(
        root,
        "src/support.c",
        r#"
/* int main(void) { return 0; } */
#if 0
int main(void) { return 0; }
#endif
#ifdef STANDALONE
int main(void) { return 0; }
#endif
int value(void) { return 12; }
"#,
    );
    write(
        root,
        "tests/unit.c",
        "int value(void); int main(void) { return value() != 12; }",
    );
    assert!(succeeded(hut(root, &["test"])).contains("PASS tests/unit.c"));
}

#[cfg(unix)]
#[test]
fn accepts_colons_in_executable_names() {
    let dir = tempdir().unwrap();
    let root = dir.path();
    write(
        root,
        "hut.toml",
        &format!("{PACKAGE}\n[[executables]]\nname = 'tool:probe'\nsources = ['src/main.c']"),
    );
    write(root, "src/main.c", "int main(void) { return 0; }");
    succeeded(hut(root, &["run", "tool:probe"]));
    assert!(root.join("target/debug/tool:probe").is_file());
}

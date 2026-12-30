#![cfg(unix)]

use std::fs;
use std::path::Path;
use std::process::{Command, Output};

use tempfile::TempDir;

struct Project(TempDir);

impl Project {
    fn new() -> Self {
        Self(tempfile::tempdir().unwrap())
    }

    fn root(&self) -> &Path {
        self.0.path()
    }

    fn write(&self, path: &str, data: &str) {
        let path = self.root().join(path);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, data).unwrap();
    }

    fn configure(&self, name: &str, package: &str, build: &str) {
        self.write(
            "hut.toml",
            &format!("[package]\nname = {name:?}\nversion = '0.1.0'\n{package}\n[build]\n{build}"),
        );
    }

    fn command(&self, program: impl AsRef<std::ffi::OsStr>) -> Command {
        let mut command = Command::new(program);
        command
            .current_dir(self.root())
            .env_remove("CC")
            .env_remove("CXX");
        command
    }

    fn hut(&self) -> Command {
        let mut command = self.command(env!("CARGO_BIN_EXE_hut"));
        command
            .arg("build")
            .env("XDG_CONFIG_HOME", self.root().join("config"))
            .env("XDG_CACHE_HOME", self.root().join("cache"));
        command
    }

    fn build(&self) -> String {
        run(&mut self.hut())
    }

    fn exit_code(&self, path: &str) -> i32 {
        self.command(path).status().unwrap().code().unwrap()
    }
}

fn run(command: &mut Command) -> String {
    let output = command.output().unwrap();
    assert!(output.status.success(), "{command:?}\n{output:?}");
    String::from_utf8(output.stdout).unwrap()
}

fn failure(output: Output) -> String {
    assert!(!output.status.success(), "{output:?}");
    String::from_utf8(output.stderr).unwrap()
}

#[test]
fn selects_explicit_sources_and_includes_and_keeps_same_stem_files() {
    let project = Project::new();
    project.write("src/ignored.c", "#error ignore automatic sources");
    project.write("package/main.c", "int main(void) { return 7; }");
    project.configure("app", "sources = ['package']", "compiler = 'gcc'");
    project.build();
    assert_eq!(project.exit_code("./target/debug/app"), 7);

    project.write(
        "app/main.c",
        "#include <project.h>\nint main(void) { return VALUE + more(); }",
    );
    project.write("app/main.cpp", "extern \"C\" int more(void) { return 4; }");
    project.write("extra/deep/value.c", "int value(void) { return 2; }");
    project.write(
        "private headers/project.h",
        "#include <package.h>\nint more(void);\n",
    );
    project.write("package headers/package.h", "#define VALUE 5\n");
    project.configure(
        "app",
        "sources = ['package']\nincludes = ['package headers']",
        "compiler = 'gcc'\nsources = ['app', 'extra/**/*.c', 'app/main.c']\ninclude_dirs = ['private headers']",
    );
    let output = project.build();
    assert!(output.contains("extra/deep/value.c"), "{output}");
    assert_eq!(project.exit_code("./target/debug/app"), 9);
}

#[test]
fn rebuilds_header_dependents_and_changed_compile_flags() {
    let project = Project::new();
    project.configure("app", "", "compiler = 'gcc'\nextra_cflags = ['-DBONUS=1']");
    project.write(
        "src/main.c",
        "#include <outer.h>\nint main(void) { return VALUE + BONUS; }",
    );
    project.write("src/other.c", "int other(void) { return 0; }");
    project.write("include/outer.h", "#include \"nested file.h\"\n");
    project.write("include/nested file.h", "#define VALUE 3\n");
    project.build();
    assert_eq!(project.exit_code("./target/debug/app"), 4);
    assert!(project.build().contains("Skipped"));

    project.write("include/nested file.h", "#define VALUE 6\n");
    let output = project.build();
    assert!(
        output.contains("Compiling") && output.contains("main.c"),
        "{output}"
    );
    assert!(!output.contains("other.c"), "{output}");
    assert_eq!(project.exit_code("./target/debug/app"), 7);

    project.configure("app", "", "compiler = 'gcc'\nextra_cflags = ['-DBONUS=3']");
    project.build();
    assert_eq!(project.exit_code("./target/debug/app"), 9);
}

fn header_precedence(compiler: &str, cc: Option<&std::ffi::OsStr>) {
    let results = [true, false].map(|existing| {
        let project = Project::new();
        project.configure(
            "app",
            "",
            &format!("compiler = '{compiler}'\ninclude_dirs = ['override', 'default']"),
        );
        project.write(
            "src/main.c",
            "#include <api/value.h>\nint main(void) { return VALUE; }",
        );
        project.write("default/api/value.h", "#define VALUE 11\n");
        if existing {
            fs::create_dir_all(project.root().join("override/api")).unwrap();
        }
        let build = || {
            let mut command = project.hut();
            if let Some(cc) = cc {
                command.env("CC", cc);
            }
            run(&mut command)
        };
        build();
        assert_eq!(project.exit_code("./target/debug/app"), 11);
        assert!(build().contains("Skipped"));

        project.write("override/api/value.h", "#define VALUE 22\n");
        build();
        let value = project.exit_code("./target/debug/app");
        assert!(build().contains("Skipped"));
        value
    });
    assert_eq!(
        results,
        [22, 22],
        "existing and newly created include directories"
    );
}

#[test]
fn gcc_rebuilds_when_a_higher_priority_header_appears() {
    header_precedence("gcc", None);
}

#[test]
fn clang_rebuilds_when_a_higher_priority_header_appears() {
    header_precedence("clang", None);
}

#[test]
fn ftlc_rebuilds_when_a_higher_priority_header_appears() {
    if let Some(ftlc) = std::env::var_os("HUT_TEST_FTLC") {
        header_precedence("auto", Some(&ftlc));
    }
}

#[test]
fn rebuilds_when_an_isystem_header_changes() {
    let project = Project::new();
    project.configure(
        "app",
        "",
        "compiler = 'gcc'\nextra_cflags = ['-isystem', 'vendor headers']",
    );
    project.write(
        "src/main.c",
        "#include <value.h>\nint main(void) { return VALUE; }",
    );
    project.write("vendor headers/value.h", "#define VALUE 30\n");
    project.build();
    assert_eq!(project.exit_code("./target/debug/app"), 30);
    assert!(project.build().contains("Skipped"));

    project.write("vendor headers/value.h", "#define VALUE 40\n");
    project.build();
    assert_eq!(project.exit_code("./target/debug/app"), 40);
    assert!(project.build().contains("Skipped"));
}

fn repeated_flag_pairs(padding: &str) {
    let project = Project::new();
    project.configure(
        "app",
        "",
        &format!(
            "compiler = 'gcc'\nextra_cflags = ['-include', 'first.h', '-include', 'second header.h', '-DMODE=1', '-UMODE', '-DMODE=1'{padding}]\nextra_ldflags = ['-L', 'absent', '-L', 'library directory', '-lhelper']"
        ),
    );
    project.write("first.h", "#define FIRST 3\n");
    project.write("second header.h", "#define SECOND 4\n");
    project.write("helper.c", "int helper(void) { return 5; }\n");
    project.write(
        "src/main.c",
        "int helper(void); int main(void) { return FIRST + SECOND + MODE + helper(); }",
    );
    run(project
        .command("gcc")
        .args(["-c", "helper.c", "-o", "helper.o"]));
    fs::create_dir(project.root().join("library directory")).unwrap();
    run(project
        .command("ar")
        .args(["rcs", "library directory/libhelper.a", "helper.o"]));
    project.build();
    assert_eq!(project.exit_code("./target/debug/app"), 13);
    assert!(project.build().contains("Skipped"));
}

#[test]
fn preserves_repeated_compiler_and_linker_options() {
    repeated_flag_pairs("");
}

#[test]
fn preserves_repeated_compiler_and_linker_options_in_response_files() {
    let padding = (0..1000)
        .map(|index| format!(", '-DHUT_PADDING_{index}=123456789012345678901234567890'"))
        .collect::<String>();
    repeated_flag_pairs(&padding);
}

#[test]
fn archives_the_current_sources_and_keeps_target_objects_isolated() {
    let project = Project::new();
    project.write("src/value.c", "int value(void) { return VALUE; }");
    project.write("src/removed.c", "int removed(void) { return 0; }");
    project.write(
        "consumer.c",
        "int value(void); int main(void) { return value(); }",
    );
    let configure = |name, value| {
        project.configure(
            name,
            "",
            &format!("compiler = 'gcc'\nkind = 'staticlib'\nextra_cflags = ['-DVALUE={value}']"),
        );
    };
    configure("first", 5);
    project.build();
    let members = run(project.command("ar").args(["t", "target/debug/libfirst.a"]));
    assert_eq!(members.lines().count(), 2);

    configure("second", 8);
    project.build();
    configure("first", 5);
    assert!(project.build().contains("Skipped"));
    fs::remove_file(project.root().join("src/removed.c")).unwrap();
    let output = project.build();
    assert!(!output.contains("Compiling"), "{output}");
    let members = run(project.command("ar").args(["t", "target/debug/libfirst.a"]));
    assert_eq!(members.lines().count(), 1);

    for (name, value) in [("first", 5), ("second", 8)] {
        run(project.command("gcc").args([
            "consumer.c",
            &format!("target/debug/lib{name}.a"),
            "-o",
            "consumer",
        ]));
        assert_eq!(project.exit_code("./consumer"), value);
    }
}

#[test]
fn builds_a_loadable_shared_library_without_a_main() {
    let project = Project::new();
    project.write(
        "src/value.c",
        "int global = 6; int value(void) { return global; }",
    );
    project.configure("value", "", "compiler = 'gcc'\nkind = 'staticlib'");
    project.build();
    project.configure("value", "", "compiler = 'gcc'\nkind = 'sharedlib'");
    project.build();
    let library_path = project.root().join(format!(
        "target/debug/libvalue{}",
        std::env::consts::DLL_SUFFIX
    ));
    unsafe {
        let library = libloading::Library::new(library_path).unwrap();
        let value: libloading::Symbol<'_, unsafe extern "C" fn() -> i32> =
            library.get(b"value").unwrap();
        assert_eq!(value(), 6);
    }
    assert!(project.build().contains("Skipped"));
}

#[test]
fn relinks_replaced_libraries_and_link_flag_changes_without_recompiling() {
    let project = Project::new();
    project.write(
        "src/main.c",
        "int first(void); int second(void); int main(void) { return first() + second(); }",
    );
    project.configure(
        "app",
        "",
        "compiler = 'gcc'\nextra_ldflags = ['libfirst.a', '-L', 'absent', '-L', '.', '-lsecond']",
    );
    let archive = |name, value| {
        project.write(
            "library.c",
            &format!("int {name}(void) {{ return {value}; }}"),
        );
        run(project
            .command("gcc")
            .args(["-c", "library.c", "-o", "library.o"]));
        run(project
            .command("ar")
            .args(["rcs", &format!("lib{name}.a"), "library.o"]));
    };
    archive("first", 2);
    archive("second", 3);
    project.build();
    assert_eq!(project.exit_code("./target/debug/app"), 5);
    archive("first", 4);
    let output = project.build();
    assert!(
        output.contains("Linking") && !output.contains("Compiling"),
        "{output}"
    );
    assert_eq!(project.exit_code("./target/debug/app"), 7);
    archive("second", 5);
    let output = project.build();
    assert!(
        output.contains("Linking") && !output.contains("Compiling"),
        "{output}"
    );
    assert_eq!(project.exit_code("./target/debug/app"), 9);

    project.configure(
        "app",
        "",
        "compiler = 'gcc'\nextra_ldflags = ['libfirst.a', '-L', 'absent', '-L', '.', '-lsecond', '-pthread']",
    );
    let output = project.build();
    assert!(
        output.contains("Linking") && !output.contains("Compiling"),
        "{output}"
    );
    assert!(project.build().contains("Skipped"));
}

#[test]
fn leaves_the_last_successful_artifact_after_failures_and_retries() {
    let project = Project::new();
    project.configure("app", "", "compiler = 'gcc'");
    project.write("src/main.c", "int main(void) { return 3; }");
    project.build();

    project.write("src/main.c", "#error broken compilation");
    let error = failure(project.hut().output().unwrap());
    assert!(error.contains("broken compilation"), "{error}");
    assert_eq!(project.exit_code("./target/debug/app"), 3);

    project.write(
        "src/main.c",
        "int missing(void); int main(void) { return missing(); }",
    );
    let error = failure(project.hut().output().unwrap());
    assert!(error.contains("missing"), "{error}");
    assert_eq!(project.exit_code("./target/debug/app"), 3);

    project.write("src/new.c", "int missing(void) { return 8; }");
    project.build();
    assert_eq!(project.exit_code("./target/debug/app"), 8);
    assert!(project.build().contains("Skipped"));
}

#[test]
fn rejects_target_names_that_are_paths() {
    let project = Project::new();
    project.write("src/main.c", "int main(void) { return 0; }");
    for name in [
        "../escape",
        "/absolute",
        "sub/path",
        "sub\\path",
        ".",
        "..",
        "",
    ] {
        project.configure(name, "", "compiler = 'gcc'");
        let error = failure(project.hut().output().unwrap());
        assert!(error.contains("target name"), "{name:?}: {error}");
    }
    assert!(!project.root().join("target/escape").exists());
}

#[test]
fn named_compiler_overrides_environment_but_auto_uses_cxx() {
    let project = Project::new();
    project.write("src/main.cpp", "int main() { return 7; }");
    project.configure("app", "", "compiler = 'gcc'");
    run(project
        .hut()
        .env("CC", "/bin/false")
        .env("CXX", "/bin/false"));
    assert_eq!(project.exit_code("./target/debug/app"), 7);

    let error = failure(
        project
            .hut()
            .args(["--compiler", "auto"])
            .env("CXX", "/bin/false")
            .output()
            .unwrap(),
    );
    assert!(error.contains("Compilation"), "{error}");
    project.configure("app", "", "compiler = 'unknown'");
    assert!(failure(project.hut().output().unwrap()).contains("Unsupported compiler"));
    project.configure("app", "", "compiler = 'auto'");
    let error = failure(project.hut().env("CXX", "/bin/false").output().unwrap());
    assert!(error.contains("Compilation"), "{error}");
}

#[test]
fn real_ftlc_uses_depfiles_and_reports_unsupported_link_inputs() {
    let Some(ftlc) = std::env::var_os("HUT_TEST_FTLC") else {
        return;
    };
    let project = Project::new();
    project.configure("app", "", "compiler = 'auto'");
    project.write(
        "src/main.c",
        "#include <value.h>\nint main(void) { return VALUE; }",
    );
    project.write("include/value.h", "#define VALUE 2\n");
    let build = || run(project.hut().env("CC", &ftlc));
    build();
    assert_eq!(project.exit_code("./target/debug/app"), 2);
    assert!(build().contains("Skipped"));
    project.write("include/value.h", "#define VALUE 4\n");
    build();
    assert_eq!(project.exit_code("./target/debug/app"), 4);

    project.configure("app", "", "kind = 'sharedlib'");
    let error = failure(project.hut().env("CC", &ftlc).output().unwrap());
    assert!(
        error.contains("FTLC cannot build shared libraries"),
        "{error}"
    );

    project.write(
        "impl/value.cpp",
        "extern \"C\" int archive_value() { return 8; }",
    );
    project.configure("value", "", "kind = 'staticlib'\nsources = ['impl']");
    build();
    project.write(
        "consumer.c",
        "int archive_value(void); int main(void) { return archive_value(); }",
    );
    run(project
        .command(&ftlc)
        .args(["-o", "consumer", "consumer.c", "target/debug/libvalue.a"]));
    assert_eq!(project.exit_code("./consumer"), 8);

    project.write("native.c", "int native(void) { return 5; }");
    run(project
        .command("gcc")
        .args(["-c", "native.c", "-o", "native.o"]));
    run(project
        .command("ar")
        .args(["rcs", "libnative.a", "native.o"]));
    project.write(
        "src/main.c",
        "int native(void); int main(void) { return native(); }",
    );
    project.configure("app", "", "extra_ldflags = ['libnative.a']");
    let error = failure(project.hut().env("CC", &ftlc).output().unwrap());
    assert!(
        error.contains("Rebuild these inputs with FTLC") && error.contains("native compiler"),
        "{error}"
    );
    assert_eq!(project.exit_code("./target/debug/app"), 4);
}

#[test]
fn rebuilds_when_an_optional_header_appears_or_disappears() {
    let project = Project::new();
    project.configure(
        "app",
        "",
        "compiler = 'gcc'\nextra-cflags = ['@includes.rsp']",
    );
    project.write("includes.rsp", "-Ioverlay -Ivendor");
    project.write(
        "src/main.c",
        r#"
#include <probe.h>
#if __has_include("optional.h")
#include "optional.h"
#else
#define OPTIONAL 0
#endif
int main(void) { return NEXT + OPTIONAL; }
"#,
    );
    project.write(
        "overlay/probe.h",
        r#"
#if __has_include_next(<probe.h>)
#include_next <probe.h>
#else
#define NEXT 0
#endif
"#,
    );
    project.build();
    assert_eq!(project.exit_code("./target/debug/app"), 0);
    assert!(project.build().contains("Skipped"));

    project.write("vendor/probe.h", "#define NEXT 10");
    project.build();
    assert_eq!(project.exit_code("./target/debug/app"), 10);

    project.write("src/optional.h", "#define OPTIONAL 7");
    project.build();
    assert_eq!(project.exit_code("./target/debug/app"), 17);
    assert!(project.build().contains("Skipped"));

    fs::remove_file(project.root().join("vendor/probe.h")).unwrap();
    project.build();
    assert_eq!(project.exit_code("./target/debug/app"), 7);
}

#[test]
fn rebuilds_after_a_compile_response_file_changes() {
    let project = Project::new();
    project.configure(
        "app",
        "",
        "compiler = 'gcc'\nextra-cflags = ['@compile.rsp']",
    );
    project.write("compile.rsp", "@nested.rsp");
    project.write("nested.rsp", "-DVALUE=7");
    project.write("src/main.c", "int main(void) { return VALUE; }");
    project.build();
    assert_eq!(project.exit_code("./target/debug/app"), 7);
    assert!(project.build().contains("Skipped"));

    project.write("nested.rsp", "-DVALUE=8");
    project.build();
    assert_eq!(project.exit_code("./target/debug/app"), 8);
}

#[cfg(target_os = "linux")]
#[test]
fn relinks_when_scripts_and_link_response_files_change() {
    let project = Project::new();
    project.write(
        "src/main.c",
        r#"
#include <stdint.h>
extern char value;
int main(void) { return (int)(uintptr_t)&value; }
"#,
    );
    for args in [
        "'-T', 'layout.ld'",
        "'-Tlayout.ld'",
        "'-Wl,-T,layout.ld'",
        "'-Wl,-Tlayout.ld'",
        "'--script=layout.ld'",
        "'--script', 'layout.ld'",
        "'@link.rsp'",
        "'-Wl,@link.rsp'",
    ] {
        project.configure(
            "app",
            "",
            &format!("compiler = 'gcc'\nextra-ldflags = ['-no-pie', {args}]"),
        );
        project.write("layout.ld", "SECTIONS { value = 11; } INSERT AFTER .text;");
        project.write("link.rsp", "-T layout.ld");
        project.build();
        assert_eq!(project.exit_code("./target/debug/app"), 11, "{args}");
        project.write("layout.ld", "SECTIONS { value = 22; } INSERT AFTER .text;");
        let output = project.build();
        assert!(
            output.contains("Linking") && !output.contains("Compiling"),
            "{args}: {output}"
        );
        assert_eq!(project.exit_code("./target/debug/app"), 22, "{args}");
    }

    project.write("other.ld", "SECTIONS { value = 33; } INSERT AFTER .text;");
    project.write("link.rsp", "-T other.ld");
    let output = project.build();
    assert!(
        output.contains("Linking") && !output.contains("Compiling"),
        "{output}"
    );
    assert_eq!(project.exit_code("./target/debug/app"), 33);
    assert!(project.build().contains("Skipped"));
}

#[test]
fn keeps_system_dependencies_with_user_dependency_flags() {
    for mode in ["-MMD", "-MM"] {
        let project = Project::new();
        project.configure(
            "app",
            "",
            &format!("compiler = 'gcc'\nextra-cflags = ['{mode}']"),
        );
        project.write("system/value.h", "#define VALUE 11");
        project.write(
            "src/main.c",
            "#include <value.h>\nint main(void) { return VALUE; }",
        );
        let build = || run(project.hut().env("C_INCLUDE_PATH", "system"));
        build();
        assert_eq!(project.exit_code("./target/debug/app"), 11);
        assert!(build().contains("Skipped"));

        project.write("system/value.h", "#define VALUE 22");
        build();
        assert_eq!(project.exit_code("./target/debug/app"), 22);
    }
}

#[test]
fn rebuilds_same_size_inputs_with_preserved_mtime() {
    let project = Project::new();
    project.configure("app", "", "compiler = 'gcc'");
    project.write(
        "src/main.c",
        "#include \"value.h\"\nint main(void) { return VALUE + 1; }",
    );
    project.write("src/value.h", "#define VALUE 1");
    project.build();
    assert_eq!(project.exit_code("./target/debug/app"), 2);

    for (path, replacement, expected) in [
        ("src/value.h", "#define VALUE 2", 3),
        (
            "src/main.c",
            "#include \"value.h\"\nint main(void) { return VALUE + 3; }",
            5,
        ),
    ] {
        let file = project.root().join(path);
        let original = file.metadata().unwrap();
        assert_eq!(original.len(), replacement.len() as u64);
        project.write(path, replacement);
        fs::File::open(&file)
            .unwrap()
            .set_modified(original.modified().unwrap())
            .unwrap();
        project.build();
        assert_eq!(project.exit_code("./target/debug/app"), expected);
    }
}

#[test]
fn rebuilds_when_source_date_epoch_changes() {
    let project = Project::new();
    project.configure("app", "", "compiler = 'gcc'");
    project.write(
        "src/main.c",
        "#include <stdio.h>\nint main(void) { puts(__TIME__); }",
    );
    let build = |epoch| run(project.hut().env("SOURCE_DATE_EPOCH", epoch));
    build("1");
    assert_eq!(
        run(&mut project.command("./target/debug/app")).trim(),
        "00:00:01"
    );
    build("61");
    assert_eq!(
        run(&mut project.command("./target/debug/app")).trim(),
        "00:01:01"
    );
}

#[cfg(target_os = "linux")]
#[test]
fn namespaced_headers_and_inherited_ldflags_work_with_dependency_archives() {
    let project = Project::new();
    let dep = Project::new();
    dep.configure("mathdep", "includes = ['include']", "extra-ldflags = ['-Wl,--as-needed', '-lm']\n[[libraries]]\nname = 'mathdep'\nsources = ['src/lib.c']");
    dep.write("include/value.h", "double value(double input);");
    dep.write(
        "src/lib.c",
        "#include <math.h>\ndouble value(double input) { return cos(input); }",
    );
    project.configure("app", "", "compiler = 'gcc'\n[dependencies]\nmathdep = '*'");
    project.write(
        "src/main.c",
        "#include <mathdep/value.h>\nint main(void) { return value(0.0) != 1.0; }",
    );
    run(project
        .command(env!("CARGO_BIN_EXE_hut"))
        .arg("link")
        .arg(dep.root())
        .env("XDG_CONFIG_HOME", project.root().join("config"))
        .env("XDG_CACHE_HOME", project.root().join("cache")));
    project.build();
    assert_eq!(project.exit_code("./target/debug/app"), 0);
}

#[test]
fn infers_versioned_cpp_drivers_for_paths_and_wrapper_commands() {
    use std::os::unix::fs::PermissionsExt;

    let project = Project::new();
    for (cc, cxx) in [("gcc-16", "g++-16"), ("clang-23", "clang++-23")] {
        project.write(cc, "#!/bin/sh\nexec gcc \"$@\"\n");
        project.write(cxx, "#!/bin/sh\nexec g++ -DSELECTED=7 \"$@\"\n");
        for name in [cc, cxx] {
            fs::set_permissions(project.root().join(name), fs::Permissions::from_mode(0o755))
                .unwrap();
        }
        let cc = project.root().join(cc);
        project.configure(
            "app",
            "",
            "compiler = 'auto'\nsources = ['src/main.CPP', 'src/value.CC', 'src/other.CXX']",
        );
        project.write("src/main.CPP", "#include <string>\nint value(); int other(); int main() { return std::stoi(std::to_string(value() + other())); }");
        project.write("src/value.CC", "int value() { return SELECTED; }");
        project.write("src/other.CXX", "int other() { return 1; }");
        run(project.hut().args(["--compiler", cc.to_str().unwrap()]));
        assert_eq!(project.exit_code("./target/debug/app"), 8);
        run(project
            .hut()
            .args(["--compiler", "auto"])
            .env("CC", format!("env \"{}\" -pipe", cc.display())));
        assert_eq!(project.exit_code("./target/debug/app"), 8);
    }
}

#[test]
fn uses_cc_arguments_and_reports_warnings_with_an_iso_c_standard() {
    let project = Project::new();
    project.configure("app", "", "compiler = 'auto'\nc-standard = 'iso9899:1999'");
    project.write(
        "src/main.c",
        "int main(void) { int unused; return MARKER; }",
    );
    let output = project
        .hut()
        .env("CC", "gcc -DMARKER=7 -pipe")
        .output()
        .unwrap();
    assert!(output.status.success(), "{output:?}");
    assert!(String::from_utf8_lossy(&output.stderr).contains("unused variable"));
    assert_eq!(project.exit_code("./target/debug/app"), 7);
}

#[test]
fn linker_flags_do_not_affect_single_file_compilation() {
    let project = Project::new();
    project.configure(
        "app",
        "",
        "compiler = 'gcc'\nextra-ldflags = ['-DLINK_ONLY']",
    );
    project.write(
        "src/main.c",
        "#ifdef LINK_ONLY\n#error linker arguments reached the compiler\n#endif\nint main(void) { return 7; }",
    );
    project.build();
    assert_eq!(project.exit_code("./target/debug/app"), 7);
    assert!(project.build().contains("Skipped"));
}

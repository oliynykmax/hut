use hut::HutConfig;
use std::fs;
use std::process::Command;

#[test]
fn edits_keep_user_settings_comments_and_aliases() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("hut.toml");
    let original = r#"# Keep this file readable
[package]
name = 'app'
version = '0.1.0'

[build]
compiler  = 'clang' # supported locally
opt-level = 3
include-dirs = ['headers']
sources = ['src/only.c']
my-custom-flag = true

[dev-dependencies]
old = '1.0'
keep = '2.0' # CI

[workspace]
members = [
  "one", # first
]

[tool.external]
key = 'custom'
"#;
    fs::write(&path, original).unwrap();
    let mut config = HutConfig::load(&path).unwrap();
    config.build.compiler = "ftlc".into();
    config.save(&path).unwrap();
    assert_eq!(
        fs::read_to_string(&path).unwrap(),
        original.replace("'clang'", "\"ftlc\"")
    );
    config.test_dependencies.remove("old");
    config.test_dependencies.insert("new".into(), "*".into());
    config.workspace.members.push("two".into());
    config.save(&path).unwrap();
    let edited = fs::read_to_string(&path).unwrap();
    assert!(edited.contains("[dev-dependencies]"));
    assert!(edited.contains("keep = '2.0' # CI"));
    assert!(edited.contains("# first"));
    let loaded = HutConfig::load(&path).unwrap();
    assert_eq!(loaded.test_dependencies, config.test_dependencies);
    assert_eq!(loaded.workspace.members, ["one", "two"]);
}

#[test]
fn setting_compiler_adds_only_that_setting() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("hut.toml");
    fs::write(&path, "[package]\nname = 'demo'\nversion = '1'\n").unwrap();
    HutConfig::save_compiler(&path, "/some/tools/clang-21").unwrap();
    let saved = fs::read_to_string(&path).unwrap();
    assert!(
        saved.ends_with("[build]\ncompiler = \"/some/tools/clang-21\"\n"),
        "{saved}"
    );
    assert!(!saved.contains("dependencies"));
}

#[test]
#[cfg(unix)]
fn build_preserves_manifest_edits_made_while_compiling() {
    use std::os::unix::fs::PermissionsExt;

    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let manifest = root.join("hut.toml");
    let original =
        "[package]\nname = 'demo'\nversion = '1'\n[build]\n'compiler'  = 'auto' # preferred\n";
    let edited = format!("{original}\n[workspace]\nmembers = ['member'] # local workspace\n");
    fs::write(&manifest, original).unwrap();
    fs::write(root.join("edited.toml"), &edited).unwrap();
    fs::create_dir(root.join("src")).unwrap();
    fs::write(root.join("src/main.c"), "int main(void) { return 0; }\n").unwrap();
    let tools = root.join("tools");
    fs::create_dir(&tools).unwrap();
    let wrapper = tools.join("gcc");
    fs::write(
        &wrapper,
        "#!/bin/sh\nfor arg do\n  if [ \"$arg\" = -c ]; then cp edited.toml hut.toml; break; fi\ndone\nexec \"$REAL_GCC\" \"$@\"\n",
    )
    .unwrap();
    fs::set_permissions(&wrapper, fs::Permissions::from_mode(0o755)).unwrap();
    let path = std::env::var_os("PATH").unwrap();
    let gcc = std::env::split_paths(&path)
        .map(|dir| dir.join("gcc"))
        .find(|path| path.is_file())
        .unwrap();
    let wrapped_path =
        std::env::join_paths(std::iter::once(tools).chain(std::env::split_paths(&path))).unwrap();
    let build = Command::new(env!("CARGO_BIN_EXE_hut"))
        .current_dir(root)
        .env("PATH", wrapped_path)
        .env("REAL_GCC", gcc)
        .args(["build", "--compiler", "gcc"])
        .output()
        .unwrap();
    assert!(build.status.success(), "{build:?}");
    assert_eq!(
        fs::read_to_string(&manifest).unwrap(),
        edited.replace("'auto'", "\"gcc\"")
    );
}

#[test]
fn workspace_add_rejects_regular_files_without_changing_the_manifest() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let manifest = root.join("hut.toml");
    let original = "[package]\nname = 'demo'\nversion = '1'\n";
    fs::write(&manifest, original).unwrap();
    fs::write(root.join("notes.txt"), "not a member").unwrap();
    let output = Command::new(env!("CARGO_BIN_EXE_hut"))
        .current_dir(root)
        .args(["workspace", "add", "notes.txt"])
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(1), "{output:?}");
    assert_eq!(fs::read_to_string(&manifest).unwrap(), original);
}

#[test]
fn nested_build_uses_manifest_root() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    fs::write(
        root.join("hut.toml"),
        "[package]\nname = 'demo'\nversion = '1'\n",
    )
    .unwrap();
    fs::create_dir_all(root.join("src/nested")).unwrap();
    fs::write(root.join("src/main.c"), "int main(void) { return 0; }").unwrap();
    let build = Command::new(env!("CARGO_BIN_EXE_hut"))
        .current_dir(root.join("src/nested"))
        .arg("build")
        .output()
        .unwrap();
    assert!(
        build.status.success(),
        "{}",
        String::from_utf8_lossy(&build.stderr)
    );
    assert!(root.join("target/debug/demo").is_file());
    assert!(!root.join("src/nested/target").exists());
}

#[test]
#[cfg(unix)]
fn workspace_runs_remaining_members_and_returns_failure() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    fs::write(
        root.join("hut.toml"),
        "[package]\nname='app'\nversion='1'\n[workspace]\nmembers=['one','two']\n",
    )
    .unwrap();
    for member in ["one", "two"] {
        fs::create_dir(root.join(member)).unwrap();
    }
    let run = |cmd: &[&str]| {
        Command::new(env!("CARGO_BIN_EXE_hut"))
            .current_dir(root)
            .args(["workspace", "run"])
            .args(cmd)
            .output()
            .unwrap()
    };
    let failed = run(&["sh", "--", "-c", "touch ran && test \"${PWD##*/}\" = two"]);
    assert!(root.join("two/ran").exists());
    assert!(!failed.status.success());
    assert!(!run(&["this-command-does-not-exist-hut"]).status.success());
    assert!(run(&["true"]).status.success());
}

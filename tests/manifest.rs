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
    let mut config = HutConfig::load(&path).unwrap();
    config.build.compiler = "gcc".into();
    config.save(&path).unwrap();
    let saved = fs::read_to_string(&path).unwrap();
    assert!(saved.ends_with("[build]\ncompiler = \"gcc\"\n"), "{saved}");
    assert!(!saved.contains("dependencies"));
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

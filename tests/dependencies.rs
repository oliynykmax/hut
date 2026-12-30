use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

use hut::lockfile::Lockfile;
use tempfile::TempDir;

struct Fixture {
    root: TempDir,
    project: PathBuf,
    index: PathBuf,
    cache: PathBuf,
}

impl Fixture {
    fn new(index: &str) -> Self {
        let root = tempfile::tempdir().unwrap();
        let project = root.path().join("app");
        let index_path = root.path().join("config/hut/packages.toml");
        let cache = root.path().join("cache/hut/cache");
        fs::create_dir_all(&project).unwrap();
        fs::create_dir_all(index_path.parent().unwrap()).unwrap();
        fs::create_dir_all(root.path().join("repos")).unwrap();
        fs::write(&index_path, index).unwrap();

        let fixture = Self {
            root,
            project,
            index: index_path,
            cache,
        };
        let rewrite = format!(
            "url.file://{}/repos/.insteadOf",
            fixture.root.path().display()
        );
        fixture.git(
            fixture.root.path(),
            &[
                "config",
                "--global",
                &rewrite,
                "https://github.com/fixtures/",
            ],
        );
        fixture
    }

    fn isolate(&self, command: &mut Command) {
        command
            .env("HOME", self.root.path())
            .env(
                "XDG_CONFIG_HOME",
                self.index.parent().unwrap().parent().unwrap(),
            )
            .env("XDG_CACHE_HOME", self.root.path().join("cache"))
            .env("GIT_CONFIG_GLOBAL", self.root.path().join("gitconfig"))
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_ALLOW_PROTOCOL", "file")
            .env("CARGO_TERM_COLOR", "never")
            .env_remove("CC")
            .env_remove("CXX");
    }

    fn git(&self, dir: &Path, args: &[&str]) -> String {
        let mut command = Command::new("git");
        self.isolate(&mut command);
        let output = command
            .current_dir(dir)
            .args([
                "-c",
                "user.name=Hut Fixture",
                "-c",
                "user.email=hut@example.invalid",
            ])
            .args(args)
            .output()
            .unwrap();
        assert!(output.status.success(), "git {args:?}: {}", stderr(&output));
        String::from_utf8(output.stdout).unwrap().trim().to_owned()
    }

    fn repo(&self, name: &str) -> PathBuf {
        let path = self.root.path().join("repos").join(format!("{name}.git"));
        fs::create_dir(&path).unwrap();
        self.git(&path, &["init", "-q", "-b", "trunk"]);
        path
    }

    fn commit(&self, repo: &Path) -> String {
        self.git(repo, &["add", "."]);
        self.git(repo, &["commit", "-qm", "fixture"]);
        self.git(repo, &["rev-parse", "HEAD"])
    }

    fn manifest(&self, rest: &str) {
        fs::write(
            self.project.join("hut.toml"),
            format!("[package]\nname = \"app\"\nversion = \"1.0.0\"\n{rest}"),
        )
        .unwrap();
    }

    fn command(&self, args: &[&str]) -> Command {
        let mut command = Command::new(env!("CARGO_BIN_EXE_hut"));
        self.isolate(&mut command);
        command.current_dir(&self.project).args(args);
        command
    }

    fn hut(&self, args: &[&str]) -> Output {
        self.command(args).output().unwrap()
    }

    fn success(&self, args: &[&str]) -> String {
        let output = self.hut(args);
        assert!(output.status.success(), "hut {args:?}: {}", stderr(&output));
        String::from_utf8(output.stdout).unwrap()
    }

    fn failure(&self, args: &[&str], message: &str) {
        let output = self.hut(args);
        assert!(
            !output.status.success(),
            "hut {args:?} unexpectedly succeeded"
        );
        assert!(
            stderr(&output).contains(message),
            "hut {args:?} expected {message:?}: {}",
            stderr(&output)
        );
    }

    fn lock(&self) -> Lockfile {
        Lockfile::load(&self.project.join("hut.lock")).unwrap()
    }
}

fn stderr(output: &Output) -> String {
    String::from_utf8_lossy(&output.stderr).into_owned()
}

fn linked_library(name: &str, file: &str, source: &str, main: &str) -> (Fixture, PathBuf) {
    let fixture = Fixture::new("[packages]");
    let linked = fixture.root.path().join(name);
    fs::create_dir_all(linked.join("src")).unwrap();
    fs::write(
        linked.join("hut.toml"),
        format!("[package]\nname='{name}'\nversion='1.2.3'\n[build]\nkind='staticlib'\n"),
    )
    .unwrap();
    fs::write(linked.join("src").join(file), source).unwrap();
    fixture.manifest(&format!("[dependencies]\n{name}='*'\n"));
    fs::write(fixture.project.join("main.c"), main).unwrap();
    fixture.success(&["link", linked.to_str().unwrap()]);
    (fixture, linked)
}

#[test]
fn dependency_cpp_runtime_is_linked_for_c_clients_even_on_cache_hits() {
    let (fixture, _) = linked_library(
        "cppimpl",
        "impl.cpp",
        "#include <iostream>\nextern \"C\" void show(){std::cout << \"cpp-runtime\" << std::endl;}\n",
        "void show(void); int main(void){show();return 0;}",
    );
    for _ in 0..2 {
        assert!(fixture.success(&["run"]).contains("cpp-runtime"));
        fixture.success(&["clean"]);
    }
}

#[test]
fn dependency_cache_tracks_compiler_include_environment() {
    let (fixture, _) = linked_library(
        "envlib",
        "lib.c",
        "#include <envheader.h>\nint value(void){return VALUE;}",
        "#include <stdio.h>\nint value(void); int main(void){printf(\"result=%d\\n\",value());}",
    );
    for (variable, value) in [("CPATH", 7), ("CPATH", 8), ("C_INCLUDE_PATH", 9)] {
        let dir = fixture.root.path().join("headers with spaces");
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join("envheader.h"), format!("#define VALUE {value}\n")).unwrap();
        let output = fixture
            .command(&["run"])
            .env(variable, &dir)
            .output()
            .unwrap();
        assert!(output.status.success(), "{}", stderr(&output));
        let stdout = String::from_utf8_lossy(&output.stdout);
        assert!(stdout.contains(&format!("result={value}")), "{stdout}");
    }
}

#[test]
fn relative_include_paths_in_shared_cache_are_project_specific() {
    let (fixture, _) = linked_library(
        "envlib",
        "lib.c",
        "#include <envheader.h>\nint value(void){return VALUE;}",
        "int value(void); int main(void){return value();}",
    );
    for value in [71, 82] {
        let project = fixture.root.path().join(value.to_string());
        fs::create_dir_all(project.join("headers")).unwrap();
        for file in ["main.c", "hut.toml"] {
            fs::copy(fixture.project.join(file), project.join(file)).unwrap();
        }
        fs::write(
            project.join("headers/envheader.h"),
            format!("#define VALUE {value}\n"),
        )
        .unwrap();
        let output = fixture
            .command(&["build"])
            .current_dir(&project)
            .env("CPATH", "headers")
            .output()
            .unwrap();
        assert!(output.status.success(), "{}", stderr(&output));
        assert_eq!(
            Command::new(project.join("target/debug/app"))
                .status()
                .unwrap()
                .code(),
            Some(value)
        );
    }
}

#[test]
fn package_listing_shows_cached_tags_and_local_versions() {
    let fixture = Fixture::new(INDEX);
    let demo = fixture.repo("demo");
    fixture.manifest("[dependencies]\ndemo='^1'\n");
    for tag in ["v1.0.0", "v1.1.0"] {
        fs::write(demo.join("value.h"), tag).unwrap();
        fixture.commit(&demo);
        fixture.git(&demo, &["tag", tag]);
        fixture.success(&["update"]);
    }
    let linked = fixture.root.path().join("local");
    fs::create_dir(&linked).unwrap();
    fs::write(
        linked.join("hut.toml"),
        "[package]\nname='local'\nversion='2.3.4'\n",
    )
    .unwrap();
    fixture.success(&["link", linked.to_str().unwrap()]);
    let listing = fixture.success(&["pm", "ls"]);
    assert!(
        listing.lines().any(|line| line.contains("demo")
            && line.contains("v1.0.0")
            && line.contains("v1.1.0")),
        "{listing}"
    );
    assert!(
        listing.lines().any(|line| line.contains("local")
            && line.contains("2.3.4")
            && line.contains("linked")),
        "{listing}"
    );
    assert!(
        !listing.contains("(git)") && !listing.contains("builds"),
        "{listing}"
    );
}

#[test]
fn dev_rebuilds_after_external_linked_source_changes() {
    use std::time::{Duration, Instant};
    struct Watcher(std::process::Child);
    impl Drop for Watcher {
        fn drop(&mut self) {
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }
    let (fixture, lib) = linked_library(
        "sibling",
        "lib.c",
        "int value(void){return 11;}",
        "int value(void); int main(void){return value();}",
    );
    fixture.success(&["build"]);
    let binary = fixture.project.join("target/debug/app");
    assert_eq!(Command::new(&binary).status().unwrap().code(), Some(11));
    let log = fixture.root.path().join("dev.log");
    let mut child = Watcher(
        fixture
            .command(&["dev"])
            .stdout(fs::File::create(&log).unwrap())
            .spawn()
            .unwrap(),
    );
    let timeout = Instant::now() + Duration::from_secs(10);
    let mut edited = false;
    while Instant::now() < timeout {
        assert!(child.0.try_wait().unwrap().is_none());
        if !edited
            && fs::read_to_string(&log)
                .unwrap()
                .contains("Watching for changes")
        {
            fs::write(lib.join("src/lib.c"), "int value(void){return 22;}").unwrap();
            edited = true;
        }
        if edited && Command::new(&binary).status().unwrap().code() == Some(22) {
            return;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    panic!(
        "watch did not rebuild: {}",
        fs::read_to_string(&log).unwrap()
    );
}

const INDEX: &str = "[packages.demo]\nrepo = \"fixtures/demo\"\n";

#[test]
fn rejects_invalid_and_unmatched_constraints_but_uses_default_branch_when_unconstrained() {
    let fixture = Fixture::new(INDEX);
    let repo = fixture.repo("demo");
    fs::write(repo.join("value.h"), "#define VALUE 11\n").unwrap();
    let commit = fixture.commit(&repo);

    fixture.manifest("[dependencies]\ndemo = \"broken requirement\"\n");
    fixture.failure(&["install"], "invalid version constraint");
    fixture.manifest("[dependencies]\ndemo = \"^9\"\n");
    fixture.failure(&["install"], "Version not found");

    fixture.manifest("[dependencies]\ndemo = \"*\"\n");
    fixture.success(&["install"]);
    assert_eq!(fixture.lock().get("demo").unwrap().source, commit);
}

#[test]
fn checks_all_transitive_requirements_and_chooses_a_common_version() {
    let fixture = Fixture::new(
        "[packages.bridge]\nrepo = \"fixtures/bridge\"\n[packages.demo]\nrepo = \"fixtures/demo\"\n",
    );
    let demo = fixture.repo("demo");
    fs::write(demo.join("value.h"), "1").unwrap();
    fixture.commit(&demo);
    fixture.git(&demo, &["tag", "v1.0.0"]);
    fs::write(demo.join("value.h"), "2").unwrap();
    fixture.commit(&demo);
    fixture.git(&demo, &["tag", "v2.0.0"]);

    let bridge = fixture.repo("bridge");
    fs::write(
        bridge.join("hut.toml"),
        "[package]\nname = \"bridge\"\nversion = \"1.0.0\"\n[dependencies]\ndemo = \"^1\"\n",
    )
    .unwrap();
    fixture.commit(&bridge);
    fixture.git(&bridge, &["tag", "v1.0.0"]);

    fixture.manifest("[dependencies]\nbridge = \"^1\"\ndemo = \"^2\"\n");
    fixture.failure(&["install"], "demo");
    assert!(!fixture.project.join("hut.lock").exists());

    fixture.manifest("[dependencies]\nbridge = \"^1\"\ndemo = \">=1\"\n");
    fixture.success(&["install"]);
    assert_eq!(fixture.lock().get("demo").unwrap().version, "v1.0.0");
}

#[test]
fn replays_annotated_tag_after_it_moves_and_checks_cached_content() {
    let fixture = Fixture::new(INDEX);
    let repo = fixture.repo("demo");
    fs::write(repo.join("value.h"), "#define VALUE 11\n").unwrap();
    let original = fixture.commit(&repo);
    fixture.git(&repo, &["tag", "-am", "release", "v1.0.0"]);
    fixture.manifest("[dependencies]\ndemo = \"^1\"\n");

    fixture.success(&["install"]);
    let lock = fixture.lock();
    let pin = lock.get("demo").unwrap();
    assert_eq!(pin.source, original);
    assert_eq!(pin.integrity.len(), 64);

    fs::write(repo.join("value.h"), "#define VALUE 22\n").unwrap();
    fixture.commit(&repo);
    fixture.git(&repo, &["tag", "-fam", "moved release", "v1.0.0"]);
    fixture.success(&["install"]);

    fs::remove_dir_all(&fixture.cache).unwrap();
    fixture.success(&["install"]);
    let replayed = fixture.lock();
    assert_eq!(replayed.get("demo").unwrap().source, original);
    assert_eq!(replayed.get("demo").unwrap().integrity, pin.integrity);
    let header = walkdir::WalkDir::new(&fixture.cache)
        .into_iter()
        .filter_map(Result::ok)
        .find(|entry| entry.file_name() == "value.h")
        .unwrap()
        .into_path();
    assert_eq!(fs::read_to_string(&header).unwrap(), "#define VALUE 11\n");

    fs::write(header, "#define VALUE 99\n").unwrap();
    fixture.failure(&["install"], "integrity");
}

#[test]
fn reports_and_updates_only_a_compatible_version() {
    let fixture = Fixture::new(INDEX);
    let repo = fixture.repo("demo");
    fs::write(repo.join("value.h"), "1").unwrap();
    fixture.commit(&repo);
    fixture.git(&repo, &["tag", "v1.0.0"]);
    fixture.manifest("[dependencies]\ndemo = \"^1\"\n");
    fixture.success(&["install"]);

    fs::write(repo.join("value.h"), "2").unwrap();
    let patch = fixture.commit(&repo);
    fixture.git(&repo, &["tag", "v1.0.1"]);
    fs::write(repo.join("value.h"), "3").unwrap();
    fixture.commit(&repo);
    fixture.git(&repo, &["tag", "v2.0.0"]);

    let outdated = fixture.success(&["outdated"]);
    assert!(outdated.contains("v1.0.0") && outdated.contains("v1.0.1"));
    assert!(!outdated.contains("v2.0.0"));
    fixture.success(&["update", "demo"]);
    assert_eq!(fixture.lock().get("demo").unwrap().source, patch);
    assert!(fixture.success(&["outdated"]).contains("up to date"));
}

#[test]
fn links_an_unindexed_library_with_live_headers_and_sources() {
    let fixture = Fixture::new("[packages]");
    let linked = fixture.root.path().join("local");
    fs::create_dir_all(linked.join("custom-include")).unwrap();
    fs::create_dir(linked.join("library")).unwrap();
    fs::write(
        linked.join("hut.toml"),
        "[package]\nname = \"local\"\nversion = \"1.0.0\"\n[build]\nkind = \"library\"\nsources = [\"library/*.c\"]\ninclude-dirs = [\"custom-include\"]\n",
    )
    .unwrap();
    fs::write(
        linked.join("custom-include/local.h"),
        "int local_value(void);\n",
    )
    .unwrap();
    let source = linked.join("library/value.c");
    fs::write(
        &source,
        "#include \"local.h\"\nint local_value(void) {return 11;}\n",
    )
    .unwrap();
    fixture.manifest("");
    fs::create_dir(fixture.project.join("src")).unwrap();
    fs::write(
        fixture.project.join("src/main.c"),
        "#include \"local.h\"\nint main(void) {return local_value();}\n",
    )
    .unwrap();

    fixture.success(&["link", linked.to_str().unwrap()]);
    fixture.success(&["add", "local"]);
    fixture.success(&["install"]);
    assert!(
        fixture
            .success(&["patch", "local"])
            .contains(linked.to_str().unwrap())
    );
    assert!(fixture.lock().get("local").is_none());
    fixture.success(&["build"]);
    let app = fixture.project.join("target/debug/app");
    assert_eq!(Command::new(&app).status().unwrap().code(), Some(11));

    fs::write(
        &source,
        "#include \"local.h\"\nint local_value(void) {return 22;}\n",
    )
    .unwrap();
    fixture.success(&["build"]);
    assert_eq!(Command::new(&app).status().unwrap().code(), Some(22));
    assert_eq!(fs::read_dir(&linked).unwrap().count(), 3);

    let manifest = linked.join("hut.toml");
    let text = fs::read_to_string(&manifest).unwrap();
    fs::write(&manifest, text.replace("library/*.c", "library")).unwrap();
    fixture.success(&["build"]);
    assert_eq!(Command::new(&app).status().unwrap().code(), Some(22));

    fixture.success(&["unlink", "local"]);
    fixture.failure(&["install"], "local");
}

#[test]
fn temporary_link_preserves_git_pins_and_their_transitive_versions() {
    let fixture = Fixture::new(&format!(
        "{INDEX}[packages.bridge]\nrepo = \"fixtures/bridge\"\n"
    ));
    let demo = fixture.repo("demo");
    let bridge = fixture.repo("bridge");
    fs::write(
        demo.join("hut.toml"),
        "[package]\nname = 'demo'\nversion = '1.0.0'\n[dependencies]\nbridge = '^1'\n",
    )
    .unwrap();
    fs::write(demo.join("demo.h"), "#define DEMO 10\n").unwrap();
    fixture.commit(&demo);
    fixture.git(&demo, &["tag", "v1.0.0"]);
    fs::write(bridge.join("bridge.h"), "#define BRIDGE 1\n").unwrap();
    fixture.commit(&bridge);
    fixture.git(&bridge, &["tag", "v1.0.0"]);

    fixture.manifest("[dependencies]\ndemo = '^1'\n");
    fs::create_dir(fixture.project.join("src")).unwrap();
    fs::write(
        fixture.project.join("src/main.c"),
        "#include <demo.h>\n#include <bridge.h>\nint main(void) {return DEMO + BRIDGE;}\n",
    )
    .unwrap();
    let lock_path = fixture.project.join("hut.lock");
    let app = fixture.project.join("target/debug/app");
    fixture.success(&["build"]);
    assert_eq!(Command::new(&app).status().unwrap().code(), Some(11));
    let original = fs::read_to_string(&lock_path).unwrap();

    fs::write(demo.join("demo.h"), "#define DEMO 20\n").unwrap();
    fixture.commit(&demo);
    fixture.git(&demo, &["tag", "v1.1.0"]);
    fs::write(bridge.join("bridge.h"), "#define BRIDGE 2\n").unwrap();
    fixture.commit(&bridge);
    fixture.git(&bridge, &["tag", "v1.1.0"]);
    fs::write(bridge.join("bridge.h"), "#define BRIDGE 3\n").unwrap();
    fixture.commit(&bridge);
    fixture.git(&bridge, &["tag", "v2.0.0"]);

    let linked = fixture.root.path().join("local");
    fs::create_dir(&linked).unwrap();
    fs::write(
        linked.join("hut.toml"),
        "[package]\nname = 'demo'\nversion = '1.0.0'\n[dependencies]\nbridge = '^2'\n",
    )
    .unwrap();
    fs::write(linked.join("demo.h"), "#define DEMO 50\n").unwrap();
    fixture.success(&["link", linked.to_str().unwrap()]);
    fixture.success(&["install"]);
    fixture.success(&["update", "demo"]);
    fixture.success(&["update"]);
    fixture.success(&["build"]);
    assert_eq!(Command::new(&app).status().unwrap().code(), Some(53));
    let during_link = fs::read_to_string(&lock_path).unwrap();

    fixture.success(&["unlink", "demo"]);
    fixture.success(&["build"]);
    assert_eq!(Command::new(&app).status().unwrap().code(), Some(11));
    assert_eq!(during_link, original, "the link must leave the pins intact");
    assert_eq!(fs::read_to_string(lock_path).unwrap(), original);
}

#[test]
fn only_the_root_resolves_its_test_dependencies() {
    let fixture = Fixture::new(&format!(
        "{INDEX}[packages.harness]\nrepo = \"fixtures/harness\"\n"
    ));
    let demo = fixture.repo("demo");
    fs::write(
        demo.join("hut.toml"),
        "[package]\nname = 'demo'\nversion = '1.0.0'\n[dev-dependencies]\nprivate_test_runner = '*'\n",
    )
    .unwrap();
    fs::write(demo.join("demo.h"), "#define DEMO 10\n").unwrap();
    fixture.commit(&demo);

    let harness = fixture.repo("harness");
    fs::write(harness.join("harness.h"), "#define EXPECTED_DEMO 10\n").unwrap();
    fixture.commit(&harness);
    fixture.manifest("[dependencies]\ndemo = '*'\n[test-dependencies]\nharness = '*'\n");
    fs::create_dir(fixture.project.join("tests")).unwrap();
    fs::write(
        fixture.project.join("tests/check.c"),
        "#include <demo.h>\n#include <harness.h>\nint main(void) {return DEMO != EXPECTED_DEMO;}\n",
    )
    .unwrap();

    assert!(fixture.success(&["test"]).contains("PASS tests/check.c"));
    let lock = fixture.lock();
    assert!(lock.get("harness").is_some());
    assert!(lock.get("demo").unwrap().dependencies.is_empty());

    fixture.success(&["link", demo.to_str().unwrap()]);
    assert!(fixture.success(&["test"]).contains("PASS tests/check.c"));
}

#[test]
fn patch_uses_the_current_git_revision_without_overwriting_edits() {
    let fixture = Fixture::new(INDEX);
    let demo = fixture.repo("demo");
    fs::write(
        demo.join("hut.toml"),
        "[package]\nname = 'demo'\nversion = '0.1.0'\n",
    )
    .unwrap();
    fs::write(demo.join("value.h"), "#define VALUE 11\n").unwrap();
    fixture.commit(&demo);
    fixture.git(&demo, &["tag", "v1.0.0"]);
    fixture.manifest("[dependencies]\ndemo = '^1'\n");
    fixture.success(&["install"]);

    let patch_path = || {
        let output = fixture.success(&["patch", "demo"]);
        let path = output.lines().find(|line| line.starts_with("  ")).unwrap();
        PathBuf::from(path.trim())
    };
    let original = patch_path();
    let header = original.join("value.h");
    assert_eq!(fs::read_to_string(&header).unwrap(), "#define VALUE 11\n");
    fs::write(&header, "#define VALUE 99\n").unwrap();
    assert_eq!(patch_path(), original);
    assert_eq!(fs::read_to_string(&header).unwrap(), "#define VALUE 99\n");

    fs::write(demo.join("value.h"), "#define VALUE 22\n").unwrap();
    fixture.commit(&demo);
    fixture.git(&demo, &["tag", "-f", "v1.0.0"]);
    fixture.success(&["update", "demo"]);

    let updated = patch_path();
    assert_ne!(updated, original);
    assert_eq!(
        fs::read_to_string(updated.join("value.h")).unwrap(),
        "#define VALUE 22\n"
    );
    assert_eq!(fs::read_to_string(header).unwrap(), "#define VALUE 99\n");
    fixture.success(&["link", updated.to_str().unwrap()]);
    fixture.success(&["install"]);
}

#[test]
fn rejects_changed_transitive_inputs_without_falling_back_to_an_older_parent() {
    let fixture = Fixture::new(&format!(
        "{INDEX}[packages.bridge]\nrepo='fixtures/bridge'\n"
    ));
    let demo = fixture.repo("demo");
    fs::create_dir(demo.join("build")).unwrap();
    fs::write(demo.join("build/config.h"), "#define ORIGINAL 1").unwrap();
    fixture.commit(&demo);
    fixture.git(&demo, &["tag", "v1.0.0"]);
    let bridge = fixture.repo("bridge");
    fs::write(bridge.join("value.h"), "").unwrap();
    fixture.commit(&bridge);
    fixture.git(&bridge, &["tag", "v1.0.0"]);
    fs::write(
        bridge.join("hut.toml"),
        "[package]\nname='bridge'\nversion='1.1.0'\n[dependencies]\ndemo='^1'\n",
    )
    .unwrap();
    fixture.commit(&bridge);
    fixture.git(&bridge, &["tag", "v1.1.0"]);
    fixture.manifest("[dependencies]\nbridge='^1'\n");
    fixture.success(&["install"]);
    let header = walkdir::WalkDir::new(&fixture.cache)
        .into_iter()
        .filter_map(Result::ok)
        .find(|entry| entry.file_name() == "config.h")
        .unwrap()
        .into_path();
    fs::write(header, "#define ORIGINAL 0").unwrap();
    fixture.failure(&["install"], "integrity mismatch");
    assert_eq!(fixture.lock().get("bridge").unwrap().version, "v1.1.0");
}

#[test]
fn remote_manifest_scripts_do_not_run_as_local_recipes() {
    let fixture = Fixture::new(INDEX);
    let demo = fixture.repo("demo");
    fs::write(
        demo.join("hut.toml"),
        "[package]\nname='demo'\nversion='1.0.0'\n[scripts]\nbuild='exit 9'\n",
    )
    .unwrap();
    fixture.commit(&demo);
    fixture.manifest("[dependencies]\ndemo='*'\n");
    fixture.success(&["install"]);
}

#[test]
fn build_pins_and_links_libraries_before_their_transitive_dependencies() {
    let fixture = Fixture::new(&format!(
        "{INDEX}sources=['answer.c']\n[packages.wrapper]\nrepo='fixtures/wrapper'\nsources=['wrap.c']\n"
    ));
    let demo = fixture.repo("demo");
    fs::write(demo.join("answer.c"), "int answer(void){return 42;}").unwrap();
    fixture.commit(&demo);
    let wrapper = fixture.repo("wrapper");
    fs::write(
        wrapper.join("hut.toml"),
        "[package]\nname='wrapper'\nversion='1.0.0'\n[dependencies]\ndemo='*'\n",
    )
    .unwrap();
    fs::write(
        wrapper.join("wrap.c"),
        "int answer(void); int wrap(void){return answer();}",
    )
    .unwrap();
    fixture.commit(&wrapper);
    fixture.manifest("[dependencies]\nwrapper='*'\n");
    fs::write(
        fixture.project.join("main.c"),
        "int wrap(void); int main(void){return wrap()!=42;}",
    )
    .unwrap();
    fixture.success(&["run"]);
    assert_eq!(fixture.lock().packages.len(), 2);
}

#[cfg(unix)]
#[test]
fn custom_index_recipe_receives_both_selected_drivers() {
    let fixture = Fixture::new(&format!(
        r#"{INDEX}build = 'test "$CC" = gcc && test "$CXX" = g++'
"#
    ));
    let demo = fixture.repo("demo");
    fs::write(demo.join("value.h"), "").unwrap();
    fixture.commit(&demo);
    fixture.manifest("[build]\ncompiler='gcc'\n[dependencies]\ndemo='*'\n");
    let result = fixture
        .command(&["install"])
        .env("CC", "clang")
        .env("CXX", "clang++")
        .output()
        .unwrap();
    assert!(result.status.success(), "{}", stderr(&result));
}

#[test]
fn legacy_lock_upgrades_the_saved_tag_even_when_a_newer_release_exists() {
    let fixture = Fixture::new(INDEX);
    let demo = fixture.repo("demo");
    fs::write(demo.join("value.h"), "#define VALUE 11").unwrap();
    let original = fixture.commit(&demo);
    fixture.git(&demo, &["tag", "v1.0.0"]);
    fs::write(demo.join("value.h"), "#define VALUE 22").unwrap();
    fixture.commit(&demo);
    fixture.git(&demo, &["tag", "v1.1.0"]);
    fixture.manifest("[dependencies]\ndemo='^1'\n");
    fs::write(
        fixture.project.join("hut.lock"),
        r#"
version = 1
[packages.demo]
name = "demo"
version = "v1.0.0"
source = "https://github.com/fixtures/demo.git"
resolved = "https://github.com/fixtures/demo.git"
integrity = ""
"#,
    )
    .unwrap();
    fixture.success(&["install"]);
    let lock = fixture.lock();
    assert_eq!(lock.version, 2);
    let pin = lock.get("demo").unwrap();
    assert_eq!(pin.source, original);
    assert_eq!(pin.integrity.len(), 64);
}

#[test]
fn installs_a_locked_manifest_after_its_custom_index_entry_is_removed() {
    let fixture = Fixture::new("[packages]");
    let demo = fixture.repo("demo");
    fs::write(
        demo.join("hut.toml"),
        "[package]\nname='demo'\nversion='1.0.0'\n",
    )
    .unwrap();
    fixture.commit(&demo);
    fixture.git(&demo, &["tag", "v1.0.0"]);
    let repo = format!("file://{}", demo.display());
    fs::write(&fixture.index, format!("[packages.demo]\nrepo={repo:?}\n")).unwrap();
    fixture.manifest("[dependencies]\ndemo='^1'\n");
    fixture.success(&["install"]);

    let original = fixture.lock();
    assert_eq!(original.get("demo").unwrap().resolved, repo);
    fs::rename(&demo, demo.with_extension("offline")).unwrap();
    fs::write(&fixture.index, "[packages]").unwrap();
    fixture.success(&["install"]);
    assert_eq!(fixture.lock(), original);
}

#[test]
fn backtracks_to_a_second_tag_on_the_same_commit() {
    let fixture = Fixture::new(&format!(
        "{INDEX}[packages.bridge]\nrepo='fixtures/bridge'\n"
    ));
    let demo = fixture.repo("demo");
    fs::write(demo.join("header.h"), "").unwrap();
    let commit = fixture.commit(&demo);
    fixture.git(&demo, &["tag", "v1.0.0"]);
    fixture.manifest("[dependencies]\ndemo='*'\n");
    fixture.success(&["install"]);

    fixture.git(&demo, &["tag", "v2.0.0"]);
    let bridge = fixture.repo("bridge");
    fs::write(
        bridge.join("hut.toml"),
        "[package]\nname='bridge'\nversion='1.0.0'\n[dependencies]\ndemo='^2'\n",
    )
    .unwrap();
    fixture.commit(&bridge);
    fixture.git(&bridge, &["tag", "v1.0.0"]);
    fixture.success(&["add", "bridge"]);
    let lock = fixture.lock();
    let pin = lock.get("demo").unwrap();
    assert_eq!(pin.version, "v2.0.0");
    assert_eq!(pin.source, commit);
}

#[test]
fn skips_a_cyclic_release_for_install_outdated_and_update() {
    let fixture = Fixture::new(&format!(
        "{INDEX}[packages.bridge]\nrepo='fixtures/bridge'\n"
    ));
    let demo = fixture.repo("demo");
    fs::write(demo.join("header.h"), "").unwrap();
    fixture.commit(&demo);
    fixture.git(&demo, &["tag", "v1.0.0"]);
    fixture.manifest("[dependencies]\ndemo='*'\n");
    fixture.success(&["install"]);
    let original = fixture.lock();

    let bridge = fixture.repo("bridge");
    fs::write(
        bridge.join("hut.toml"),
        "[package]\nname='bridge'\nversion='1.0.0'\n[dependencies]\ndemo='*'\n",
    )
    .unwrap();
    fixture.commit(&bridge);
    fixture.git(&bridge, &["tag", "v1.0.0"]);
    fs::write(
        demo.join("hut.toml"),
        "[package]\nname='demo'\nversion='2.0.0'\n[dependencies]\nbridge='^1'\n",
    )
    .unwrap();
    fixture.commit(&demo);
    fixture.git(&demo, &["tag", "v2.0.0"]);
    assert!(!fixture.success(&["outdated"]).contains("v2.0.0"));
    assert!(fixture.success(&["update", "demo"]).contains("unchanged"));
    assert_eq!(fixture.lock(), original);

    fs::remove_file(fixture.project.join("hut.lock")).unwrap();
    fixture.success(&["install"]);
    assert_eq!(fixture.lock(), original);
    fixture.manifest("[dependencies]\ndemo='^2'\n");
    fixture.failure(&["install"], "Dependency cycle");
}

#[test]
fn removing_an_unrelated_package_keeps_pins_behind_a_local_link() {
    let fixture = Fixture::new(&format!("{INDEX}[packages.extra]\nrepo='fixtures/extra'\n"));
    for name in ["demo", "extra"] {
        let repo = fixture.repo(name);
        fs::write(repo.join("header.h"), "").unwrap();
        fixture.commit(&repo);
        fixture.git(&repo, &["tag", "v1.0.0"]);
    }
    let linked = fixture.root.path().join("local");
    fs::create_dir(&linked).unwrap();
    fs::write(
        linked.join("hut.toml"),
        "[package]\nname='local'\nversion='1.0.0'\n[build-dependencies]\ndemo='*'\n",
    )
    .unwrap();
    fixture.success(&["link", linked.to_str().unwrap()]);
    fixture.manifest("");
    fixture.success(&["add", "local", "extra"]);
    let original = fixture.lock();
    fixture.success(&["remove", "extra"]);
    let lock = fixture.lock();
    assert_eq!(lock.get("demo"), original.get("demo"));
    assert!(lock.get("extra").is_none());
}

#[test]
fn namespaced_archives_link_both_packages_with_their_manifest_standards() {
    let fixture = Fixture::new(
        "[packages.'first/core']\nrepo='fixtures/first'\n[packages.'second/core']\nrepo='fixtures/second'\n",
    );
    for (name, filename, standard, source) in [
        (
            "first",
            "core.c",
            "c-standard='99'",
            "#if __STDC_VERSION__ != 199901L\n#error expected C99\n#endif\nint first(void){return 7;}",
        ),
        (
            "second",
            "core.cpp",
            "cpp-standard='20'",
            "#if __cplusplus != 202002L\n#error expected C++20\n#endif\nextern \"C\" int second(void){return 7;}",
        ),
    ] {
        let repo = fixture.repo(name);
        fs::write(
            repo.join("hut.toml"),
            format!("[package]\nname='{name}/core'\nversion='1.0.0'\n[build]\nkind='staticlib'\nsources=['{filename}']\n{standard}\n"),
        )
        .unwrap();
        fs::write(repo.join(filename), source).unwrap();
        fixture.commit(&repo);
        fixture.git(&repo, &["tag", "v1.0.0"]);
    }
    fixture.manifest("[dependencies]\n'first/core'='^1'\n'second/core'='^1'\n");
    fs::write(
        fixture.project.join("main.c"),
        "int first(void); int second(void); int main(void){return first()!=second();}",
    )
    .unwrap();
    fixture.success(&["run"]);
    fixture.success(&["clean"]);
    fixture.success(&["run"]);
}

#[test]
fn publish_prints_a_copyable_index_entry_for_a_dotted_name() {
    let fixture = Fixture::new("[packages]");
    fs::write(
        fixture.project.join("hut.toml"),
        "[package]\nname='docopt.cpp'\nversion='1.0.0'\n",
    )
    .unwrap();
    let output = fixture.success(&["publish"]);
    let snippet = output
        .lines()
        .filter_map(|line| line.strip_prefix("     "))
        .skip_while(|line| !line.starts_with('['))
        .collect::<Vec<_>>()
        .join("\n");
    let index: hut::index::PackagesIndex = toml::from_str(&snippet).unwrap();
    assert_eq!(
        index.find("docopt.cpp").unwrap().repo,
        "yourgithub/docopt.cpp"
    );
}

#[test]
fn upgrade_preserves_dirty_files_when_already_current() {
    let fixture = Fixture::new("[packages]");
    let upstream = fixture.repo("hut");
    let version = env!("CARGO_PKG_VERSION");
    fs::write(
        upstream.join("Cargo.toml"),
        format!("[package]\nname='hut'\nversion='{version}'\n"),
    )
    .unwrap();
    fs::write(upstream.join("tracked.txt"), "initial").unwrap();
    fixture.commit(&upstream);
    fixture.git(&upstream, &["branch", "-m", "main"]);
    let checkout = fixture.root.path().join(".hut");
    fixture.git(
        fixture.root.path(),
        &["clone", &format!("file://{}", upstream.display()), ".hut"],
    );
    fs::write(checkout.join("tracked.txt"), "local tracked edits").unwrap();
    fs::write(checkout.join("untracked.txt"), "local untracked edits").unwrap();
    assert!(
        fixture
            .success(&["upgrade"])
            .contains("already the latest version")
    );
    assert_eq!(
        fs::read_to_string(checkout.join("tracked.txt")).unwrap(),
        "local tracked edits"
    );
    assert_eq!(
        fs::read_to_string(checkout.join("untracked.txt")).unwrap(),
        "local untracked edits"
    );
    assert!(fixture.git(&checkout, &["stash", "list"]).is_empty());

    fs::write(
        upstream.join("Cargo.toml"),
        "[package]\nname='hut'\nversion='999.0.0'\n",
    )
    .unwrap();
    fixture.commit(&upstream);
    fixture.failure(&["upgrade"], "build failed");
    fixture.git(&checkout, &["stash", "apply"]);
    assert_eq!(
        fs::read_to_string(checkout.join("tracked.txt")).unwrap(),
        "local tracked edits"
    );
    assert_eq!(
        fs::read_to_string(checkout.join("untracked.txt")).unwrap(),
        "local untracked edits"
    );
}

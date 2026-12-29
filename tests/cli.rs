mod common;
mod smoke;

use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};

use tempfile::TempDir;

/// Isolated user state for one test: config, cache, and home dirs
struct Env {
    config: TempDir,
    cache: TempDir,
    home: TempDir,
}

impl Env {
    fn new() -> Self {
        let dir = || tempfile::tempdir().expect("temp dir");
        Self {
            config: dir(),
            cache: dir(),
            home: dir(),
        }
    }

    /// Runs the cadep binary with this env in the current directory; stdin is closed (not a
    /// terminal)
    fn run(&self, args: &[&str]) -> Output {
        self.command(args).output().expect("run cadep")
    }

    /// Runs the cadep binary like `run` and asserts exit code 0
    fn run_ok(&self, args: &[&str]) -> Output {
        let output = self.run(args);
        assert_eq!(code(&output), 0, "{args:?}: {}", stderr(&output));
        output
    }

    /// Runs the cadep binary with this env in working directory `dir`; stdin is closed
    fn run_in(&self, dir: &Path, args: &[&str]) -> Output {
        self.command_in(dir, args).output().expect("run cadep")
    }

    /// Runs the cadep binary like `run`, but the reader of stdout closes the pipe before the
    /// first row is written
    fn run_with_closed_stdout(&self, args: &[&str]) -> Output {
        let mut child = self.spawn(args);
        drop(child.stdout.take());
        child.wait_with_output().expect("wait for cadep")
    }

    /// Starts the cadep binary like `run`, with stdout and stderr piped
    fn spawn(&self, args: &[&str]) -> std::process::Child {
        self.command(args)
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .expect("run cadep")
    }

    /// The cadep binary with this env in the current directory; stdin is closed
    fn command(&self, args: &[&str]) -> Command {
        self.command_in(&std::env::current_dir().expect("current dir"), args)
    }

    /// The cadep binary with this env in working directory `dir`; stdin is closed
    fn command_in(&self, dir: &Path, args: &[&str]) -> Command {
        let mut command = Command::new(env!("CARGO_BIN_EXE_cadep"));
        command
            .args(args)
            .current_dir(dir)
            .env("CADEP_CONFIG_DIR", self.config.path())
            .env("CADEP_CACHE_DIR", self.cache.path())
            .env("CADEP_HOME_DIR", self.home.path())
            .env_remove("CLICOLOR_FORCE")
            .stdin(Stdio::null());
        common::isolate_git(&mut command);
        command
    }

    fn config_json(&self) -> serde_json::Value {
        let path = self.config.path().join("cadep.json");
        std::fs::read(&path)
            .map(|b| serde_json::from_slice(&b).expect("config json"))
            .unwrap_or(serde_json::Value::Null)
    }
}

fn stdout(o: &Output) -> String {
    String::from_utf8_lossy(&o.stdout).into_owned()
}

fn stderr(o: &Output) -> String {
    let text = String::from_utf8_lossy(&o.stderr).into_owned();
    // stderr is a pipe here: no ANSI color codes
    assert!(!text.contains('\x1b'), "{text}");
    text
}

fn code(o: &Output) -> i32 {
    o.status.code().unwrap_or(-1)
}

fn path_str(p: &Path) -> &str {
    p.to_str().expect("utf-8 path")
}

// files and target layout

/// Stored form of a target dir: canonical path without the Windows verbatim prefix
fn target_key(dir: &Path) -> String {
    let canonical = std::fs::canonicalize(dir).expect("canonical target");
    let key = path_str(&canonical);
    key.strip_prefix(r"\\?\").unwrap_or(key).to_owned()
}

/// Target dir with these empty coding agent folders
fn target_with(folders: &[&str]) -> TempDir {
    let target = tempfile::tempdir().expect("target dir");
    for folder in folders {
        std::fs::create_dir(target.path().join(folder)).expect("create coding agent folder");
    }
    target
}

/// Target dir with an empty `.claude` folder
fn claude_target() -> TempDir {
    target_with(&[".claude"])
}

/// Path of agent `name` in the `.claude` folder of `target`
fn agent_file(target: &TempDir, name: &str) -> PathBuf {
    let file = format!("{name}.md");
    target.path().join(".claude").join("agents").join(file)
}

/// Path of skill `name` in the `.claude` folder of `target`
fn skill_dir(target: &TempDir, name: &str) -> PathBuf {
    target.path().join(".claude").join("skills").join(name)
}

/// Bytes of the file at `path`
fn read(path: impl AsRef<Path>) -> Vec<u8> {
    let path = path.as_ref();
    std::fs::read(path).unwrap_or_else(|error| panic!("read {}: {error}", path.display()))
}

/// Sorted names of the entries of `dir`
fn names(dir: &Path) -> Vec<String> {
    let mut names: Vec<String> = std::fs::read_dir(dir)
        .expect("read dir")
        .map(|entry| {
            entry
                .expect("dir entry")
                .file_name()
                .to_string_lossy()
                .into_owned()
        })
        .collect();
    names.sort();
    names
}

/// Writes `files` (path, bytes) under `dir`, creating the dirs
fn write_files(dir: &Path, files: &[(&str, &[u8])]) {
    for (path, bytes) in files {
        let file = dir.join(path);
        std::fs::create_dir_all(file.parent().expect("file parent")).expect("create dir");
        std::fs::write(file, bytes).expect("write file");
    }
}

/// Runs git in `dir` and returns stdout
fn git_in(dir: &Path, args: &[&str]) -> String {
    let mut command = Command::new("git");
    let output = common::isolate_git(&mut command)
        .arg("-C")
        .arg(dir)
        .args(args)
        .output()
        .expect("run git");
    assert!(output.status.success(), "{}", stderr(&output));
    stdout(&output)
}

/// Content of a valid asset `name`, agent or skill
fn asset_md(name: &str) -> Vec<u8> {
    format!("---\nname: {name}\ndescription: does {name}\n---\n").into_bytes()
}

// config of the env

fn write_config(env: &Env, config: &serde_json::Value) {
    let bytes = serde_json::to_vec_pretty(config).expect("config json");
    std::fs::write(env.config.path().join("cadep.json"), bytes).expect("write config");
}

/// Commit of the first repo of the config
fn first_repo_commit(env: &Env) -> String {
    let config = env.config_json();
    config["repos"][0]["commit"]
        .as_str()
        .expect("repo commit")
        .to_owned()
}

/// Records of the first target in the config
fn first_records(env: &Env) -> Vec<serde_json::Value> {
    env.config_json()["targets"][0]["records"]
        .as_array()
        .expect("records")
        .clone()
}

/// `<kind> <name> <alias>` of each record of the first target
fn record_keys(env: &Env) -> Vec<String> {
    first_records(env)
        .iter()
        .map(|record| {
            let field = |key: &str| record[key].as_str().expect("record field");
            format!("{} {} {}", field("kind"), field("name"), field("alias"))
        })
        .collect()
}

/// `active` of the record named `name` in the first target of the config
fn is_active(env: &Env, name: &str) -> bool {
    let records = first_records(env);
    let record = records
        .iter()
        .find(|record| record["name"] == name)
        .expect("record");
    record["active"].as_bool().expect("active")
}

/// Config form of an active `claude-code` record
fn record_json(kind: &str, name: &str, alias: &str, path: &str, commit: &str) -> serde_json::Value {
    serde_json::json!({
        "coding_agent": "claude-code", "kind": kind, "name": name, "alias": alias,
        "path": path, "commit": commit, "active": true
    })
}

// expected output

const RELOAD_HINT: &str = "Run /reload-plugins";

/// Summary line of a run that deletes and updates nothing and has no warning
fn summary(written: usize, skipped: usize, errors: usize) -> String {
    summary_with_deleted(written, 0, skipped, errors)
}

/// Summary line of a run that updates nothing and has no warning
fn summary_with_deleted(written: usize, deleted: usize, skipped: usize, errors: usize) -> String {
    format!(
        "\ndone: {written} written, {deleted} deleted, 0 updated, {skipped} skipped, errors: {errors}, warnings: 0\n"
    )
}

/// Header line of a target command; `agents` is the list of coding agents
fn header(target: &Path, agents: &str) -> String {
    format!(
        "cadep \u{b7} {} \u{b7} coding agents: {agents}\n",
        target_key(target)
    )
}

/// Error reason of a target that has no coding agent folder
fn no_folder_reason(target: &Path) -> String {
    format!("no coding agent folder in {}", target_key(target))
}

/// Hint of `update` for new assets; `patterns` is empty or starts with a space
fn new_assets_hint(alias: &str, target: &Path, patterns: &str) -> String {
    format!(
        "new assets in {alias}: run cadep deploy {alias} '{}'{patterns}\n",
        target_key(target)
    )
}

// repo commands

/// Source with two valid assets (agent `foo`, skill `bar`) and one invalid agent (`bad`)
fn source_with_assets() -> (common::Source, String) {
    let source = common::Source::new();
    let commit = source.commit(
        &[
            (
                "agents/foo.md",
                b"---\nname: foo\ndescription: does foo\n---\n",
            ),
            ("agents/bad.md", b"no frontmatter\n"),
            (
                "skills/bar/SKILL.md",
                b"---\nname: bar\ndescription: does bar\n---\n",
            ),
        ],
        &[],
    );
    (source, commit)
}

#[test]
fn repo_add_then_list_shows_alias_and_counts() {
    let env = Env::new();
    let (source, commit) = source_with_assets();
    let added = env.run(&["repo", "add", "src", &source.url()]);
    assert_eq!(code(&added), 0, "{}", stderr(&added));
    let summary = format!(
        "added src at {}: skills=1 claude-code=1 grok-build=1 invalid=1",
        &commit[..7]
    );
    assert!(stderr(&added).contains(&summary), "{}", stderr(&added));
    assert_eq!(env.config_json()["repos"][0]["commit"], commit.as_str());

    let listed = env.run(&["repo", "list"]);
    assert_eq!(code(&listed), 0, "{}", stderr(&listed));
    let row = format!(
        "src\t{}\tHEAD\t{}\tskills=1 claude-code=1 grok-build=1\n",
        source.url(),
        &commit[..7]
    );
    assert_eq!(stdout(&listed), row);

    // the skills count stays separate: a source without agents shows `claude-code=0`
    let skills_only = common::Source::new();
    let skills_commit = skills_only.commit(
        &[
            (
                "skills/one/SKILL.md",
                b"---\nname: one\ndescription: does one\n---\n",
            ),
            (
                "skills/two/SKILL.md",
                b"---\nname: two\ndescription: does two\n---\n",
            ),
            ("skills/bad/SKILL.md", b"no frontmatter\n"),
        ],
        &[],
    );
    let added = env.run(&["repo", "add", "skills", &skills_only.url()]);
    assert_eq!(code(&added), 0, "{}", stderr(&added));
    let summary = format!(
        "added skills at {}: skills=2 claude-code=0 grok-build=0 invalid=1",
        &skills_commit[..7]
    );
    assert!(stderr(&added).contains(&summary), "{}", stderr(&added));

    let listed = env.run(&["repo", "list"]);
    assert_eq!(code(&listed), 0, "{}", stderr(&listed));
    let skills_row = format!(
        "skills\t{}\tHEAD\t{}\tskills=2 claude-code=0 grok-build=0\n",
        skills_only.url(),
        &skills_commit[..7]
    );
    assert_eq!(stdout(&listed), format!("{row}{skills_row}"));
}

#[test]
fn repo_add_of_an_existing_alias_fails() {
    let env = Env::new();
    let (source, _) = source_with_assets();
    env.run_ok(&["repo", "add", "src", &source.url()]);
    let config = env.config_json();

    let again = env.run(&["repo", "add", "src", &source.url()]);
    assert_eq!(code(&again), 1);
    assert!(stderr(&again).contains("alias `src` already exists"));
    assert_eq!(env.config_json(), config);
}

#[test]
fn repo_add_of_a_bad_alias_fails() {
    let env = Env::new();
    let (source, _) = source_with_assets();
    let added = env.run(&["repo", "add", "Bad_Alias", &source.url()]);
    assert_eq!(code(&added), 1);
    assert!(stderr(&added).contains("invalid alias `Bad_Alias`"));
    assert_eq!(env.config_json(), serde_json::Value::Null);
}

#[test]
fn repo_add_with_failed_fetch_leaves_config_unchanged() {
    let env = Env::new();
    let (source, _) = source_with_assets();
    env.run_ok(&["repo", "add", "src", &source.url()]);
    let config = env.config_json();

    // a git source: the git error of the fetch
    let missing = format!("{}-gone", source.url());
    let added = env.run(&["repo", "add", "other", &missing]);
    assert_eq!(code(&added), 1);
    assert!(stderr(&added).contains("fetch"), "{}", stderr(&added));
    assert_eq!(env.config_json(), config);
}

#[test]
fn repo_show_lists_valid_and_invalid_assets() {
    let env = Env::new();
    let (source, _) = source_with_assets();
    env.run_ok(&["repo", "add", "src", &source.url()]);

    let shown = env.run(&["repo", "show", "src"]);
    assert_eq!(code(&shown), 0, "{}", stderr(&shown));
    assert_eq!(
        stdout(&shown),
        "agent\tbad\tinvalid\tagents/bad.md\tno frontmatter\n\
         agent\tfoo\tclaude-code,grok-build\tagents/foo.md\n\
         skill\tbar\tshared\tskills/bar\n"
    );
    assert_eq!(code(&env.run(&["repo", "show", "nope"])), 1);
}

#[test]
fn repo_remove_is_refused_while_a_target_tracks_the_alias() {
    let env = Env::new();
    let (source, commit) = source_with_assets();
    env.run_ok(&["repo", "add", "src", &source.url()]);
    let mut config = env.config_json();
    config["targets"] = serde_json::json!([{
        "path": "/work/project",
        "records": [record_json("agent", "foo", "src", "agents/foo.md", &commit)]
    }]);
    write_config(&env, &config);

    let removed = env.run(&["repo", "remove", "src"]);
    assert_eq!(code(&removed), 1);
    assert!(
        stderr(&removed).contains("/work/project"),
        "{}",
        stderr(&removed)
    );
    assert_eq!(env.config_json(), config);
}

#[test]
fn repo_remove_deletes_the_entry_and_cache_files() {
    let env = Env::new();
    let (source, _) = source_with_assets();
    env.run_ok(&["repo", "add", "src", &source.url()]);
    let repos_cache = env.cache.path().join("repos");
    assert_eq!(names(&repos_cache).len(), 2);

    env.run_ok(&["repo", "remove", "src"]);
    assert_eq!(env.config_json()["repos"], serde_json::json!([]));
    assert!(names(&repos_cache).is_empty());
}

// show

#[test]
fn show_of_a_missing_target_is_refused() {
    let env = Env::new();
    let missing = env.home.path().join("no-such-target");
    let shown = env.run(&["show", path_str(&missing)]);
    assert_eq!(code(&shown), 1);
    assert!(
        stderr(&shown).contains("error: cannot resolve target"),
        "{}",
        stderr(&shown)
    );
}

#[test]
fn show_with_no_records_prints_the_header_and_a_message() {
    let env = Env::new();
    let target = tempfile::tempdir().expect("target dir");
    let shown = env.run(&["show", path_str(target.path())]);
    assert_eq!(code(&shown), 0, "{}", stderr(&shown));
    assert_eq!(stdout(&shown), "");
    let header = header(target.path(), "none");
    assert_eq!(
        stderr(&shown),
        format!("{header}no assets deployed\n{}", summary(0, 0, 0))
    );
}

#[test]
fn show_prints_one_sorted_row_per_record_with_flags() {
    let env = Env::new();
    let (source, commit) = source_with_assets();
    env.run_ok(&["repo", "add", "src", &source.url()]);
    let target = tempfile::tempdir().expect("target dir");
    write_files(target.path(), &[(".claude/agents/foo.md", b"edited\n")]);
    let record = |kind: &str, name: &str, alias: &str, path: &str| {
        record_json(kind, name, alias, path, &commit)
    };
    let mut inactive = record("agent", "bad", "src", "agents/bad.md");
    inactive["active"] = false.into();
    let mut config = env.config_json();
    config["targets"] = serde_json::json!([{
        "path": target_key(target.path()),
        "records": [
            record("agent", "foo", "src", "agents/foo.md"),
            record("skill", "bar", "src", "skills/bar"),
            inactive,
            record("agent", "lost", "gone", "agents/lost.md"),
        ]
    }]);
    write_config(&env, &config);

    let shown = env.run(&["show", path_str(target.path())]);
    assert_eq!(code(&shown), 0, "{}", stderr(&shown));
    let short = &commit[..7];
    assert_eq!(
        stdout(&shown),
        format!(
            "claude-code\tagent\tbad\tsrc\toff\t{short}\t\n\
             claude-code\tagent\tfoo\tsrc\ton\t{short}\tchanged\n\
             claude-code\tagent\tlost\tgone\ton\t{short}\tunknown\n\
             claude-code\tskill\tbar\tsrc\ton\t{short}\tmissing\n"
        )
    );
    assert!(
        stderr(&shown).contains("warning: lost: unknown alias gone\n")
            && stderr(&shown).contains(
                "done: 0 written, 0 deleted, 0 updated, 0 skipped, errors: 0, warnings: 1\n"
            ),
        "{}",
        stderr(&shown)
    );
}

// repo duplicates, deploy and replace

#[test]
fn repo_add_of_a_url_registered_under_another_alias_fails() {
    let env = Env::new();
    let (source, _) = source_with_assets();
    env.run_ok(&["repo", "add", "src", &source.url()]);
    let config = env.config_json();

    let added = env.run(&["repo", "add", "other", &source.url()]);
    assert_eq!(code(&added), 1);
    assert!(
        stderr(&added).contains("is already registered as `src`"),
        "{}",
        stderr(&added)
    );
    assert_eq!(env.config_json(), config);
}

#[test]
fn repo_remove_keeps_the_caches_while_another_alias_has_the_url() {
    let env = Env::new();
    let (source, _) = source_with_assets();
    env.run_ok(&["repo", "add", "src", &source.url()]);
    // only a hand-edited config can hold one URL under two aliases
    let mut config = env.config_json();
    let mut copy = config["repos"][0].clone();
    copy["alias"] = "copy".into();
    config["repos"].as_array_mut().expect("repos").push(copy);
    write_config(&env, &config);
    let repos_cache = env.cache.path().join("repos");
    let caches = names(&repos_cache);

    env.run_ok(&["repo", "remove", "src"]);
    assert_eq!(names(&repos_cache), caches);
    config["repos"].as_array_mut().expect("repos").remove(0);
    assert_eq!(env.config_json(), config);

    env.run_ok(&["repo", "remove", "copy"]);
    assert!(names(&repos_cache).is_empty());
}

#[test]
fn repo_list_with_no_source_prints_a_message() {
    let env = Env::new();
    let listed = env.run(&["repo", "list"]);
    assert_eq!(code(&listed), 0);
    assert_eq!(stdout(&listed), "");
    assert_eq!(stderr(&listed), "no sources registered\n");
}

const AGENT_FOO: &[u8] = b"---\r\nname: foo\r\ndescription: does foo\r\n---\r\nbody\r\n";
const SKILL_BAR: &[u8] = b"---\nname: bar\ndescription: does bar\n---\n";
const SKILL_BAR_NOTES: &[u8] = b"notes\n";

/// Source with agent `foo`, skill `bar` (two files), and an invalid agent, registered as `alias`
fn deploy_source(env: &Env, alias: &str) -> (common::Source, String) {
    let source = common::Source::new();
    let commit = source.commit(
        &[
            ("agents/review/foo.md", AGENT_FOO),
            ("agents/bad.md", b"no frontmatter\n"),
            ("skills/bar/SKILL.md", SKILL_BAR),
            ("skills/bar/refs/notes.md", SKILL_BAR_NOTES),
        ],
        &[],
    );
    env.run_ok(&["repo", "add", alias, &source.url()]);
    (source, commit)
}

#[test]
fn deploy_writes_assets_for_each_coding_agent_folder_in_the_target() {
    for (folders, coding_agents, flags) in [
        (&[".grok"][..], &["grok-build"][..], &[][..]),
        // the assets match both folders, so the user must choose
        (
            &[".claude", ".grok"],
            &["claude-code", "grok-build"],
            &["--agent", "claude-code", "--agent", "grok-build"],
        ),
    ] {
        let env = Env::new();
        let (_source, _) = deploy_source(&env, "src");
        let target = target_with(folders);

        let deployed = env.run_ok(&[&["deploy", "src", path_str(target.path())], flags].concat());
        let rows: String = coding_agents
            .iter()
            .map(|id| format!("written\t{id}\tagent\tfoo\tsrc\nwritten\t{id}\tskill\tbar\tsrc\n"))
            .collect();
        assert_eq!(stdout(&deployed), rows);
        assert!(
            stderr(&deployed).contains("Restart Grok Build to load the changes\n"),
            "{}",
            stderr(&deployed)
        );
        assert_eq!(names(target.path()), folders);
        for folder in folders {
            let folder = target.path().join(folder);
            assert_eq!(read(folder.join("agents").join("foo.md")), AGENT_FOO);
            assert_eq!(
                read(folder.join("skills").join("bar").join("SKILL.md")),
                SKILL_BAR
            );
        }

        env.run_ok(&["undeploy", "src", path_str(target.path())]);
        for folder in folders {
            let folder = target.path().join(folder);
            assert!(!folder.join("agents").join("foo.md").exists());
            assert!(!folder.join("skills").join("bar").exists());
        }
    }
}

#[test]
fn deploy_writes_assets_and_records_only() {
    let env = Env::new();
    let (_source, commit) = deploy_source(&env, "src");
    let target = claude_target();
    git_in(target.path(), &["init", "-q"]);

    let deployed = env.run(&["deploy", "src", path_str(target.path())]);
    assert_eq!(code(&deployed), 0, "{}", stderr(&deployed));
    let claude = target.path().join(".claude");
    let bar = claude.join("skills").join("bar");
    assert_eq!(names(target.path()), [".claude", ".git"]);
    assert_eq!(names(&claude), ["agents", "skills"]);
    assert_eq!(names(&claude.join("agents")), ["foo.md"]);
    assert_eq!(names(&claude.join("skills")), ["bar"]);
    assert_eq!(names(&bar), ["SKILL.md", "refs"]);
    assert_eq!(names(&bar.join("refs")), ["notes.md"]);
    assert_eq!(read(agent_file(&target, "foo")), AGENT_FOO);
    assert_eq!(read(bar.join("SKILL.md")), SKILL_BAR);
    assert_eq!(read(bar.join("refs").join("notes.md")), SKILL_BAR_NOTES);
    let record = |kind, name, path| record_json(kind, name, "src", path, &commit);
    let config = env.config_json();
    assert_eq!(
        config["targets"],
        serde_json::json!([{
            "path": target_key(target.path()),
            "records": [
                record("agent", "foo", "agents/review/foo.md"),
                record("skill", "bar", "skills/bar"),
            ]
        }])
    );
    // git state of the target: only the new coding agent files
    assert_eq!(
        git_in(target.path(), &["status", "--porcelain"]),
        "?? .claude/\n"
    );

    std::fs::write(claude.join("agents").join("foo.md"), b"edited\n").expect("edit agent");
    std::fs::remove_file(bar.join("refs").join("notes.md")).expect("remove skill file");
    let shown = env.run(&["show", path_str(target.path())]);
    assert_eq!(code(&shown), 0, "{}", stderr(&shown));
    let short = &commit[..7];
    assert_eq!(
        stdout(&shown),
        format!(
            "claude-code\tagent\tfoo\tsrc\ton\t{short}\tchanged\n\
             claude-code\tskill\tbar\tsrc\ton\t{short}\tmissing\n"
        )
    );
}

#[test]
fn deploy_over_an_untracked_file_needs_force() {
    let env = Env::new();
    let _source = deploy_source(&env, "src");
    let target = claude_target();
    let agent = agent_file(&target, "foo");
    std::fs::create_dir(agent.parent().expect("agents dir")).expect("create agents dir");
    std::fs::write(&agent, b"mine\n").expect("write untracked agent");

    let deployed = env.run(&["deploy", "src", path_str(target.path())]);
    assert_eq!(code(&deployed), 1);
    assert!(
        stderr(&deployed).contains(&format!(
            "error: claude-code agent foo: untracked file conflict: {} exists",
            Path::new(".claude").join("agents").join("foo.md").display()
        )) && stderr(&deployed).contains(&summary(1, 0, 1)),
        "{}",
        stderr(&deployed)
    );
    assert_eq!(stdout(&deployed), "written\tclaude-code\tskill\tbar\tsrc\n");
    assert_eq!(read(&agent), b"mine\n");
    assert!(skill_dir(&target, "bar").join("SKILL.md").is_file());
    assert_eq!(first_records(&env)[0]["name"], "bar");
    assert_eq!(first_records(&env).len(), 1);

    let forced = env.run(&["deploy", "src", path_str(target.path()), "--force"]);
    assert_eq!(code(&forced), 0, "{}", stderr(&forced));
    assert!(
        stderr(&forced).contains(&summary(1, 1, 0)),
        "{}",
        stderr(&forced)
    );
    assert_eq!(read(&agent), AGENT_FOO);
    assert_eq!(first_records(&env).len(), 2);
}

#[test]
fn deploy_of_a_name_deployed_from_another_alias_fails() {
    let env = Env::new();
    let _first = deploy_source(&env, "src");
    let _second = deploy_source(&env, "other");
    let target = claude_target();
    env.run_ok(&["deploy", "src", path_str(target.path())]);
    let config = env.config_json();

    // --force overrides file conflicts only; both runs suggest --replace
    for force in [&[][..], &["--force"]] {
        let deployed = env.run(&[&["deploy", "other", path_str(target.path())], force].concat());
        assert_eq!(code(&deployed), 1);
        assert!(
            stderr(&deployed).contains(
                "error: claude-code agent foo: foo already deployed from src\n  --replace replaces it\n"
            ) && stderr(&deployed).contains(
                "error: claude-code skill bar: bar already deployed from src\n  --replace replaces it\n"
            ),
            "{}",
            stderr(&deployed)
        );
        assert_eq!(env.config_json(), config);
    }
}

const AGENT_FOO_V2: &[u8] = b"---\nname: foo\ndescription: does foo v2\n---\n";
const AGENT_BAZ: &[u8] = b"---\nname: baz\ndescription: does baz\n---\n";
const AGENT_BAZ_V2: &[u8] = b"---\nname: baz\ndescription: does baz v2\n---\n";
const SKILL_FOO: &[u8] = b"---\nname: foo\ndescription: does foo as a skill\n---\n";

/// Files of source `other` with agent `foo` v2
const OTHER_FOO_V2: &[(&str, &[u8])] = &[("agents/foo.md", AGENT_FOO_V2)];

/// Files of source `other` with agent `foo` v2 and skill `bar` v2 (`SKILL.md` only)
const OTHER_FOO_BAR_V2: &[(&str, &[u8])] = &[
    ("agents/foo.md", AGENT_FOO_V2),
    ("skills/bar/SKILL.md", SKILL_BAR_V2),
];

/// Registers source `other` with the given files; returns it with its commit
fn add_other_source(env: &Env, files: &[(&str, &[u8])]) -> (common::Source, String) {
    let source = common::Source::new();
    let commit = source.commit(files, &[]);
    env.run_ok(&["repo", "add", "other", &source.url()]);
    (source, commit)
}

/// Target with `foo` and `bar` (two files) deployed from `src`, and source `other` with
/// `other_files`; returns the target, the commit of `other`, and both sources (they own the
/// repos, so the caller keeps them alive)
fn replace_setup(
    env: &Env,
    other_files: &[(&str, &[u8])],
) -> (TempDir, String, [common::Source; 2]) {
    let (first, _) = deploy_source(env, "src");
    let (second, other_commit) = add_other_source(env, other_files);
    let target = claude_target();
    env.run_ok(&["deploy", "src", path_str(target.path())]);
    (target, other_commit, [first, second])
}

#[test]
fn deploy_with_replace_takes_over_a_name_deployed_from_another_alias() {
    let env = Env::new();
    let (target, other_commit, _sources) = replace_setup(&env, OTHER_FOO_V2);
    let agent = agent_file(&target, "foo");

    let replaced = env.run(&["deploy", "other", path_str(target.path()), "--replace"]);
    assert_eq!(code(&replaced), 0, "{}", stderr(&replaced));
    assert!(
        stderr(&replaced).contains("warning: claude-code agent foo: replaced the copy from src\n")
            && stderr(&replaced).contains(
                "done: 1 written, 0 deleted, 0 updated, 0 skipped, errors: 0, warnings: 1\n"
            ),
        "{}",
        stderr(&replaced)
    );
    assert_eq!(
        stdout(&replaced),
        "replaced\tclaude-code\tagent\tfoo\tother\n"
    );
    assert_eq!(read(&agent), AGENT_FOO_V2);
    assert_eq!(
        first_records(&env)[0],
        record_json("agent", "foo", "other", "agents/foo.md", &other_commit)
    );
    assert_eq!(record_keys(&env), ["agent foo other", "skill bar src"]);
}

#[test]
fn deploy_with_replace_replaces_the_unchanged_copies_and_reports_the_changed_one() {
    let env = Env::new();
    let (target, other_commit, _sources) = replace_setup(&env, OTHER_FOO_BAR_V2);
    let agent = agent_file(&target, "foo");
    let bar = skill_dir(&target, "bar");
    std::fs::write(bar.join("extra.md"), b"extra\n").expect("add skill file");
    let mut expected = env.config_json();
    expected["targets"][0]["records"][0] =
        record_json("agent", "foo", "other", "agents/foo.md", &other_commit);

    let replaced = env.run(&["deploy", "other", path_str(target.path()), "--replace"]);
    assert_eq!(code(&replaced), 1);
    assert!(
        stderr(&replaced).contains("warning: claude-code agent foo: replaced the copy from src\n")
            && stderr(&replaced).contains("error: claude-code skill bar: changed file conflict:")
            && stderr(&replaced).contains(
                "done: 1 written, 0 deleted, 0 updated, 0 skipped, errors: 1, warnings: 1\n"
            ),
        "{}",
        stderr(&replaced)
    );
    assert_eq!(read(&agent), AGENT_FOO_V2);
    assert_eq!(
        names(&bar),
        ["SKILL.md", "extra.md", "refs"],
        "the old skill folder is untouched"
    );
    assert_eq!(record_keys(&env), ["agent foo other", "skill bar src"]);
    assert_eq!(env.config_json(), expected);
}

#[test]
fn deploy_of_a_skill_named_like_an_agent_of_another_alias_adds_it_and_keeps_the_agent() {
    // the record key holds the kind: the skill is a new record, so neither run is a takeover
    for flags in [&[][..], &["--replace"]] {
        let env = Env::new();
        let (target, _, _sources) = replace_setup(&env, &[("skills/foo/SKILL.md", SKILL_FOO)]);
        let before = first_records(&env);

        let deployed = env.run(&[&["deploy", "other", path_str(target.path())], flags].concat());
        assert_eq!(code(&deployed), 0, "{}", stderr(&deployed));
        assert!(
            stderr(&deployed).contains(&summary(1, 0, 0)),
            "{}",
            stderr(&deployed)
        );
        assert_eq!(read(agent_file(&target, "foo")), AGENT_FOO);
        assert_eq!(read(skill_dir(&target, "foo").join("SKILL.md")), SKILL_FOO);
        assert_eq!(
            record_keys(&env),
            ["agent foo src", "skill bar src", "skill foo other"]
        );
        assert_eq!(first_records(&env)[..2], before[..]);
    }
}

#[test]
fn deploy_with_replace_and_a_pattern_takes_over_only_the_matching_names() {
    let env = Env::new();
    let first = common::Source::new();
    first.commit(
        &[("agents/foo.md", AGENT_FOO), ("agents/baz.md", AGENT_BAZ)],
        &[],
    );
    env.run_ok(&["repo", "add", "src", &first.url()]);
    let (_second, _) = add_other_source(
        &env,
        &[
            ("agents/foo.md", AGENT_FOO_V2),
            ("agents/baz.md", AGENT_BAZ_V2),
        ],
    );
    let target = claude_target();
    env.run_ok(&["deploy", "src", path_str(target.path())]);

    let replaced = env.run(&[
        "deploy",
        "other",
        path_str(target.path()),
        "foo",
        "--replace",
    ]);
    assert_eq!(code(&replaced), 0, "{}", stderr(&replaced));
    assert!(
        stderr(&replaced).contains("warning: claude-code agent foo: replaced the copy from src\n")
            && !stderr(&replaced).contains("agent baz")
            && stderr(&replaced).contains(
                "done: 1 written, 0 deleted, 0 updated, 0 skipped, errors: 0, warnings: 1\n"
            ),
        "{}",
        stderr(&replaced)
    );
    assert_eq!(read(agent_file(&target, "foo")), AGENT_FOO_V2);
    assert_eq!(read(agent_file(&target, "baz")), AGENT_BAZ);
    assert_eq!(record_keys(&env), ["agent baz src", "agent foo other"]);
    assert_eq!(
        env.config_json()["targets"][0]["picks"],
        serde_json::json!({ "other": ["foo"] })
    );
}

#[test]
fn deploy_with_replace_without_patterns_takes_over_every_shared_name() {
    let env = Env::new();
    let (target, _, _sources) = replace_setup(&env, OTHER_FOO_BAR_V2);

    let replaced = env.run(&["deploy", "other", path_str(target.path()), "--replace"]);
    assert_eq!(code(&replaced), 0, "{}", stderr(&replaced));
    assert!(
        stderr(&replaced).contains("warning: claude-code agent foo: replaced the copy from src\n")
            && stderr(&replaced)
                .contains("warning: claude-code skill bar: replaced the copy from src\n")
            && stderr(&replaced).contains(
                "done: 2 written, 0 deleted, 0 updated, 0 skipped, errors: 0, warnings: 2\n"
            ),
        "{}",
        stderr(&replaced)
    );
    assert_eq!(read(agent_file(&target, "foo")), AGENT_FOO_V2);
    // the old skill folder is replaced as a whole: its `refs` folder is gone
    assert_eq!(names(&skill_dir(&target, "bar")), ["SKILL.md"]);
    assert_eq!(record_keys(&env), ["agent foo other", "skill bar other"]);
}

#[test]
fn deploy_with_replace_of_changed_copies_needs_force_for_every_asset() {
    let env = Env::new();
    let (target, _, _sources) = replace_setup(&env, OTHER_FOO_BAR_V2);
    let agent = agent_file(&target, "foo");
    let bar = skill_dir(&target, "bar");
    std::fs::write(&agent, b"mine\n").expect("edit agent");
    std::fs::write(bar.join("extra.md"), b"extra\n").expect("add skill file");
    let config = env.config_json();

    let replaced = env.run(&["deploy", "other", path_str(target.path()), "--replace"]);
    assert_eq!(code(&replaced), 1);
    assert!(
        stderr(&replaced).contains("error: claude-code agent foo: changed file conflict:")
            && stderr(&replaced).contains("error: claude-code skill bar: changed file conflict:")
            && stderr(&replaced).contains(&summary(0, 0, 2)),
        "{}",
        stderr(&replaced)
    );
    assert_eq!(read(&agent), b"mine\n");
    assert_eq!(
        names(&bar),
        ["SKILL.md", "extra.md", "refs"],
        "the old skill folder is untouched"
    );
    assert_eq!(env.config_json(), config);

    let forced = env.run(&[
        "deploy",
        "other",
        path_str(target.path()),
        "--replace",
        "--force",
    ]);
    assert_eq!(code(&forced), 0, "{}", stderr(&forced));
    assert!(
        stderr(&forced)
            .contains("done: 2 written, 0 deleted, 0 updated, 0 skipped, errors: 0, warnings: 2\n"),
        "{}",
        stderr(&forced)
    );
    assert_eq!(read(&agent), AGENT_FOO_V2);
    assert_eq!(names(&bar), ["SKILL.md"]);
    assert_eq!(record_keys(&env), ["agent foo other", "skill bar other"]);
}

#[test]
fn deploy_with_replace_skips_assets_already_deployed_from_the_same_alias() {
    let env = Env::new();
    let (target, _, _sources) = replace_setup(&env, OTHER_FOO_V2);
    let config = env.config_json();

    let again = env.run(&["deploy", "src", path_str(target.path()), "--replace"]);
    assert_eq!(code(&again), 0, "{}", stderr(&again));
    assert!(
        stderr(&again).contains(&summary(0, 2, 0)),
        "{}",
        stderr(&again)
    );
    assert!(
        stderr(&again).contains(
            "hint: skipped assets are already deployed from src\n  \
             to refresh them, run cadep update <target>\n\ndone:"
        ),
        "{}",
        stderr(&again)
    );
    assert_eq!(env.config_json(), config);
}

#[test]
fn deploy_with_replace_of_an_inactive_copy_over_an_untracked_file_needs_force() {
    let env = Env::new();
    let (target, _, _sources) = replace_setup(&env, OTHER_FOO_V2);
    let off = set_asset(&env, &target, "agent", &["off", "foo"]);
    assert_eq!(code(&off), 0, "{}", stderr(&off));
    let agent = agent_file(&target, "foo");
    assert!(!agent.exists());
    std::fs::write(&agent, b"mine\n").expect("write untracked agent");
    let config = env.config_json();

    let replaced = env.run(&["deploy", "other", path_str(target.path()), "--replace"]);
    assert_eq!(code(&replaced), 1);
    assert!(
        stderr(&replaced).contains(&format!(
            "error: claude-code agent foo: untracked file conflict: {} exists",
            Path::new(".claude").join("agents").join("foo.md").display()
        )),
        "{}",
        stderr(&replaced)
    );
    assert_eq!(read(&agent), b"mine\n");
    assert_eq!(env.config_json(), config);

    let forced = env.run(&[
        "deploy",
        "other",
        path_str(target.path()),
        "--replace",
        "--force",
    ]);
    assert_eq!(code(&forced), 0, "{}", stderr(&forced));
    assert!(
        stderr(&forced).contains("warning: claude-code agent foo: replaced the copy from src\n"),
        "{}",
        stderr(&forced)
    );
    assert_eq!(read(&agent), AGENT_FOO_V2);
    assert_eq!(record_keys(&env), ["agent foo other", "skill bar src"]);
    assert_eq!(first_records(&env)[0]["active"], true);
}

#[test]
fn update_after_a_takeover_does_not_hint_at_the_asset_taken_over() {
    // src still lists foo, but foo has a record (from other): the hint compares all aliases
    let env = Env::new();
    let (target, _, _sources) = replace_setup(&env, OTHER_FOO_V2);
    let dir = path_str(target.path());
    let replaced = env.run(&["deploy", "other", dir, "--replace"]);
    assert_eq!(code(&replaced), 0, "{}", stderr(&replaced));

    let updated = env.run(&["update", dir]);
    assert_eq!(code(&updated), 0, "{}", stderr(&updated));
    assert!(
        !stderr(&updated).contains("new assets"),
        "{}",
        stderr(&updated)
    );
    assert!(
        stderr(&updated).contains(&summary(0, 2, 0)),
        "{}",
        stderr(&updated)
    );
}

#[test]
fn deploy_with_replace_swaps_in_place_and_appends_the_new_assets() {
    let env = Env::new();
    let (target, _, _sources) = replace_setup(
        &env,
        &[
            ("agents/foo.md", AGENT_FOO_V2),
            ("agents/baz.md", AGENT_BAZ),
        ],
    );

    let replaced = env.run(&["deploy", "other", path_str(target.path()), "--replace"]);
    assert_eq!(code(&replaced), 0, "{}", stderr(&replaced));
    assert!(
        stderr(&replaced)
            .contains("done: 2 written, 0 deleted, 0 updated, 0 skipped, errors: 0, warnings: 1\n"),
        "{}",
        stderr(&replaced)
    );
    // a takeover and a new asset in one run: each row has its own action
    let out = stdout(&replaced);
    let mut rows: Vec<&str> = out.lines().collect();
    rows.sort_unstable();
    assert_eq!(
        rows,
        [
            "replaced\tclaude-code\tagent\tfoo\tother",
            "written\tclaude-code\tagent\tbaz\tother",
        ]
    );
    assert_eq!(
        record_keys(&env),
        ["agent foo other", "skill bar src", "agent baz other"]
    );
}

#[test]
fn deploy_of_a_source_without_claude_code_assets_has_nothing_to_deploy() {
    let env = Env::new();
    let source = common::Source::new();
    source.commit(
        &[
            ("README.md", b"readme\n"),
            ("agents/bad.md", b"no frontmatter\n"),
        ],
        &[],
    );
    env.run_ok(&["repo", "add", "src", &source.url()]);
    let target = claude_target();

    let deployed = env.run(&["deploy", "src", path_str(target.path())]);
    assert_eq!(code(&deployed), 0, "{}", stderr(&deployed));
    assert!(
        stderr(&deployed).contains("nothing to deploy for claude-code\n")
            && stderr(&deployed).contains(&summary(0, 0, 0)),
        "{}",
        stderr(&deployed)
    );
    assert!(names(&target.path().join(".claude")).is_empty());
}

// undeploy and update

#[test]
fn undeploy_removes_files_and_records_of_that_alias_only() {
    let env = Env::new();
    let _source = deploy_source(&env, "src");
    let other = common::Source::new();
    other.commit(&[("agents/baz.md", AGENT_BAZ)], &[]);
    env.run_ok(&["repo", "add", "other", &other.url()]);
    let target = claude_target();
    let dir = path_str(target.path());
    env.run_ok(&["deploy", "src", dir]);
    env.run_ok(&["deploy", "other", dir]);

    let undeployed = env.run(&["undeploy", "src", dir]);
    assert_eq!(code(&undeployed), 0, "{}", stderr(&undeployed));
    assert!(
        stderr(&undeployed)
            .contains("done: 0 written, 2 deleted, 0 updated, 0 skipped, errors: 0, warnings: 0\n"),
        "{}",
        stderr(&undeployed)
    );
    let claude = target.path().join(".claude");
    assert_eq!(names(&claude.join("agents")), ["baz.md"]);
    assert!(names(&claude.join("skills")).is_empty());
    let records = first_records(&env);
    assert_eq!(records.len(), 1);
    assert_eq!(records[0]["alias"], "other");

    let again = env.run(&["undeploy", "src", dir]);
    assert_eq!(code(&again), 0, "{}", stderr(&again));
    let empty = format!("no assets deployed from src\n{}", summary(0, 0, 0));
    assert!(stderr(&again).ends_with(&empty), "{}", stderr(&again));
}

#[test]
fn undeploy_of_a_deleted_target_dir_removes_its_records_only() {
    let env = Env::new();
    let _source = deploy_source(&env, "src");
    let kept = claude_target();
    let parent = tempfile::tempdir().expect("parent dir");
    let gone = parent.path().join("gone");
    std::fs::create_dir_all(gone.join(".claude")).expect("create target");
    let key = target_key(&gone);
    env.run_ok(&["deploy", "src", &key]);
    env.run_ok(&["deploy", "src", path_str(kept.path())]);
    std::fs::remove_dir_all(&gone).expect("delete target");
    // lookup is case-insensitive on Windows
    let arg = if cfg!(windows) {
        key.to_uppercase()
    } else {
        key
    };

    let with_separator = format!("{arg}{}", std::path::MAIN_SEPARATOR);
    let undeployed = env.run(&["undeploy", "src", &with_separator]);
    assert_eq!(code(&undeployed), 0, "{}", stderr(&undeployed));
    let header = format!("cadep · {arg} · coding agents: none\n");
    assert!(
        stderr(&undeployed).starts_with(&header)
            && stderr(&undeployed).contains(
                "done: 0 written, 0 deleted, 2 updated, 0 skipped, errors: 0, warnings: 0\n"
            ),
        "{}",
        stderr(&undeployed)
    );
    let targets = env.config_json()["targets"].clone();
    assert_eq!(targets.as_array().expect("targets").len(), 1);
    assert_eq!(targets[0]["path"], target_key(kept.path()));
    assert_eq!(
        names(&kept.path().join(".claude").join("agents")),
        ["foo.md"]
    );
}

#[test]
fn undeploy_of_a_changed_file_needs_force() {
    let env = Env::new();
    let (_source, target) = deployed_target(&env);
    let dir = path_str(target.path());
    let agent = agent_file(&target, "foo");
    std::fs::write(&agent, b"edited\n").expect("edit agent");

    let undeployed = env.run(&["undeploy", "src", dir]);
    assert_eq!(code(&undeployed), 1);
    assert!(
        stderr(&undeployed).contains("error: claude-code agent foo: changed file conflict")
            && stderr(&undeployed).contains(
                "done: 0 written, 1 deleted, 0 updated, 0 skipped, errors: 1, warnings: 0\n"
            ),
        "{}",
        stderr(&undeployed)
    );
    assert_eq!(read(&agent), b"edited\n");
    let records = first_records(&env);
    assert_eq!(records.len(), 1);
    assert_eq!(records[0]["name"], "foo");

    let forced = env.run(&["undeploy", "src", dir, "--force"]);
    assert_eq!(code(&forced), 0, "{}", stderr(&forced));
    assert!(!agent.exists());
    assert_eq!(env.config_json()["targets"], serde_json::json!([]));
}

#[test]
fn update_fetches_and_moves_records_to_the_new_commit() {
    let env = Env::new();
    let (source, target) = deployed_target(&env);
    let dir = path_str(target.path());
    let old = first_repo_commit(&env);
    // skill bar turned off by hand: files deleted, record inactive
    let bar = skill_dir(&target, "bar");
    std::fs::remove_dir_all(&bar).expect("delete skill");
    let mut config = env.config_json();
    config["targets"][0]["records"][1]["active"] = false.into();
    write_config(&env, &config);

    let new = source.commit(
        &[
            ("agents/foo.md", AGENT_FOO_V2),
            ("skills/bar/refs/notes.md", b"notes v2\n"),
        ],
        &["agents/review/foo.md"],
    );
    let updated = env.run(&["update", dir]);
    assert_eq!(code(&updated), 0, "{}", stderr(&updated));
    assert!(
        stderr(&updated)
            .contains("done: 1 written, 0 deleted, 1 updated, 0 skipped, errors: 0, warnings: 0\n")
            && !stderr(&updated).contains("new assets"),
        "{}",
        stderr(&updated)
    );
    assert_eq!(
        stdout(&updated),
        format!(
            "src\t{} → {}\n\
             written\tclaude-code\tagent\tfoo\tsrc\n\
             repinned\tclaude-code\tskill\tbar\tsrc\n",
            &old[..7],
            &new[..7]
        )
    );
    assert_eq!(env.config_json()["repos"][0]["commit"], new.as_str());
    assert_eq!(read(agent_file(&target, "foo")), AGENT_FOO_V2);
    assert!(!bar.exists());
    let records = first_records(&env);
    assert_eq!(records[0]["commit"], new.as_str());
    assert_eq!(records[0]["path"], "agents/foo.md");
    assert_eq!(records[1]["commit"], new.as_str());
    assert_eq!(records[1]["active"], false);
}

#[test]
fn update_removes_assets_gone_upstream_and_suggests_deploy_for_new_ones() {
    let env = Env::new();
    let (source, target) = deployed_target(&env);
    let dir = path_str(target.path());
    source.commit(
        &[("agents/qux.md", &asset_md("qux"))],
        &["skills/bar/SKILL.md", "skills/bar/refs/notes.md"],
    );

    let updated = env.run(&["update", dir]);
    assert_eq!(code(&updated), 0, "{}", stderr(&updated));
    let err = stderr(&updated);
    let suggestion = new_assets_hint("src", target.path(), "");
    let done = "\ndone: 1 written, 1 deleted, 0 updated, 0 skipped, errors: 0, warnings: 1\n";
    assert!(
        err.contains("warning: claude-code skill bar: no longer in src\n  removed\n")
            && err.contains(&suggestion)
            && err.find(&suggestion) < err.find(done),
        "{err}"
    );
    assert!(
        stdout(&updated).ends_with(
            "written\tclaude-code\tagent\tfoo\tsrc\nremoved\tclaude-code\tskill\tbar\tsrc\n"
        ),
        "{}",
        stdout(&updated)
    );
    let claude = target.path().join(".claude");
    assert_eq!(names(&claude.join("agents")), ["foo.md"]);
    assert!(names(&claude.join("skills")).is_empty());
    let records = first_records(&env);
    assert_eq!(records.len(), 1);
    assert_eq!(records[0]["name"], "foo");
}

#[test]
fn update_of_changed_records_needs_force() {
    let env = Env::new();
    let (source, target) = deployed_target(&env);
    let dir = path_str(target.path());
    source.commit(
        &[("skills/bar/refs/notes.md", b"notes v2\n")],
        &["agents/review/foo.md"],
    );
    let agent = agent_file(&target, "foo");
    let bar = skill_dir(&target, "bar");
    std::fs::write(&agent, b"edited\n").expect("edit agent");
    std::fs::write(bar.join("extra.md"), b"extra\n").expect("add skill file");
    let config = env.config_json();

    let updated = env.run(&["update", dir]);
    assert_eq!(code(&updated), 1);
    assert!(
        stderr(&updated).contains("error: claude-code agent foo: changed file conflict")
            && stderr(&updated).contains("error: claude-code skill bar: changed file conflict")
            && stderr(&updated).contains(&summary(0, 0, 2)),
        "{}",
        stderr(&updated)
    );
    assert_eq!(read(&agent), b"edited\n");
    // the fetch moved the commit of the source; the records keep theirs
    assert_eq!(env.config_json()["targets"], config["targets"]);

    let forced = env.run(&["update", dir, "--force"]);
    assert_eq!(code(&forced), 0, "{}", stderr(&forced));
    assert!(
        stderr(&forced)
            .contains("done: 1 written, 1 deleted, 0 updated, 0 skipped, errors: 0, warnings: 1\n"),
        "{}",
        stderr(&forced)
    );
    assert!(!agent.exists());
    assert_eq!(names(&bar), ["SKILL.md", "refs"]);
    assert_eq!(read(bar.join("refs").join("notes.md")), b"notes v2\n");
    let records = first_records(&env);
    assert_eq!(records.len(), 1);
    assert_eq!(records[0]["name"], "bar");
}

#[test]
fn update_skips_the_records_of_an_absent_coding_agent_folder_with_a_warning() {
    let env = Env::new();
    let (source, target) = deployed_target(&env);
    let dir = path_str(target.path());
    let new = source.commit(&[("skills/bar/refs/notes.md", b"notes v2\n")], &[]);
    let claude = target.path().join(".claude");
    std::fs::rename(&claude, target.path().join("claude-off")).expect("hide .claude");
    let config = env.config_json();

    let updated = env.run(&["update", dir]);
    assert_eq!(code(&updated), 0, "{}", stderr(&updated));
    let err = stderr(&updated);
    for subject in ["agent foo", "skill bar"] {
        let warning = format!(
            "warning: claude-code {subject}: the claude-code folder is absent; \
             the record is not updated\n"
        );
        assert!(err.contains(&warning), "{err}");
    }
    assert!(err.contains("2 skipped, errors: 0, warnings: 2"), "{err}");
    assert_eq!(env.config_json()["repos"][0]["commit"], new.as_str());
    assert_eq!(env.config_json()["targets"], config["targets"]);
    assert!(!claude.exists());
}

#[test]
fn update_with_an_unreachable_source_fails_its_records_and_still_updates_the_others() {
    let env = Env::new();
    let (source, target) = deployed_target(&env);
    let dir = path_str(target.path());
    let (other, old) = add_other_source(&env, &[("agents/baz.md", AGENT_BAZ)]);
    env.run_ok(&["deploy", "other", dir]);
    let new = other.commit(&[("agents/baz.md", AGENT_BAZ_V2)], &[]);
    let src_commit = first_repo_commit(&env);
    let src_path = source.path();
    std::fs::rename(&src_path, format!("{src_path}-moved")).expect("move source repo");

    let updated = env.run(&["update", dir]);
    assert_eq!(code(&updated), 1);
    let err = stderr(&updated);
    assert!(
        err.contains("error: claude-code agent foo: ")
            && err.contains("error: claude-code skill bar: ")
            && err.contains("errors: 2"),
        "{err}"
    );
    assert_eq!(
        stdout(&updated),
        format!(
            "other\t{} → {}\nwritten\tclaude-code\tagent\tbaz\tother\n",
            &old[..7],
            &new[..7]
        )
    );
    assert_eq!(read(agent_file(&target, "baz")), AGENT_BAZ_V2);
    assert_eq!(first_repo_commit(&env), src_commit);
    let records = first_records(&env);
    assert_eq!(records[0]["commit"], src_commit.as_str());
    assert_eq!(records[2]["commit"], new.as_str());
}

// update at the same commit repairs the drift of active records; an inactive record stays off
// (see `target_commands_print_header_first_rows_on_stdout_and_summary_last`)
// ASSUMPTION: `update --force` over a changed record counts no warning

#[test]
fn update_restores_the_missing_files_of_active_records_at_the_same_commit() {
    // a deleted file holds no user change, so it comes back without --force
    let env = Env::new();
    let (_source, target) = deployed_target(&env);
    let dir = path_str(target.path());
    let agent = agent_file(&target, "foo");
    let bar = skill_dir(&target, "bar");
    let notes = bar.join("refs").join("notes.md");
    let config = env.config_json();

    for (deleted, bytes, row) in [
        (&agent, AGENT_FOO, "agent\tfoo"),
        (&notes, SKILL_BAR_NOTES, "skill\tbar"),
    ] {
        std::fs::remove_file(deleted).expect("delete deployed file");

        let updated = env.run(&["update", dir]);
        assert_eq!(code(&updated), 0, "{}", stderr(&updated));
        assert_eq!(
            stdout(&updated),
            format!("src\tup to date\nrestored\tclaude-code\t{row}\tsrc\n")
        );
        assert!(
            stderr(&updated).contains(RELOAD_HINT) && stderr(&updated).contains(&summary(1, 1, 0)),
            "{}",
            stderr(&updated)
        );
        assert_eq!(read(deleted), bytes);
        assert_eq!(env.config_json(), config);
    }
    assert_eq!(read(bar.join("SKILL.md")), SKILL_BAR);
}

#[test]
fn update_at_the_same_commit_warns_for_changed_records_and_overwrites_them_with_force() {
    // user changes survive a plain update, also when the same skill misses a file
    let env = Env::new();
    let (_source, target) = deployed_target(&env);
    let dir = path_str(target.path());
    let agent = agent_file(&target, "foo");
    let bar = skill_dir(&target, "bar");
    let notes = bar.join("refs").join("notes.md");
    std::fs::write(&agent, b"edited\n").expect("edit agent");
    std::fs::write(bar.join("extra.md"), b"extra\n").expect("add skill file");
    std::fs::remove_file(&notes).expect("delete skill file");
    let config = env.config_json();
    let short = &first_repo_commit(&env)[..7];

    let updated = env.run(&["update", dir]);
    assert_eq!(code(&updated), 0, "{}", stderr(&updated));
    assert_eq!(stdout(&updated), "src\tup to date\n");
    let err = stderr(&updated);
    for (subject, location) in [
        (
            "agent foo",
            Path::new(".claude").join("agents").join("foo.md"),
        ),
        ("skill bar", Path::new(".claude").join("skills").join("bar")),
    ] {
        let warning = format!(
            "warning: claude-code {subject}: changed file conflict: {} differs from commit \
             {short}\n  --force discards the changes\n",
            location.display()
        );
        assert!(err.contains(&warning), "{err}");
    }
    assert!(
        !err.contains(RELOAD_HINT)
            && err.contains(
                "done: 0 written, 0 deleted, 0 updated, 2 skipped, errors: 0, warnings: 2\n"
            ),
        "{err}"
    );
    assert_eq!(read(&agent), b"edited\n");
    assert_eq!(names(&bar), ["SKILL.md", "extra.md", "refs"]);
    assert!(!notes.exists());
    assert_eq!(env.config_json(), config);

    let forced = env.run(&["update", dir, "--force"]);
    assert_eq!(code(&forced), 0, "{}", stderr(&forced));
    assert_eq!(
        stdout(&forced),
        "src\tup to date\n\
         overwritten\tclaude-code\tagent\tfoo\tsrc\n\
         overwritten\tclaude-code\tskill\tbar\tsrc\n"
    );
    assert!(
        stderr(&forced).contains(&summary(2, 0, 0)),
        "{}",
        stderr(&forced)
    );
    assert_eq!(read(&agent), AGENT_FOO);
    assert_eq!(names(&bar), ["SKILL.md", "refs"]);
    assert_eq!(read(&notes), SKILL_BAR_NOTES);
    assert_eq!(env.config_json(), config);
}

#[test]
fn update_at_the_same_commit_without_coding_agent_folder_skips_the_records() {
    // nothing to repair into: a removed coding agent folder is not drift, and not an error
    let env = Env::new();
    let (_source, target) = deployed_target(&env);
    let claude = target.path().join(".claude");
    std::fs::remove_dir_all(&claude).expect("delete .claude");
    let config = env.config_json();

    let updated = env.run(&["update", path_str(target.path())]);
    assert_eq!(code(&updated), 0, "{}", stderr(&updated));
    assert_eq!(stdout(&updated), "src\tup to date\n");
    assert!(
        stderr(&updated).contains(&summary(0, 2, 0)),
        "{}",
        stderr(&updated)
    );
    assert!(!claude.exists());
    assert_eq!(env.config_json(), config);
}

#[test]
fn update_keeps_entries_that_replaced_assets_until_forced() {
    let env = Env::new();
    let (_source, target) = deployed_target(&env);
    let dir = path_str(target.path());
    let foo = agent_file(&target, "foo");
    std::fs::remove_file(&foo).expect("delete foo");
    write_files(&foo, &[("user.txt", b"mine")]);
    let bar = skill_dir(&target, "bar");
    std::fs::remove_dir_all(&bar).expect("delete bar");
    std::fs::write(&bar, "mine").expect("write bar");

    let updated = env.run(&["update", dir]);
    assert_eq!(code(&updated), 0, "{}", stderr(&updated));
    let err = stderr(&updated);
    assert!(
        err.contains("warning: claude-code agent foo: ")
            && err.contains("warning: claude-code skill bar: ")
            && err.contains("errors: 0, warnings: 2\n"),
        "{err}"
    );
    assert_eq!(read(foo.join("user.txt")), b"mine");
    assert_eq!(read(&bar), b"mine");

    let forced = env.run(&["update", dir, "--force"]);
    assert_eq!(code(&forced), 0, "{}", stderr(&forced));
    assert_eq!(read(&foo), AGENT_FOO);
    assert_eq!(read(bar.join("SKILL.md")), SKILL_BAR);
    assert_eq!(read(bar.join("refs/notes.md")), SKILL_BAR_NOTES);
    let claude = target.path().join(".claude");
    assert_eq!(names(&claude.join("agents")), ["foo.md"]);
    assert_eq!(names(&claude.join("skills")), ["bar"]);
}

// set-asset

/// Target with the assets of `deploy_source` deployed from alias `src`
fn deployed_target(env: &Env) -> (common::Source, TempDir) {
    let (source, _) = deploy_source(env, "src");
    let target = claude_target();
    env.run_ok(&["deploy", "src", path_str(target.path())]);
    (source, target)
}

/// Runs `cadep set-asset <kind> <target> <args>...`
fn set_asset(env: &Env, target: &TempDir, kind: &str, args: &[&str]) -> Output {
    let mut all = vec!["set-asset", kind, path_str(target.path())];
    all.extend_from_slice(args);
    env.run(&all)
}

#[test]
fn set_asset_off_deletes_files_and_on_restores_them() {
    let env = Env::new();
    let (_source, target) = deployed_target(&env);
    let foo = agent_file(&target, "foo");
    let bar = skill_dir(&target, "bar");

    let off = set_asset(&env, &target, "agent", &["off", "foo"]);
    assert_eq!(code(&off), 0, "{}", stderr(&off));
    assert!(!foo.exists());
    assert!(!is_active(&env, "foo"));
    assert!(bar.join("SKILL.md").is_file());
    let again = set_asset(&env, &target, "agent", &["off", "foo"]);
    assert_eq!(code(&again), 0, "{}", stderr(&again));
    assert!(
        stderr(&again).contains("claude-code agent foo: already off\n")
            && stderr(&again).contains(&summary(0, 1, 0)),
        "{}",
        stderr(&again)
    );

    let on = set_asset(&env, &target, "agent", &["on", "foo"]);
    assert_eq!(code(&on), 0, "{}", stderr(&on));
    assert!(stderr(&on).contains(&summary(1, 0, 0)), "{}", stderr(&on));
    assert_eq!(read(&foo), AGENT_FOO);
    assert!(is_active(&env, "foo"));
    let again = set_asset(&env, &target, "agent", &["on", "foo"]);
    assert_eq!(code(&again), 0, "{}", stderr(&again));
    assert!(
        stderr(&again).contains("claude-code agent foo: already on\n")
            && stderr(&again).contains(&summary(0, 1, 0))
            && !stderr(&again).contains(RELOAD_HINT),
        "{}",
        stderr(&again)
    );

    assert_eq!(code(&set_asset(&env, &target, "skill", &["off", "bar"])), 0);
    assert!(!bar.exists());
    assert_eq!(code(&set_asset(&env, &target, "skill", &["on", "bar"])), 0);
    assert_eq!(names(&bar), ["SKILL.md", "refs"]);
    assert_eq!(read(bar.join("SKILL.md")), SKILL_BAR);
    assert_eq!(read(bar.join("refs").join("notes.md")), SKILL_BAR_NOTES);
}

#[test]
fn set_asset_off_of_changed_files_needs_force() {
    let env = Env::new();
    let (_source, target) = deployed_target(&env);
    let foo = agent_file(&target, "foo");
    std::fs::write(&foo, b"edited\n").expect("edit agent");

    let off = set_asset(&env, &target, "agent", &["off", "foo"]);
    assert_eq!(code(&off), 1);
    assert!(
        stderr(&off).contains(&format!(
            "error: claude-code agent foo: changed file conflict: {} differs",
            Path::new(".claude").join("agents").join("foo.md").display()
        )) && stderr(&off).contains(&summary(0, 0, 1)),
        "{}",
        stderr(&off)
    );
    assert_eq!(read(&foo), b"edited\n");
    assert!(is_active(&env, "foo"));

    let forced = set_asset(&env, &target, "agent", &["off", "foo", "--force"]);
    assert_eq!(code(&forced), 0, "{}", stderr(&forced));
    assert!(!foo.exists());
    assert!(!is_active(&env, "foo"));

    let extra = skill_dir(&target, "bar").join("extra.md");
    std::fs::write(&extra, b"mine\n").expect("write extra skill file");
    let off = set_asset(&env, &target, "skill", &["off", "bar"]);
    assert_eq!(code(&off), 1);
    assert!(
        stderr(&off).contains("error: claude-code skill bar: changed file conflict"),
        "{}",
        stderr(&off)
    );
    assert!(extra.is_file());
    assert!(is_active(&env, "bar"));

    let forced = set_asset(&env, &target, "skill", &["off", "bar", "--force"]);
    assert_eq!(code(&forced), 0, "{}", stderr(&forced));
    assert!(!skill_dir(&target, "bar").exists());
    assert!(!is_active(&env, "bar"));
}

#[test]
fn set_asset_on_over_an_untracked_file_needs_force() {
    let env = Env::new();
    let (_source, target) = deployed_target(&env);
    let foo = agent_file(&target, "foo");
    assert_eq!(code(&set_asset(&env, &target, "agent", &["off", "foo"])), 0);
    std::fs::write(&foo, b"mine\n").expect("write untracked agent");

    let on = set_asset(&env, &target, "agent", &["on", "foo"]);
    assert_eq!(code(&on), 1);
    assert!(
        stderr(&on).contains("error: claude-code agent foo: untracked file conflict"),
        "{}",
        stderr(&on)
    );
    assert_eq!(read(&foo), b"mine\n");
    assert!(!is_active(&env, "foo"));

    let forced = set_asset(&env, &target, "agent", &["on", "foo", "--force"]);
    assert_eq!(code(&forced), 0, "{}", stderr(&forced));
    assert_eq!(read(&foo), AGENT_FOO);
    assert!(is_active(&env, "foo"));
}

#[test]
fn set_asset_on_refetches_a_deleted_source_cache() {
    let env = Env::new();
    let (_source, target) = deployed_target(&env);
    assert_eq!(code(&set_asset(&env, &target, "agent", &["off", "foo"])), 0);
    std::fs::remove_dir_all(env.cache.path().join("repos")).expect("delete source cache");

    let on = set_asset(&env, &target, "agent", &["on", "foo"]);
    assert_eq!(code(&on), 0, "{}", stderr(&on));
    assert_eq!(read(agent_file(&target, "foo")), AGENT_FOO);
}

#[test]
fn set_asset_of_skills_leaves_agents_unchanged() {
    let env = Env::new();
    let (_source, target) = deployed_target(&env);

    let off = set_asset(&env, &target, "skill", &["off", "*"]);
    assert_eq!(code(&off), 0, "{}", stderr(&off));
    assert!(
        stderr(&off).contains(&summary_with_deleted(0, 1, 0, 0)),
        "{}",
        stderr(&off)
    );
    assert!(names(&target.path().join(".claude").join("skills")).is_empty());
    assert!(!is_active(&env, "bar"));
    assert_eq!(read(agent_file(&target, "foo")), AGENT_FOO);
    assert!(is_active(&env, "foo"));
}

#[test]
fn set_asset_patterns_act_as_a_union() {
    let env = Env::new();
    let source = common::Source::new();
    let files = ["alpha", "beta", "gamma"].map(|name| (name, asset_md(name)));
    commit_agent_files(&source, &files);
    env.run_ok(&["repo", "add", "src", &source.url()]);
    let target = claude_target();
    env.run_ok(&["deploy", "src", path_str(target.path())]);
    let agents = target.path().join(".claude").join("agents");

    let off = set_asset(&env, &target, "agent", &["off", "alph?", "GAM*"]);
    assert_eq!(code(&off), 0, "{}", stderr(&off));
    assert!(
        stderr(&off).contains(&summary_with_deleted(0, 2, 0, 0)),
        "{}",
        stderr(&off)
    );
    assert_eq!(names(&agents), ["beta.md"]);

    let off = set_asset(&env, &target, "agent", &["off", "be?", "bet?"]);
    assert_eq!(code(&off), 1);
    assert!(
        stderr(&off).contains("error: be?: no agent asset matches\n")
            && stderr(&off).contains(&summary_with_deleted(0, 1, 0, 1)),
        "{}",
        stderr(&off)
    );
    assert!(names(&agents).is_empty());
    assert!(!is_active(&env, "beta"));
}

#[test]
fn set_asset_without_records_of_the_kind_prints_a_message() {
    let env = Env::new();
    let source = common::Source::new();
    source.commit(&[("agents/foo.md", AGENT_FOO)], &[]);
    env.run_ok(&["repo", "add", "src", &source.url()]);
    let target = claude_target();
    env.run_ok(&["deploy", "src", path_str(target.path())]);

    // with `--agent` too: no record of the kind for any coding agent is not an error
    for agents in [&[][..], &["--agent", "claude-code"]] {
        let off = set_asset(&env, &target, "skill", &[&["off", "*"], agents].concat());
        assert_eq!(code(&off), 0, "{agents:?}: {}", stderr(&off));
        assert_eq!(stdout(&off), "", "{agents:?}");
        let empty = format!("no skill assets deployed\n{}", summary(0, 0, 0));
        assert!(
            stderr(&off).ends_with(&empty),
            "{agents:?}: {}",
            stderr(&off)
        );
    }
}

#[test]
fn set_asset_interactive_mode_without_a_terminal_is_a_usage_error() {
    let env = Env::new();
    let (_source, target) = deployed_target(&env);
    let config = env.config_json();

    let interactive = set_asset(&env, &target, "agent", &[]);
    assert_eq!(code(&interactive), 2);
    assert!(
        stderr(&interactive).contains("cadep set-asset <kind> <target> <on|off> '<pattern>'..."),
        "{}",
        stderr(&interactive)
    );
    assert_eq!(env.config_json(), config);
    assert_eq!(read(agent_file(&target, "foo")), AGENT_FOO);
}

// output and exit codes

#[test]
fn update_suggests_deploy_for_untracked_assets_of_an_alias_whose_commit_did_not_move() {
    let env = Env::new();
    let (_source, target) = deployed_target(&env);
    let dir = path_str(target.path());
    let mut config = env.config_json();
    let records = config["targets"][0]["records"]
        .as_array_mut()
        .expect("records");
    records.retain(|record| record["name"] != "foo");
    write_config(&env, &config);

    let updated = env.run(&["update", dir]);
    assert_eq!(code(&updated), 0, "{}", stderr(&updated));
    let suggestion = new_assets_hint("src", target.path(), "");
    assert!(
        stderr(&updated).ends_with(&format!("{suggestion}{}", summary(0, 1, 0))),
        "{}",
        stderr(&updated)
    );
    assert_eq!(env.config_json(), config);
}

#[test]
fn target_commands_print_header_first_rows_on_stdout_and_summary_last() {
    let env = Env::new();
    let (_source, commit) = deploy_source(&env, "src");
    let target = claude_target();
    let dir = path_str(target.path());
    let header = header(target.path(), "claude-code");
    let hint = "Run /reload-plugins or restart Claude Code to load the changes\n";

    let deployed = env.run(&["deploy", "src", dir]);
    assert_eq!(
        stdout(&deployed),
        "written\tclaude-code\tagent\tfoo\tsrc\nwritten\tclaude-code\tskill\tbar\tsrc\n"
    );
    assert_eq!(
        stderr(&deployed),
        format!("{header}{hint}{}", summary(2, 0, 0))
    );

    // skipped assets have no row
    assert_eq!(stdout(&env.run(&["deploy", "src", dir])), "");

    let shown = env.run(&["show", dir]);
    let short = &commit[..7];
    assert_eq!(
        stdout(&shown),
        format!(
            "claude-code\tagent\tfoo\tsrc\ton\t{short}\t\n\
             claude-code\tskill\tbar\tsrc\ton\t{short}\t\n"
        )
    );
    assert_eq!(stderr(&shown), format!("{header}{}", summary(0, 0, 0)));

    let off = env.run(&["set-asset", "agent", dir, "off", "foo"]);
    assert_eq!(stdout(&off), "");
    assert_eq!(
        stderr(&off),
        format!("{header}{hint}{}", summary_with_deleted(0, 1, 0, 0))
    );

    let updated = env.run(&["update", dir]);
    assert_eq!(stdout(&updated), "src\tup to date\n");
    assert_eq!(stderr(&updated), format!("{header}{}", summary(0, 2, 0)));

    let undeployed = env.run(&["undeploy", "src", dir]);
    assert_eq!(code(&undeployed), 0);
    assert_eq!(stdout(&undeployed), "");
    assert_eq!(
        stderr(&undeployed),
        format!(
            "{header}{hint}\ndone: 0 written, 1 deleted, 1 updated, 0 skipped, errors: 0, warnings: 0\n"
        )
    );
}

// `deleted` counts only records whose files were deleted

#[test]
fn set_asset_off_without_files_to_delete_counts_updated_without_reload_hint() {
    let env = Env::new();
    let (_source, target) = deployed_target(&env);
    let claude = target.path().join(".claude");
    let updated = "\ndone: 0 written, 0 deleted, 1 updated, 0 skipped, errors: 0, warnings: 0\n";
    std::fs::remove_file(agent_file(&target, "foo")).expect("delete agent");

    let off = set_asset(&env, &target, "agent", &["off", "foo"]);
    assert_eq!(code(&off), 0, "{}", stderr(&off));
    assert!(
        stderr(&off).contains(updated) && !stderr(&off).contains(RELOAD_HINT),
        "{}",
        stderr(&off)
    );
    assert!(!is_active(&env, "foo"));

    std::fs::remove_dir_all(&claude).expect("delete .claude");
    let off = set_asset(&env, &target, "skill", &["off", "bar"]);
    assert_eq!(code(&off), 0, "{}", stderr(&off));
    assert!(
        stderr(&off).contains(updated) && !stderr(&off).contains(RELOAD_HINT),
        "{}",
        stderr(&off)
    );
    assert!(!is_active(&env, "bar"));
}

#[test]
fn undeploy_without_files_to_delete_counts_updated_without_reload_hint() {
    let env = Env::new();
    let (_source, target) = deployed_target(&env);
    std::fs::remove_file(agent_file(&target, "foo")).expect("delete agent");
    std::fs::remove_dir_all(skill_dir(&target, "bar")).expect("delete skill");

    let undeployed = env.run(&["undeploy", "src", path_str(target.path())]);
    assert_eq!(code(&undeployed), 0, "{}", stderr(&undeployed));
    assert!(
        stderr(&undeployed)
            .contains("done: 0 written, 0 deleted, 2 updated, 0 skipped, errors: 0, warnings: 0\n")
            && !stderr(&undeployed).contains(RELOAD_HINT),
        "{}",
        stderr(&undeployed)
    );
    assert_eq!(env.config_json()["targets"], serde_json::json!([]));
}

#[test]
fn update_that_drops_assets_without_files_counts_updated_without_reload_hint() {
    let env = Env::new();
    let (source, target) = deployed_target(&env);
    source.commit(
        &[],
        &[
            "agents/review/foo.md",
            "skills/bar/SKILL.md",
            "skills/bar/refs/notes.md",
        ],
    );
    std::fs::remove_file(agent_file(&target, "foo")).expect("delete agent");
    std::fs::remove_dir_all(skill_dir(&target, "bar")).expect("delete skill");

    let updated = env.run(&["update", path_str(target.path())]);
    assert_eq!(code(&updated), 0, "{}", stderr(&updated));
    assert!(
        stderr(&updated)
            .contains("done: 0 written, 0 deleted, 2 updated, 0 skipped, errors: 0, warnings: 2\n")
            && !stderr(&updated).contains(RELOAD_HINT),
        "{}",
        stderr(&updated)
    );
    assert_eq!(env.config_json()["targets"], serde_json::json!([]));
}

// usage errors, refusals, refs and fetches

#[test]
fn set_asset_on_or_off_without_a_pattern_is_a_usage_error() {
    let env = Env::new();
    let target = claude_target();
    for state in ["on", "off"] {
        assert_eq!(code(&set_asset(&env, &target, "agent", &[state])), 2);
    }
}

#[test]
fn force_does_not_override_home_refusal_or_a_missing_coding_agent_folder() {
    let env = Env::new();
    let (_source, target) = deployed_target(&env);
    let home_claude = env.home.path().join(".claude");
    std::fs::create_dir(&home_claude).expect("create home .claude");
    let home = env.run(&["deploy", "src", path_str(env.home.path()), "--force"]);
    assert_eq!(code(&home), 1);
    assert!(
        stderr(&home).contains("is the home directory"),
        "{}",
        stderr(&home)
    );
    assert!(names(&home_claude).is_empty());

    assert_eq!(code(&set_asset(&env, &target, "agent", &["off", "foo"])), 0);
    let config = env.config_json();
    std::fs::remove_dir_all(target.path().join(".claude")).expect("delete .claude");
    let on = set_asset(&env, &target, "agent", &["on", "foo", "--force"]);
    assert_eq!(code(&on), 1);
    let error = format!("error: {}\n", no_folder_reason(target.path()));
    assert!(stderr(&on).contains(&error), "{}", stderr(&on));
    assert_eq!(env.config_json(), config);
    assert!(names(target.path()).is_empty());
}

#[test]
fn target_dot_is_the_current_directory() {
    let env = Env::new();
    let _source = deploy_source(&env, "src");
    let target = claude_target();
    let key = target_key(target.path());

    let deployed = env.run_in(target.path(), &["deploy", "src", "."]);
    assert_eq!(code(&deployed), 0, "{}", stderr(&deployed));
    assert!(
        stderr(&deployed).starts_with(&header(target.path(), "claude-code")),
        "{}",
        stderr(&deployed)
    );
    assert_eq!(env.config_json()["targets"][0]["path"], key.as_str());
    assert_eq!(read(agent_file(&target, "foo")), AGENT_FOO);
}

#[test]
fn target_that_is_a_file_is_refused() {
    let env = Env::new();
    let dir = tempfile::tempdir().expect("temp dir");
    let file = dir.path().join("file.txt");
    std::fs::write(&file, b"x").expect("write file");

    let shown = env.run(&["show", path_str(&file)]);
    assert_eq!(code(&shown), 1);
    assert!(
        stderr(&shown).contains("is not a directory"),
        "{}",
        stderr(&shown)
    );
}

#[test]
fn repo_add_with_a_branch_ref_stores_and_lists_it() {
    let env = Env::new();
    let (source, branch_commit) = source_with_assets();
    source.git(&["branch", "stable"]);
    source.commit(&[("agents/new.md", &asset_md("new"))], &[]);

    env.run_ok(&["repo", "add", "src", &source.url(), "--ref", "stable"]);
    let repo = &env.config_json()["repos"][0];
    assert_eq!(repo["ref"], "stable");
    assert_eq!(repo["commit"], branch_commit.as_str());
    let listed = env.run(&["repo", "list"]);
    assert_eq!(
        stdout(&listed),
        format!(
            "src\t{}\tstable\t{}\tskills=1 claude-code=1 grok-build=1\n",
            source.url(),
            &branch_commit[..7]
        )
    );
}

#[test]
fn repo_add_expands_the_shorthand_before_the_duplicate_url_check() {
    let env = Env::new();
    // no fetch happens: the duplicate check fails first
    let config = serde_json::json!({
        "version": 1,
        "repos": [{
            "alias": "src", "url": "https://github.com/owner/repo.git", "commit": "0".repeat(40)
        }]
    });
    write_config(&env, &config);

    let added = env.run(&["repo", "add", "other", "owner/repo"]);
    assert_eq!(code(&added), 1);
    assert!(
        stderr(&added)
            .contains("url https://github.com/owner/repo.git is already registered as `src`"),
        "{}",
        stderr(&added)
    );
    assert_eq!(env.config_json(), config);
}

#[test]
fn deploy_of_a_registered_source_fetches_its_new_commit() {
    // new assets come from the fetched commit; deployed records move only with `update`
    let env = Env::new();
    let (source, target) = deployed_target(&env);
    let records = first_records(&env);
    let new = source.commit(&[("agents/baz.md", AGENT_BAZ)], &[]);

    let deployed = env.run(&["deploy", "src", path_str(target.path())]);
    assert_eq!(code(&deployed), 0, "{}", stderr(&deployed));
    assert!(
        stderr(&deployed).contains(&summary(1, 2, 0)),
        "{}",
        stderr(&deployed)
    );
    assert_eq!(env.config_json()["repos"][0]["commit"], new.as_str());
    let now = first_records(&env);
    assert_eq!(now[..2], records[..]);
    assert_eq!(now[2]["name"], "baz");
    assert_eq!(now[2]["commit"], new.as_str());
    assert_eq!(read(agent_file(&target, "baz")), AGENT_BAZ);
    assert_eq!(read(agent_file(&target, "foo")), AGENT_FOO);
}

#[test]
fn deploy_skips_inactive_and_older_commit_records() {
    let env = Env::new();
    let (source, target) = deployed_target(&env);
    assert_eq!(code(&set_asset(&env, &target, "agent", &["off", "foo"])), 0);
    source.commit(&[("skills/bar/refs/notes.md", b"notes v2\n")], &[]);
    let records = first_records(&env);

    let deployed = env.run(&["deploy", "src", path_str(target.path())]);
    assert_eq!(code(&deployed), 0, "{}", stderr(&deployed));
    assert!(
        stderr(&deployed).contains(&summary(0, 2, 0)) && !stderr(&deployed).contains(RELOAD_HINT),
        "{}",
        stderr(&deployed)
    );
    assert_eq!(first_records(&env), records);
    assert!(!agent_file(&target, "foo").exists());
    let notes = skill_dir(&target, "bar").join("refs").join("notes.md");
    assert_eq!(read(notes), SKILL_BAR_NOTES);
}

/// Path of the only scan cache file of `env`
fn scan_cache_file(env: &Env) -> PathBuf {
    std::fs::read_dir(env.cache.path().join("repos"))
        .expect("cache dir")
        .map(|entry| entry.expect("cache entry").path())
        .find(|path| path_str(path).ends_with(".scan.json"))
        .expect("scan cache file")
}

#[test]
fn repo_show_rescans_a_scan_cache_of_another_cadep_version() {
    let env = Env::new();
    let (source, _) = source_with_assets();
    env.run_ok(&["repo", "add", "src", &source.url()]);
    let rows = stdout(&env.run(&["repo", "show", "src"]));
    let scan_path = scan_cache_file(&env);
    let read_scan =
        || -> serde_json::Value { serde_json::from_slice(&read(&scan_path)).expect("scan json") };
    let mut scan = read_scan();
    scan["cadep_version"] = "0.0.0-old".into();
    scan["assets"] = serde_json::json!([]);
    std::fs::write(&scan_path, serde_json::to_vec(&scan).expect("scan json")).expect("write scan");

    let shown = env.run(&["repo", "show", "src"]);
    assert_eq!(code(&shown), 0, "{}", stderr(&shown));
    assert_eq!(stdout(&shown), rows);
    assert_eq!(read_scan()["cadep_version"], env!("CARGO_PKG_VERSION"));
}

#[test]
fn update_removes_untagged_assets_and_inactive_records_of_gone_assets() {
    let env = Env::new();
    let (source, target) = deployed_target(&env);
    assert_eq!(code(&set_asset(&env, &target, "skill", &["off", "bar"])), 0);
    // a user file at the location of the inactive skill: update must not touch it
    let bar = skill_dir(&target, "bar");
    std::fs::create_dir(&bar).expect("create skill dir");
    std::fs::write(bar.join("mine.md"), b"mine\n").expect("write user file");
    // foo stays in the source but loses its description, so it is no longer tagged
    source.commit(
        &[("agents/review/foo.md", b"---\nname: foo\n---\nbody\n")],
        &["skills/bar/SKILL.md", "skills/bar/refs/notes.md"],
    );

    let updated = env.run(&["update", path_str(target.path())]);
    assert_eq!(code(&updated), 0, "{}", stderr(&updated));
    let err = stderr(&updated);
    assert!(
        err.contains("warning: claude-code agent foo: invalid in src: no description\n  removed\n")
            && err.contains("warning: claude-code skill bar: no longer in src\n  removed\n")
            && err.contains(
                "done: 0 written, 1 deleted, 1 updated, 0 skipped, errors: 0, warnings: 2\n"
            ),
        "{err}"
    );
    assert!(!agent_file(&target, "foo").exists());
    assert_eq!(read(bar.join("mine.md")), b"mine\n");
    assert_eq!(env.config_json()["targets"], serde_json::json!([]));
}

// user decision: a target command that stops after its header ends with the summary line

/// Asserts exit 1 and stderr that ends with `error: <reason>` and the summary line of one error
fn assert_stopped(output: &Output, reason: &str) {
    assert_eq!(code(output), 1);
    let tail = format!("error: {reason}\n{}", summary(0, 0, 1));
    assert!(stderr(output).ends_with(&tail), "{}", stderr(output));
}

#[test]
fn deploy_that_stops_after_the_header_ends_with_the_summary_line() {
    let env = Env::new();
    let _source = deploy_source(&env, "src");
    let target = tempfile::tempdir().expect("target dir");
    let dir = path_str(target.path());
    let missing = no_folder_reason(target.path());
    assert_stopped(&env.run(&["deploy", "src", dir]), &missing);

    std::fs::create_dir(target.path().join(".claude")).expect("create .claude");
    assert_stopped(&env.run(&["deploy", "nope", dir]), "unknown alias nope");

    // before the header: the error only
    let home = env.run(&["deploy", "src", path_str(env.home.path())]);
    assert_eq!(code(&home), 1);
    assert!(!stderr(&home).contains("done:"), "{}", stderr(&home));
}

#[test]
fn set_asset_and_update_that_stop_after_the_header_end_with_the_summary_line() {
    let env = Env::new();
    let (source, target) = deployed_target(&env);
    assert_eq!(code(&set_asset(&env, &target, "agent", &["off", "foo"])), 0);
    source.commit(&[("skills/bar/refs/notes.md", b"notes v2\n")], &[]);
    std::fs::remove_dir_all(target.path().join(".claude")).expect("delete .claude");
    let missing = no_folder_reason(target.path());

    assert_stopped(&set_asset(&env, &target, "agent", &["on", "foo"]), &missing);

    // `update` skips the records of an absent folder, so a config of another version stops it
    std::fs::write(env.config.path().join("cadep.json"), r#"{"version": 99}"#)
        .expect("write config");
    let updated = env.run(&["update", path_str(target.path())]);
    assert_eq!(code(&updated), 1);
    let tail = format!(
        "unsupported config version 99 (expected 1)\n{}",
        summary(0, 0, 1)
    );
    assert!(stderr(&updated).ends_with(&tail), "{}", stderr(&updated));
}

// robustness: paths, links, pipes, escapes and credentials

#[test]
fn repo_add_of_a_relative_local_path_stores_the_absolute_path() {
    let env = Env::new();
    let (source, _) = source_with_assets();
    let path = source.path();
    // the temp dirs are siblings, so the source is at `../<temp dir>/<name>` from the working dir
    let repo = Path::new(&path);
    let parent = repo.parent().and_then(Path::file_name);
    let relative = Path::new("..")
        .join(parent.expect("source temp dir name"))
        .join(repo.file_name().expect("source dir name"));
    let work = tempfile::tempdir().expect("work dir");

    let added = env.run_in(work.path(), &["repo", "add", "src", path_str(&relative)]);
    assert_eq!(code(&added), 0, "{}", stderr(&added));
    let config = env.config_json();
    let stored = config["repos"][0]["url"].as_str().expect("stored url");
    assert!(Path::new(stored).is_absolute(), "{stored}");
    assert_eq!(stored, target_key(repo));
    // a folder source commit is a snapshot, not the git HEAD: a SHA that stays stable
    let commit = first_repo_commit(&env);
    assert_eq!(commit.len(), 40, "{commit}");

    // a later run from another working directory still finds the source
    let target = claude_target();
    let deployed = env.run(&["deploy", "src", path_str(target.path())]);
    assert_eq!(code(&deployed), 0, "{}", stderr(&deployed));
    assert_eq!(env.config_json()["repos"][0]["commit"], commit.as_str());
}

#[cfg(unix)]
#[test]
fn a_dangling_link_at_an_asset_location_is_replaced_by_force_and_deleted_by_undeploy() {
    let env = Env::new();
    let _source = deploy_source(&env, "src");
    let target = claude_target();
    let dir = path_str(target.path());
    let claude = target.path().join(".claude");
    let (agents, skills) = (claude.join("agents"), claude.join("skills"));
    std::fs::create_dir(&agents).expect("create agents dir");
    std::fs::create_dir(&skills).expect("create skills dir");
    let (agent, skill) = (agents.join("foo.md"), skills.join("bar"));
    let link = |location: &Path| {
        std::os::unix::fs::symlink(claude.join("missing"), location).expect("link location");
    };
    link(&agent);
    link(&skill);

    let blocked = env.run(&["deploy", "src", dir]);
    assert_eq!(code(&blocked), 1);
    assert!(
        stderr(&blocked).contains("untracked file conflict")
            && stderr(&blocked).contains("errors: 2"),
        "{}",
        stderr(&blocked)
    );

    let forced = env.run(&["deploy", "src", dir, "--force"]);
    assert_eq!(code(&forced), 0, "{}", stderr(&forced));
    assert_eq!(read(&agent), AGENT_FOO);
    assert_eq!(read(skill.join("SKILL.md")), SKILL_BAR);
    assert_eq!(names(&agents), ["foo.md"]);
    assert_eq!(names(&skills), ["bar"]);

    // the deployed files replaced by dangling links
    std::fs::remove_file(&agent).expect("remove agent");
    std::fs::remove_dir_all(&skill).expect("remove skill");
    link(&agent);
    link(&skill);
    let undeployed = env.run(&["undeploy", "src", dir]);
    assert_eq!(code(&undeployed), 0, "{}", stderr(&undeployed));
    assert!(agent.symlink_metadata().is_err() && skill.symlink_metadata().is_err());
    assert_eq!(env.config_json()["targets"], serde_json::json!([]));
}

#[test]
fn rows_to_a_closed_stdout_pipe_are_dropped_without_a_panic() {
    let env = Env::new();
    let (_source, target) = deployed_target(&env);

    for args in [
        vec!["repo", "list"],
        vec!["repo", "show", "src"],
        vec!["show", path_str(target.path())],
    ] {
        let output = env.run_with_closed_stdout(&args);
        assert_eq!(code(&output), 0, "{args:?}: {}", stderr(&output));
        assert!(
            !stderr(&output).contains("panicked"),
            "{args:?}: {}",
            stderr(&output)
        );
    }
}

#[test]
fn update_with_a_closed_stdout_pipe_still_saves_the_new_commits() {
    let env = Env::new();
    let (source, target) = deployed_target(&env);
    let new = source.commit(&[("agents/review/foo.md", AGENT_FOO_V2)], &[]);

    let updated = env.run_with_closed_stdout(&["update", path_str(target.path())]);
    assert_eq!(code(&updated), 0, "{}", stderr(&updated));
    assert_eq!(env.config_json()["repos"][0]["commit"], new.as_str());
    for record in first_records(&env) {
        assert_eq!(record["commit"], new.as_str());
    }
}

#[test]
fn repo_show_and_deploy_escape_control_characters_of_the_source() {
    let env = Env::new();
    let source = common::Source::new();
    // a newline in a path: not a valid file name on Windows
    let newline_path: Option<(&str, &[u8])> = cfg!(unix).then_some((
        "agents/a\nb.md",
        b"---\nname: ok\ndescription: d\n---\n".as_slice(),
    ));
    let files: Vec<(&str, &[u8])> = [
        (
            "agents/x.md",
            b"---\nname: \x1b[2J\x1b]0;title\x07\ndescription: d\n---\n".as_slice(),
        ),
        (
            "agents/y.md",
            b"---\nname: a\rb\ndescription: d\n---\n".as_slice(),
        ),
    ]
    .into_iter()
    .chain(newline_path)
    .collect();
    source.commit(&files, &[]);
    env.run_ok(&["repo", "add", "src", &source.url()]);

    let shown = env.run(&["repo", "show", "src"]);
    assert_eq!(code(&shown), 0, "{}", stderr(&shown));
    let (x, y) = (r"\u{1b}[2J\u{1b}]0;title\u{7}", r"a\u{d}b");
    let reason = |name: &str| format!("name `{name}` does not match ^[a-z0-9]+(-[a-z0-9]+)*$");
    let newline_row = cfg!(unix)
        .then(|| {
            format!(
                "agent\tok\tclaude-code,grok-build\t{}\n",
                r"agents/a\u{a}b.md"
            )
        })
        .unwrap_or_default();
    assert_eq!(
        stdout(&shown),
        format!(
            "agent\t{x}\tinvalid\tagents/x.md\t{}\nagent\t{y}\tinvalid\tagents/y.md\t{}\n{newline_row}",
            reason(x),
            reason(y)
        )
    );

    let target = claude_target();
    let deployed = env.run(&["deploy", "src", path_str(target.path()), "*title*"]);
    assert_eq!(code(&deployed), 1);
    let error = format!("error: *title*: {x} is invalid: {}\n", reason(x));
    assert!(stderr(&deployed).contains(&error), "{}", stderr(&deployed));
}

#[test]
fn repo_add_error_does_not_show_the_credentials_of_the_url() {
    let env = Env::new();
    let url = "https://user:TOKEN@host.invalid/o/r.git";

    // git refuses the protocol before any network access
    let added = env
        .command(&["repo", "add", "src", url])
        .env("GIT_ALLOW_PROTOCOL", "file")
        .output()
        .expect("run cadep");
    assert_eq!(code(&added), 1);
    assert!(!stderr(&added).contains("TOKEN"), "{}", stderr(&added));
    assert!(
        stderr(&added).contains("https://host.invalid/o/r.git"),
        "{}",
        stderr(&added)
    );
}

#[test]
fn repo_add_ignores_the_git_repository_variables_of_the_caller() {
    // git sets these for a hook: without the removal, cadep writes into the repository of the user
    let env = Env::new();
    let (_root, folder) = plain_folder("folder", FOLDER_FILES);
    let caller = tempfile::tempdir().expect("caller dir");

    let mut command = env.command(&["repo", "add", "src", path_str(&folder)]);
    for variable in [
        "GIT_DIR",
        "GIT_WORK_TREE",
        "GIT_COMMON_DIR",
        "GIT_OBJECT_DIRECTORY",
        "GIT_INDEX_FILE",
    ] {
        command.env(variable, caller.path().join(variable));
    }
    let added = command.output().expect("run cadep");
    assert_eq!(code(&added), 0, "{}", stderr(&added));
    assert!(names(caller.path()).is_empty());
}

#[test]
fn isolated_git_ignores_the_configuration_of_the_machine() {
    let machine = tempfile::tempdir().expect("machine dir");
    let global = machine.path().join("gitconfig");
    std::fs::write(&global, "[status]\n\tshowUntrackedFiles = no\n").expect("write global config");
    let excludes = machine.path().join("git");
    std::fs::create_dir(&excludes).expect("create default excludes dir");
    std::fs::write(excludes.join("ignore"), ".claude/\n").expect("write default excludes");
    let target = claude_target();
    std::fs::write(target.path().join(".claude").join("agent.md"), b"x").expect("write file");
    git_in(target.path(), &["init", "-q"]);

    // the configuration of the machine, which the isolation must hide
    let mut command = Command::new("git");
    command
        .env("GIT_CONFIG_GLOBAL", &global)
        .env("XDG_CONFIG_HOME", machine.path());
    let status = common::isolate_git(&mut command)
        .arg("-C")
        .arg(target.path())
        .args(["status", "--porcelain"])
        .output()
        .expect("run git");
    assert_eq!(stdout(&status), "?? .claude/\n");
}

#[test]
fn repo_add_with_an_annotated_tag_ref_pins_the_commit() {
    let env = Env::new();
    let (source, commit) = source_with_assets();
    source.git(&["tag", "-a", "v1.2.0", "-m", "release"]);
    let tag_object = source.git(&["rev-parse", "v1.2.0"]);
    assert_ne!(
        tag_object.trim(),
        commit,
        "an annotated tag is an object of its own"
    );

    let added = env.run(&["repo", "add", "src", &source.url(), "--ref", "v1.2.0"]);
    assert_eq!(code(&added), 0, "{}", stderr(&added));
    assert_eq!(env.config_json()["repos"][0]["commit"], commit.as_str());
    // `deploy` fetches the tag again: the same commit
    let target = claude_target();
    let deployed = env.run(&["deploy", "src", path_str(target.path())]);
    assert_eq!(code(&deployed), 0, "{}", stderr(&deployed));
    assert_eq!(env.config_json()["repos"][0]["commit"], commit.as_str());
    assert_eq!(first_records(&env)[0]["commit"], commit.as_str());
}

#[test]
fn version_flag_prints_the_package_version() {
    let env = Env::new();
    for flag in ["--version", "-V"] {
        let printed = env.run(&[flag]);
        assert_eq!(code(&printed), 0, "{}", stderr(&printed));
        assert_eq!(
            stdout(&printed),
            format!("v{}\n", env!("CARGO_PKG_VERSION"))
        );
    }
}

// repo set-ref

/// Source with branch `stable` at the first commit and HEAD one commit ahead, registered as `src`
/// at HEAD; returns the source, the `stable` commit and the HEAD commit
fn source_with_stable_branch(env: &Env) -> (common::Source, String, String) {
    let (source, stable) = source_with_assets();
    source.git(&["branch", "stable"]);
    let head = source.commit(&[("agents/new.md", &asset_md("new"))], &[]);
    env.run_ok(&["repo", "add", "src", &source.url()]);
    (source, stable, head)
}

/// Points the url of the first repo of the config at a missing relative path (a git source, not a
/// folder source): any fetch fails
fn break_first_url(env: &Env) -> serde_json::Value {
    let mut config = env.config_json();
    config["repos"][0]["url"] = "gone".into();
    write_config(env, &config);
    config
}

#[test]
fn repo_set_ref_moves_the_ref_and_the_commit_of_the_repo() {
    let env = Env::new();
    let (_source, stable, head) = source_with_stable_branch(&env);

    let moved = env.run(&["repo", "set-ref", "src", "stable"]);
    assert_eq!(code(&moved), 0, "{}", stderr(&moved));
    assert_eq!(
        stdout(&moved),
        format!(
            "src\tHEAD \u{2192} stable\t{} \u{2192} {}\n",
            &head[..7],
            &stable[..7]
        )
    );
    let repo = &env.config_json()["repos"][0];
    assert_eq!(repo["ref"], "stable");
    assert_eq!(repo["commit"], stable.as_str());
    assert_eq!(stderr(&moved), "");
}

#[test]
fn repo_set_ref_to_the_same_ref_does_nothing_and_does_not_fetch() {
    let env = Env::new();
    let (source, _) = source_with_assets();
    source.git(&["branch", "stable"]);
    env.run_ok(&["repo", "add", "src", &source.url(), "--ref", "stable"]);
    // a fetch would fail: the missing url proves that none happens
    let config = break_first_url(&env);

    let same = env.run(&["repo", "set-ref", "src", "stable"]);
    assert_eq!(code(&same), 0, "{}", stderr(&same));
    assert_eq!(stdout(&same), "src\tref stable unchanged: nothing done\n");
    assert_eq!(env.config_json(), config);
}

#[test]
fn repo_set_ref_head_is_the_same_as_an_absent_ref() {
    let env = Env::new();
    let _source = source_with_stable_branch(&env);
    // absent ref and stored `HEAD` both count as HEAD; the missing url proves that no fetch happens
    let mut config = break_first_url(&env);
    for stored in [None, Some("HEAD")] {
        if let Some(stored) = stored {
            config["repos"][0]["ref"] = stored.into();
        }
        write_config(&env, &config);
        let same = env.run(&["repo", "set-ref", "src", "HEAD"]);
        assert_eq!(code(&same), 0, "{}", stderr(&same));
        assert_eq!(stdout(&same), "src\tref HEAD unchanged: nothing done\n");
        assert_eq!(env.config_json(), config);
    }
}

#[test]
fn repo_set_ref_from_a_branch_to_head_removes_the_ref_field() {
    let env = Env::new();
    let (_source, stable, head) = source_with_stable_branch(&env);
    env.run_ok(&["repo", "set-ref", "src", "stable"]);

    let on_head = env.run(&["repo", "set-ref", "src", "HEAD"]);
    assert_eq!(code(&on_head), 0, "{}", stderr(&on_head));
    assert_eq!(
        stdout(&on_head),
        format!(
            "src\tstable \u{2192} HEAD\t{} \u{2192} {}\n",
            &stable[..7],
            &head[..7]
        )
    );
    let repo = &env.config_json()["repos"][0];
    assert!(repo.get("ref").is_none(), "{repo}");
    assert_eq!(repo["commit"], head.as_str());
}

#[test]
fn repo_set_ref_to_a_bad_ref_fails_and_leaves_the_config_unchanged() {
    let env = Env::new();
    let (source, _, _) = source_with_stable_branch(&env);
    let config = env.config_json();

    let moved = env.run(&["repo", "set-ref", "src", "no-such-ref"]);
    assert_eq!(code(&moved), 1);
    let reason = format!(
        "error: git fetch --depth 1 -- {} no-such-ref failed: ",
        source.url()
    );
    assert!(stderr(&moved).contains(&reason), "{}", stderr(&moved));
    assert_eq!(stdout(&moved), "");
    assert_eq!(env.config_json(), config);
}

#[test]
fn repo_set_ref_of_an_unknown_alias_fails() {
    let env = Env::new();
    let _source = source_with_stable_branch(&env);
    let config = env.config_json();

    let moved = env.run(&["repo", "set-ref", "nope", "stable"]);
    assert_eq!(code(&moved), 1);
    assert!(
        stderr(&moved).contains("error: unknown alias `nope`\n"),
        "{}",
        stderr(&moved)
    );
    assert_eq!(stdout(&moved), "");
    assert_eq!(env.config_json(), config);
}

#[test]
fn repo_set_ref_with_an_empty_ref_is_a_usage_error() {
    let env = Env::new();
    let _source = source_with_stable_branch(&env);
    let config = env.config_json();

    let moved = env.run(&["repo", "set-ref", "src", ""]);
    assert_eq!(code(&moved), 2);
    // the message tells the command exists and the value parser rejected the ref
    assert!(
        stderr(&moved).contains("ref must not be empty"),
        "{}",
        stderr(&moved)
    );
    assert_eq!(env.config_json(), config);
}

#[test]
fn repo_set_ref_with_a_ref_starting_with_a_dash_is_a_usage_error() {
    let env = Env::new();
    let _source = source_with_stable_branch(&env);
    let config = env.config_json();

    for args in [
        ["repo", "set-ref", "src", "-x"].as_slice(),
        ["repo", "set-ref", "src", "--", "-x"].as_slice(),
    ] {
        let moved = env.run(args);
        assert_eq!(code(&moved), 2, "{args:?}");
        assert!(
            stderr(&moved).contains("invalid ref '-x': a ref must not start with '-'"),
            "{args:?}: {}",
            stderr(&moved)
        );
        assert_eq!(env.config_json(), config, "{args:?}");
    }
}

#[test]
fn repo_set_ref_does_not_change_targets_until_update() {
    let env = Env::new();
    let (source, target) = deployed_target(&env);
    let old = env.config_json()["repos"][0]["commit"].clone();
    // branch `stable` has one commit more than HEAD
    source.git(&["branch", "same"]);
    source.git(&["checkout", "-q", "-b", "stable"]);
    let new = source.commit(&[("agents/review/foo.md", AGENT_FOO_V2)], &[]);
    source.git(&["checkout", "-q", "-"]);

    let agent = agent_file(&target, "foo");
    let skill = skill_dir(&target, "bar").join("SKILL.md");
    let agent_before = read(&agent);
    let skill_before = read(&skill);

    // same commit under another ref: no target is behind, so no hint
    let same = env.run(&["repo", "set-ref", "src", "same"]);
    assert_eq!(code(&same), 0, "{}", stderr(&same));
    assert_eq!(env.config_json()["repos"][0]["commit"], old);
    assert_eq!(stderr(&same), "");

    let moved = env.run(&["repo", "set-ref", "src", "stable"]);
    assert_eq!(code(&moved), 0, "{}", stderr(&moved));
    assert_eq!(env.config_json()["repos"][0]["commit"], new.as_str());
    for record in first_records(&env) {
        assert_eq!(record["commit"], old);
    }
    let dir = path_str(target.path());
    assert_eq!(read(&agent), agent_before);
    assert_eq!(read(&skill), skill_before);
    assert_eq!(
        stderr(&moved),
        format!(
            "deployed in: {}\n  run cadep update <target>\n",
            target_key(target.path())
        )
    );

    let updated = env.run(&["update", dir]);
    assert_eq!(code(&updated), 0, "{}", stderr(&updated));
    for record in first_records(&env) {
        assert_eq!(record["commit"], new.as_str());
    }
    assert_eq!(read(&agent), AGENT_FOO_V2);
    assert_eq!(read(&skill), skill_before);
}

// repo set-url (repo-set-url plan, "Agreed behavior")

/// Repo at a new URL with the history of `source`, as after a move to a new host
fn moved_source(source: &common::Source) -> common::Source {
    let moved = common::Source::new();
    moved.git(&["pull", "-q", &source.url(), "HEAD"]);
    moved
}

/// Sorted names of the source cache and the scan cache of `url`, read from the cache of another env
fn cache_names_of(url: &str) -> [String; 2] {
    let env = Env::new();
    env.run_ok(&["repo", "add", "src", url]);
    names(&env.cache.path().join("repos"))
        .try_into()
        .expect("source cache and scan cache")
}

/// `deployed_target` whose source is deleted and then replaced with `set-url` by a repo of
/// unrelated history with `foo` and `bar` v2; returns the new source, the target, the old commit
/// and the new commit
fn moved_to_unrelated_history(env: &Env) -> (common::Source, TempDir, String, String) {
    let (old_source, target) = deployed_target(env);
    let old = first_repo_commit(env);
    delete_source(old_source);
    let source = common::Source::new();
    let new = source.commit(OTHER_FOO_BAR_V2, &[]);
    env.run_ok(&["repo", "set-url", "src", &source.url()]);
    assert_eq!(first_repo_commit(env), new);
    (source, target, old, new)
}

#[test]
fn repo_set_url_moves_the_url_and_the_commit_and_keeps_alias_and_ref() {
    let env = Env::new();
    let (source, old) = source_with_assets();
    source.git(&["branch", "stable"]);
    env.run_ok(&["repo", "add", "src", &source.url(), "--ref", "stable"]);
    let mut expected = env.config_json();
    // HEAD of the new repo is one commit ahead: the fetch must use the stored ref
    let moved = moved_source(&source);
    let new = moved.commit(&[("agents/new.md", &asset_md("new"))], &[]);
    moved.git(&["branch", "stable"]);
    moved.commit(&[("agents/newer.md", &asset_md("newer"))], &[]);

    let changed = env.run(&["repo", "set-url", "src", &moved.url()]);
    assert_eq!(code(&changed), 0, "{}", stderr(&changed));
    assert_eq!(
        stdout(&changed),
        format!(
            "src\t{} \u{2192} {}\t{} \u{2192} {}\n",
            source.url(),
            moved.url(),
            &old[..7],
            &new[..7]
        )
    );
    assert_eq!(stderr(&changed), "");
    expected["repos"][0]["url"] = moved.url().into();
    expected["repos"][0]["commit"] = new.into();
    assert_eq!(env.config_json(), expected);
}

#[test]
fn repo_set_url_does_not_contact_the_old_url() {
    let env = Env::new();
    let (old_source, _target) = deployed_target(&env);
    delete_source(old_source);
    let source = common::Source::new();
    source.commit(OTHER_FOO_BAR_V2, &[]);

    let changed = env.run(&["repo", "set-url", "src", &source.url()]);
    assert_eq!(code(&changed), 0, "{}", stderr(&changed));
    // a fetch from the deleted repo would fail and give a warning
    assert!(
        !stderr(&changed).contains("warning"),
        "{}",
        stderr(&changed)
    );
}

#[test]
fn repo_set_url_to_the_same_url_does_nothing_and_does_not_fetch() {
    let env = Env::new();
    let _source = source_with_stable_branch(&env);
    // a fetch would fail: the missing url proves that none happens
    let config = break_first_url(&env);

    let same = env.run(&["repo", "set-url", "src", "gone"]);
    assert_eq!(code(&same), 0, "{}", stderr(&same));
    assert_eq!(stdout(&same), "src\turl gone unchanged: nothing done\n");
    assert_eq!(stderr(&same), "");
    assert_eq!(env.config_json(), config);
}

#[test]
fn repo_set_url_of_an_unknown_alias_fails() {
    let env = Env::new();
    let (source, _, _) = source_with_stable_branch(&env);
    let config = env.config_json();

    let changed = env.run(&["repo", "set-url", "nope", &source.url()]);
    assert_eq!(code(&changed), 1);
    assert!(
        stderr(&changed).contains("error: unknown alias `nope`\n"),
        "{}",
        stderr(&changed)
    );
    assert_eq!(stdout(&changed), "");
    assert_eq!(env.config_json(), config);
}

#[test]
fn repo_set_url_to_the_url_of_another_alias_fails_before_any_fetch() {
    let env = Env::new();
    let _src = deploy_source(&env, "src");
    let _other = add_other_source(&env, OTHER_FOO_V2);
    let caches = names(&env.cache.path().join("repos"));
    // git refuses each url without network access: the error text proves that the check is before
    // the fetch
    for (registered, url, shown) in [
        ("gone", "gone", "gone"),
        ("gone", "gone.git", "gone.git"),
        (
            "https://github.com/o/r.git",
            "o/r",
            "https://github.com/o/r.git",
        ),
        // both share one cache: a move would replace the cache of `other`
        (
            "https://host.invalid/o/r.git",
            "https://user:TOKEN@host.invalid/o/r.git",
            "https://host.invalid/o/r.git",
        ),
    ] {
        let mut config = env.config_json();
        config["repos"][1]["url"] = registered.into();
        write_config(&env, &config);

        let changed = env
            .command(&["repo", "set-url", "src", url])
            .env("GIT_ALLOW_PROTOCOL", "file")
            .output()
            .expect("run cadep");
        assert_eq!(code(&changed), 1, "{url}");
        let reason = format!("error: url {shown} is already registered as `other`\n");
        assert!(stderr(&changed).contains(&reason), "{}", stderr(&changed));
        assert_eq!(stdout(&changed), "", "{url}");
        assert_eq!(env.config_json(), config, "{url}");
        assert_eq!(names(&env.cache.path().join("repos")), caches, "{url}");
    }
}

/// The source caches of `env` still include `caches`; a refused URL can leave a cache of its own
fn assert_keeps(env: &Env, caches: &[String]) {
    let now = names(&env.cache.path().join("repos"));
    assert!(
        caches.iter().all(|cache| now.contains(cache)),
        "{caches:?} not in {now:?}"
    );
}

#[test]
fn repo_set_url_with_a_failed_fetch_leaves_the_config_and_the_cache_unchanged() {
    let env = Env::new();
    let (source, _) = source_with_assets();
    source.git(&["branch", "stable"]);
    env.run_ok(&["repo", "add", "src", &source.url(), "--ref", "stable"]);
    let config = env.config_json();
    let caches = names(&env.cache.path().join("repos"));
    let (without_stable, _) = source_with_assets();
    // `repo show` needs no network after this: it reads the cache at the old key
    delete_source(source);

    for url in [
        format!("{}-gone", without_stable.url()),
        without_stable.url(),
    ] {
        let changed = env.run(&["repo", "set-url", "src", &url]);
        assert_eq!(code(&changed), 1, "{url}");
        let reason = format!("error: git fetch --depth 1 -- {url} stable failed: ");
        assert!(stderr(&changed).contains(&reason), "{}", stderr(&changed));
        assert_eq!(stdout(&changed), "", "{url}");
        assert_eq!(env.config_json(), config, "{url}");
        assert_keeps(&env, &caches);
        env.run_ok(&["repo", "show", "src"]);
    }
}

#[test]
fn repo_set_url_does_not_change_targets_until_update() {
    let env = Env::new();
    let (source, old) = deploy_source(&env, "src");
    let target = claude_target();
    let dir = path_str(target.path());
    // with patterns: the target gets a `picks` entry, which must stay too
    env.run_ok(&["deploy", "src", dir, "foo", "bar"]);
    let mut expected = env.config_json();
    assert!(expected["targets"][0]["picks"].is_object(), "{expected}");
    let agent = agent_file(&target, "foo");
    let skill = skill_dir(&target, "bar").join("SKILL.md");

    // same commit at another url: no target is behind, so no hint
    let moved = moved_source(&source);
    let same = env.run(&["repo", "set-url", "src", &moved.url()]);
    assert_eq!(code(&same), 0, "{}", stderr(&same));
    assert_eq!(first_repo_commit(&env), old);
    assert_eq!(stderr(&same), "");

    let ahead = moved_source(&source);
    let new = ahead.commit(&[("agents/review/foo.md", AGENT_FOO_V2)], &[]);
    let changed = env.run(&["repo", "set-url", "src", &ahead.url()]);
    assert_eq!(code(&changed), 0, "{}", stderr(&changed));
    assert_eq!(
        stderr(&changed),
        format!(
            "deployed in: {}\n  run cadep update <target>\n",
            target_key(target.path())
        )
    );
    expected["repos"][0]["url"] = ahead.url().into();
    expected["repos"][0]["commit"] = new.as_str().into();
    assert_eq!(env.config_json(), expected);
    assert_eq!(read(&agent), AGENT_FOO);
    assert_eq!(read(&skill), SKILL_BAR);

    let updated = env.run(&["update", dir]);
    assert_eq!(code(&updated), 0, "{}", stderr(&updated));
    for record in first_records(&env) {
        assert_eq!(record["commit"], new.as_str());
    }
    assert_eq!(read(&agent), AGENT_FOO_V2);
    assert_eq!(read(&skill), SKILL_BAR);
}

#[test]
fn undeploy_after_repo_set_url_to_unrelated_history_deletes_the_old_files() {
    let env = Env::new();
    let (_source, target, _, _) = moved_to_unrelated_history(&env);

    let undeployed = env.run(&["undeploy", "src", path_str(target.path())]);
    assert_eq!(code(&undeployed), 0, "{}", stderr(&undeployed));
    assert!(
        stderr(&undeployed).contains(&summary_with_deleted(0, 2, 0, 0)),
        "{}",
        stderr(&undeployed)
    );
    assert!(!agent_file(&target, "foo").exists());
    assert!(!skill_dir(&target, "bar").exists());
}

#[test]
fn update_after_repo_set_url_to_unrelated_history_moves_the_records() {
    let env = Env::new();
    let (_source, target, old, new) = moved_to_unrelated_history(&env);
    for record in first_records(&env) {
        assert_eq!(record["commit"], old.as_str());
    }

    let updated = env.run(&["update", path_str(target.path())]);
    assert_eq!(code(&updated), 0, "{}", stderr(&updated));
    let records = first_records(&env);
    assert_eq!(records.len(), 2);
    for record in records {
        assert_eq!(record["commit"], new.as_str());
    }
    assert_eq!(read(agent_file(&target, "foo")), AGENT_FOO_V2);
    let bar = skill_dir(&target, "bar");
    assert_eq!(names(&bar), ["SKILL.md"]);
    assert_eq!(read(bar.join("SKILL.md")), SKILL_BAR_V2);
}

#[test]
fn set_asset_after_repo_set_url_to_unrelated_history_restores_the_old_content() {
    let env = Env::new();
    let (_source, target, old, _) = moved_to_unrelated_history(&env);
    let foo = agent_file(&target, "foo");

    let off = set_asset(&env, &target, "agent", &["off", "foo"]);
    assert_eq!(code(&off), 0, "{}", stderr(&off));
    assert!(!foo.exists());
    let on = set_asset(&env, &target, "agent", &["on", "foo"]);
    assert_eq!(code(&on), 0, "{}", stderr(&on));
    assert_eq!(read(&foo), AGENT_FOO);
    for record in first_records(&env) {
        assert_eq!(record["commit"], old.as_str());
    }
}

#[test]
fn repo_set_url_fills_the_new_cache_and_removes_the_old_one() {
    let env = Env::new();
    let (source, _, _) = source_with_stable_branch(&env);
    let moved = moved_source(&source);
    let repos = env.cache.path().join("repos");
    let new_caches = cache_names_of(&moved.url());

    let changed = env.run(&["repo", "set-url", "src", &moved.url()]);
    assert_eq!(code(&changed), 0, "{}", stderr(&changed));
    assert_eq!(names(&repos), new_caches);
    // the new source cache works without the source
    delete_source(moved);
    let shown = env.run_ok(&["repo", "show", "src"]);
    assert!(
        stdout(&shown).contains("agent\tnew\t"),
        "{}",
        stdout(&shown)
    );
}

#[test]
fn repo_set_url_with_other_credentials_keeps_the_cache_and_does_not_show_them() {
    let env = Env::new();
    let (source, old) = source_with_assets();
    let plain = "https://host.invalid/o/r.git";
    let with_token = "https://user:TOKEN@host.invalid/o/r.git";
    // git reads both urls from the local repo: no network access
    let rewrite = format!("url.{}.insteadOf", source.url());
    let run = |args: &[&str]| {
        env.command(args)
            .env("GIT_ALLOW_PROTOCOL", "file")
            .env("GIT_CONFIG_COUNT", "2")
            .env("GIT_CONFIG_KEY_0", &rewrite)
            .env("GIT_CONFIG_VALUE_0", plain)
            .env("GIT_CONFIG_KEY_1", &rewrite)
            .env("GIT_CONFIG_VALUE_1", with_token)
            .output()
            .expect("run cadep")
    };
    let added = run(&["repo", "add", "src", plain]);
    assert_eq!(code(&added), 0, "{}", stderr(&added));
    let caches = names(&env.cache.path().join("repos"));
    let new = source.commit(&[("agents/new.md", &asset_md("new"))], &[]);

    let changed = run(&["repo", "set-url", "src", with_token]);
    assert_eq!(code(&changed), 0, "{}", stderr(&changed));
    assert_eq!(
        stdout(&changed),
        format!(
            "src\t{plain} \u{2192} {plain}\t{} \u{2192} {}\n",
            &old[..7],
            &new[..7]
        )
    );
    assert_eq!(stderr(&changed), "");
    assert_eq!(env.config_json()["repos"][0]["url"], with_token);
    assert_eq!(first_repo_commit(&env), new);
    assert_eq!(names(&env.cache.path().join("repos")), caches);

    let same = run(&["repo", "set-url", "src", with_token]);
    assert_eq!(code(&same), 0, "{}", stderr(&same));
    assert_eq!(
        stdout(&same),
        format!("src\turl {plain} unchanged: nothing done\n")
    );
    assert_eq!(stderr(&same), "");

    // the credentials of the old url stay hidden too
    let back = run(&["repo", "set-url", "src", plain]);
    assert_eq!(code(&back), 0, "{}", stderr(&back));
    let short = &new[..7];
    assert_eq!(
        stdout(&back),
        format!("src\t{plain} \u{2192} {plain}\t{short} \u{2192} {short}\n")
    );
    assert_eq!(stderr(&back), "");
}

#[test]
fn repo_set_url_accepts_a_change_of_the_git_suffix_only() {
    let env = Env::new();
    let source = common::Source::named("source.git");
    source.commit(OTHER_FOO_V2, &[]);
    let with_suffix = source.url();
    // git finds `source.git` for `source`
    let without_suffix = with_suffix.strip_suffix(".git").expect("suffix");
    env.run_ok(&["repo", "add", "src", without_suffix]);

    let changed = env.run(&["repo", "set-url", "src", &with_suffix]);
    assert_eq!(code(&changed), 0, "{}", stderr(&changed));
    assert_eq!(env.config_json()["repos"][0]["url"], with_suffix);
}

#[test]
fn repo_set_url_from_git_to_a_folder_takes_a_snapshot_when_not_deployed() {
    let env = Env::new();
    let (source, old) = source_with_assets();
    env.run_ok(&["repo", "add", "src", &source.url()]);
    let (_root, folder) = plain_folder("folder", FOLDER_FILES);
    let key = target_key(&folder);

    let changed = env.run(&["repo", "set-url", "src", path_str(&folder)]);
    assert_eq!(code(&changed), 0, "{}", stderr(&changed));
    let new = first_repo_commit(&env);
    assert_ne!(new, old);
    assert_eq!(
        stdout(&changed),
        format!(
            "src\t{} \u{2192} {key}\t{} \u{2192} {}\n",
            source.url(),
            &old[..7],
            &new[..7]
        )
    );
    assert_eq!(env.config_json()["repos"][0]["url"], key);
    let target = claude_target();
    env.run_ok(&["deploy", "src", path_str(target.path())]);
    assert_eq!(read(agent_file(&target, "foo")), AGENT_FOO);
}

#[test]
fn repo_set_url_to_a_folder_is_refused_before_any_fetch_while_deployed() {
    let from_git = Env::new();
    let (_source, git_target) = deployed_target(&from_git);
    let from_folder = Env::new();
    let (_root, _folder, folder_target) = deployed_folder(&from_folder);

    for (env, target) in [(&from_git, &git_target), (&from_folder, &folder_target)] {
        let config = env.config_json();
        // a snapshot of the cache dir fails with another error: the text proves that none happens
        let changed = env.run(&["repo", "set-url", "src", path_str(env.cache.path())]);
        assert_eq!(code(&changed), 1);
        let reason = format!(
            "error: cannot change the url to a folder: alias `src` is deployed in: {}\n  undeploy it first\n",
            target_key(target.path())
        );
        assert!(stderr(&changed).contains(&reason), "{}", stderr(&changed));
        assert_eq!(stdout(&changed), "");
        assert_eq!(env.config_json(), config);
    }
}

#[test]
fn repo_set_url_to_a_folder_with_a_stored_ref_fails_and_changes_nothing() {
    let env = Env::new();
    let _source = source_with_stable_branch(&env);
    env.run_ok(&["repo", "set-ref", "src", "stable"]);
    let config = env.config_json();
    let caches = names(&env.cache.path().join("repos"));
    let (_root, folder) = plain_folder("folder", FOLDER_FILES);

    let changed = env.run(&["repo", "set-url", "src", path_str(&folder)]);
    assert_eq!(code(&changed), 1);
    assert!(
        stderr(&changed).contains("a folder source has no ref"),
        "{}",
        stderr(&changed)
    );
    assert_eq!(stdout(&changed), "");
    assert_eq!(env.config_json(), config);
    assert_keeps(&env, &caches);
}

#[test]
fn repo_set_url_from_a_deployed_folder_to_git_keeps_undeploy_working() {
    let env = Env::new();
    let (root, folder, target) = deployed_folder(&env);
    // without the folder, only the old cache has the snapshot of the records
    drop(root);
    assert!(!folder.exists(), "folder still exists");
    let source = common::Source::new();
    let new = source.commit(OTHER_FOO_BAR_V2, &[]);

    let changed = env.run(&["repo", "set-url", "src", &source.url()]);
    assert_eq!(code(&changed), 0, "{}", stderr(&changed));
    assert_eq!(env.config_json()["repos"][0]["url"], source.url());
    assert_eq!(first_repo_commit(&env), new);

    let undeployed = env.run(&["undeploy", "src", path_str(target.path())]);
    assert_eq!(code(&undeployed), 0, "{}", stderr(&undeployed));
    assert!(!agent_file(&target, "foo").exists());
    assert!(!skill_dir(&target, "bar").exists());
}

/// Source `src` of `deployed_target` without its source cache; returns the source, the target, a repo
/// of unrelated history and its commit
fn deployed_target_without_cache(env: &Env) -> (common::Source, TempDir, common::Source, String) {
    let (old_source, target) = deployed_target(env);
    std::fs::remove_dir_all(env.cache.path().join("repos")).expect("delete source cache");
    let source = common::Source::new();
    let new = source.commit(OTHER_FOO_BAR_V2, &[]);
    (old_source, target, source, new)
}

/// Deletes the repo of `source`
fn delete_source(source: common::Source) {
    let path = source.path();
    drop(source);
    assert!(!Path::new(&path).exists(), "{path} still exists");
}

#[test]
fn repo_set_url_with_a_lost_cache_fetches_the_pinned_commits_from_the_old_url() {
    let env = Env::new();
    let (old_source, target, source, new) = deployed_target_without_cache(&env);

    let changed = env.run(&["repo", "set-url", "src", &source.url()]);
    assert_eq!(code(&changed), 0, "{}", stderr(&changed));
    assert_eq!(
        stderr(&changed),
        format!(
            "deployed in: {}\n  run cadep update <target>\n",
            target_key(target.path())
        )
    );
    assert_eq!(first_repo_commit(&env), new);

    delete_source(old_source);
    env.run_ok(&["undeploy", "src", path_str(target.path())]);
    assert!(!agent_file(&target, "foo").exists());
}

#[test]
fn repo_set_url_warns_about_lost_pinned_commits_and_undeploy_with_force_works() {
    let env = Env::new();
    let (old_source, target, source, new) = deployed_target_without_cache(&env);
    let old = first_repo_commit(&env);
    delete_source(old_source);

    let changed = env.run(&["repo", "set-url", "src", &source.url()]);
    assert_eq!(code(&changed), 0, "{}", stderr(&changed));
    // one warning for the two records of the commit, with the git error of each url
    let warnings = stderr(&changed);
    let start = format!(
        "deployed in: {}\n  run cadep update <target>\n\
         warning: src: cannot fetch commits of deployed assets from the new or the old url: {}\n  \
         git fetch ",
        target_key(target.path()),
        &old[..7]
    );
    assert!(warnings.starts_with(&start), "{warnings}");
    assert_eq!(warnings.matches("warning:").count(), 1, "{warnings}");
    assert_eq!(warnings.matches("\n  git fetch ").count(), 2, "{warnings}");
    assert!(
        warnings.ends_with(
            "\n  run cadep update <target> --force to replace the assets, \
             or cadep undeploy src <target> --force to remove them\n"
        ),
        "{warnings}"
    );
    assert_eq!(first_repo_commit(&env), new);

    let dir = path_str(target.path());
    let refused = env.run(&["undeploy", "src", dir]);
    assert_eq!(code(&refused), 1);
    assert!(agent_file(&target, "foo").exists());
    env.run_ok(&["undeploy", "src", dir, "--force"]);
    assert!(!agent_file(&target, "foo").exists());
    assert!(!skill_dir(&target, "bar").exists());
}

#[test]
fn repo_set_url_warning_says_why_without_credentials() {
    let env = Env::new();
    let (_old_source, _target, source, _) = deployed_target_without_cache(&env);
    let mut config = env.config_json();
    config["repos"][0]["url"] = "https://user:TOKEN@host.invalid/o/r.git".into();
    write_config(&env, &config);

    // the old url is not reachable: its protocol is not allowed
    let changed = env
        .command(&["repo", "set-url", "src", &source.url()])
        .env("GIT_ALLOW_PROTOCOL", "file")
        .output()
        .expect("run cadep");
    assert_eq!(code(&changed), 0, "{}", stderr(&changed));
    assert!(
        stderr(&changed).contains("transport 'https' not allowed"),
        "{}",
        stderr(&changed)
    );
    assert!(!stderr(&changed).contains("TOKEN"), "{}", stderr(&changed));
    assert!(!stdout(&changed).contains("TOKEN"), "{}", stdout(&changed));
}

#[test]
fn repo_set_url_with_a_failed_config_save_keeps_the_old_cache() {
    let env = Env::new();
    let (old_source, target) = deployed_target(&env);
    let config = env.config_json();
    let caches = names(&env.cache.path().join("repos"));
    delete_source(old_source);
    let source = common::Source::new();
    source.commit(OTHER_FOO_BAR_V2, &[]);
    // a dir at the path of the temp file: only the save of the config fails
    let blocker = env.config.path().join("cadep.json.tmp");
    std::fs::create_dir(&blocker).expect("create blocker dir");

    let changed = env.run(&["repo", "set-url", "src", &source.url()]);
    assert_eq!(code(&changed), 1);
    let reason = format!("error: cannot write {}", blocker.display());
    assert!(stderr(&changed).contains(&reason), "{}", stderr(&changed));
    assert_eq!(stdout(&changed), "");
    assert_eq!(env.config_json(), config);
    assert_keeps(&env, &caches);

    std::fs::remove_dir(&blocker).expect("remove blocker dir");
    // needs the pinned commit, which the old cache has
    env.run_ok(&["undeploy", "src", path_str(target.path())]);
    assert!(!agent_file(&target, "foo").exists());
}

// git for Windows refuses paths of 260 characters or more without `core.longpaths`, which the
// isolated configuration of the tests does not set
#[cfg(windows)]
#[test]
fn repo_set_url_keeps_the_old_cache_when_the_new_path_is_too_long_for_git() {
    // the cache dir itself is short enough, its object files are not
    const CACHE_PATH_LENGTH: usize = 240;
    let env = Env::new();
    let (source, target) = deployed_target(&env);
    let config = env.config_json();
    let repos = env.cache.path().join("repos");
    let caches = names(&repos);
    // file name of the cache: the url with other characters, `-`, a 16-digit hash, `.git`
    let base = "https://host.invalid/";
    let fixed = path_str(&repos).len() + 1 + base.len() + "-0123456789abcdef.git".len();
    let url = format!("{base}{}", "x".repeat(CACHE_PATH_LENGTH - fixed));

    let changed = env
        .command(&["repo", "set-url", "src", &url])
        .env("GIT_ALLOW_PROTOCOL", "file")
        .env("GIT_CONFIG_COUNT", "1")
        .env(
            "GIT_CONFIG_KEY_0",
            format!("url.{}.insteadOf", source.url()),
        )
        .env("GIT_CONFIG_VALUE_0", &url)
        .output()
        .expect("run cadep");
    assert_eq!(code(&changed), 1, "{}", stdout(&changed));
    assert!(
        stderr(&changed).contains("error: git "),
        "{}",
        stderr(&changed)
    );
    assert_eq!(stdout(&changed), "");
    assert_eq!(env.config_json(), config);
    assert_keeps(&env, &caches);
    delete_source(source);
    env.run_ok(&["undeploy", "src", path_str(target.path())]);
}

#[test]
fn repo_set_url_changes_the_credentials_of_a_cache_shared_with_another_alias() {
    let env = Env::new();
    let (source, _) = source_with_assets();
    let urls = ["one:T1", "two:T2", "two:T3"]
        .map(|credentials| format!("https://{credentials}@host.invalid/o/r.git"));
    // git reads all urls from the local repo: no network access
    let run = |args: &[&str]| {
        let mut command = env.command(args);
        command
            .env("GIT_ALLOW_PROTOCOL", "file")
            .env("GIT_CONFIG_COUNT", urls.len().to_string());
        for (i, url) in urls.iter().enumerate() {
            command
                .env(
                    format!("GIT_CONFIG_KEY_{i}"),
                    format!("url.{}.insteadOf", source.url()),
                )
                .env(format!("GIT_CONFIG_VALUE_{i}"), url);
        }
        command.output().expect("run cadep")
    };
    for (alias, url) in ["one", "two"].iter().zip(&urls) {
        let added = run(&["repo", "add", alias, url]);
        assert_eq!(code(&added), 0, "{}", stderr(&added));
    }
    let caches = names(&env.cache.path().join("repos"));
    let mut expected = env.config_json();

    let changed = run(&["repo", "set-url", "two", &urls[2]]);
    assert_eq!(code(&changed), 0, "{}", stderr(&changed));
    expected["repos"][1]["url"] = urls[2].as_str().into();
    assert_eq!(env.config_json(), expected);
    assert_eq!(names(&env.cache.path().join("repos")), caches);

    // the exact url of the other alias stays refused
    let refused = run(&["repo", "set-url", "two", &urls[0]]);
    assert_eq!(code(&refused), 1);
    assert!(
        stderr(&refused).contains("is already registered as `one`\n"),
        "{}",
        stderr(&refused)
    );
    assert_eq!(env.config_json(), expected);
}

#[test]
fn repo_set_url_keeps_the_cache_that_another_alias_shares() {
    let env = Env::new();
    let (old_source, _) = source_with_assets();
    let urls = ["one:T1", "two:T2"]
        .map(|credentials| format!("https://{credentials}@host.invalid/o/r.git"));
    // git reads both urls from the local repo: no network access
    let run = |args: &[&str]| {
        let mut command = env.command(args);
        command
            .env("GIT_ALLOW_PROTOCOL", "file")
            .env("GIT_CONFIG_COUNT", urls.len().to_string());
        for (i, url) in urls.iter().enumerate() {
            command
                .env(
                    format!("GIT_CONFIG_KEY_{i}"),
                    format!("url.{}.insteadOf", old_source.url()),
                )
                .env(format!("GIT_CONFIG_VALUE_{i}"), url);
        }
        let output = command.output().expect("run cadep");
        assert_eq!(code(&output), 0, "{args:?}: {}", stderr(&output));
    };
    let targets = [claude_target(), claude_target()];
    for ((alias, url), target) in ["one", "two"].iter().zip(&urls).zip(&targets) {
        run(&["repo", "add", alias, url]);
        run(&["deploy", alias, path_str(target.path())]);
    }
    let source = common::Source::new();
    source.commit(OTHER_FOO_BAR_V2, &[]);

    env.run_ok(&["repo", "set-url", "two", &source.url()]);
    delete_source(old_source);
    // each needs the old pinned commit: `one` at the old cache key, `two` at the new one
    for (alias, target) in ["one", "two"].iter().zip(&targets) {
        env.run_ok(&["undeploy", alias, path_str(target.path())]);
        assert!(!agent_file(target, "foo").exists(), "{alias}");
    }
}

#[test]
fn repo_set_url_to_a_folder_treats_a_stored_head_as_no_ref() {
    let env = Env::new();
    let (source, _) = source_with_assets();
    env.run_ok(&["repo", "add", "src", &source.url(), "--ref", "HEAD"]);
    assert_eq!(env.config_json()["repos"][0]["ref"], "HEAD");
    let (_root, folder) = plain_folder("folder", FOLDER_FILES);

    let changed = env.run(&["repo", "set-url", "src", path_str(&folder)]);
    assert_eq!(code(&changed), 0, "{}", stderr(&changed));
    let config = env.config_json();
    assert_eq!(config["repos"][0]["url"], target_key(&folder));
    assert_eq!(config["repos"][0].get("ref"), None);
}

// deploy with patterns (deploy-pick-plan.md, steps 4-7)
// ASSUMPTION: a pick on an alias with a `picks` entry appends its new patterns after the stored
// ones, so the update hint lists them in that order

const AGENT_REVIEW_A: &[u8] = b"---\nname: review-a\ndescription: reviews a\n---\n";
const SKILL_REVIEW_B: &[u8] = b"---\nname: review-b\ndescription: reviews b\n---\n";

/// Commits agents `review-a` and `lint`, skills `review-b` and `lint`, and the invalid agent
/// `broken`; returns the commit
fn commit_pick_assets(source: &common::Source) -> String {
    source.commit(
        &[
            ("agents/review-a.md", AGENT_REVIEW_A),
            (
                "agents/lint.md",
                b"---\nname: lint\ndescription: lints code\n---\n",
            ),
            ("agents/broken.md", b"no frontmatter\n"),
            ("skills/review-b/SKILL.md", SKILL_REVIEW_B),
            (
                "skills/lint/SKILL.md",
                b"---\nname: lint\ndescription: lints docs\n---\n",
            ),
        ],
        &[],
    )
}

/// Source of `commit_pick_assets` registered as `src`
fn pick_source(env: &Env) -> (common::Source, String) {
    let source = common::Source::new();
    let commit = commit_pick_assets(&source);
    env.run_ok(&["repo", "add", "src", &source.url()]);
    (source, commit)
}

/// `added <alias> at <short>: ...` line of the assets of `commit_pick_assets`
fn added_line(alias: &str, commit: &str) -> String {
    format!(
        "added {alias} at {}: skills=2 claude-code=2 grok-build=2 invalid=1\n",
        &commit[..7]
    )
}

#[test]
fn deploy_with_patterns_writes_only_the_matching_assets() {
    // patterns only filter the scan: an asset that no pattern matches gets no file and no record
    let env = Env::new();
    let (_source, commit) = pick_source(&env);
    let target = claude_target();

    let deployed = env.run(&["deploy", "src", path_str(target.path()), "review-*"]);
    assert_eq!(code(&deployed), 0, "{}", stderr(&deployed));
    assert!(
        stderr(&deployed).contains(&summary(2, 0, 0)),
        "{}",
        stderr(&deployed)
    );
    let claude = target.path().join(".claude");
    assert_eq!(names(&claude.join("agents")), ["review-a.md"]);
    assert_eq!(names(&claude.join("skills")), ["review-b"]);
    assert_eq!(read(agent_file(&target, "review-a")), AGENT_REVIEW_A);
    let record = |kind, name, path| record_json(kind, name, "src", path, &commit);
    assert_eq!(
        env.config_json()["targets"],
        serde_json::json!([{
            "path": target_key(target.path()),
            "records": [
                record("agent", "review-a", "agents/review-a.md"),
                record("skill", "review-b", "skills/review-b"),
            ],
            "picks": { "src": ["review-*"] }
        }])
    );
}

#[test]
fn deploy_with_a_pattern_selects_an_agent_and_a_skill_of_the_same_name() {
    // kind is not given on deploy, so one name selects both kinds
    let env = Env::new();
    let _source = pick_source(&env);
    let target = claude_target();

    let deployed = env.run(&["deploy", "src", path_str(target.path()), "lint"]);
    assert_eq!(code(&deployed), 0, "{}", stderr(&deployed));
    let claude = target.path().join(".claude");
    assert_eq!(names(&claude.join("agents")), ["lint.md"]);
    assert_eq!(names(&claude.join("skills")), ["lint"]);
    assert_eq!(record_keys(&env), ["agent lint src", "skill lint src"]);
}

#[test]
fn deploy_with_kind_patterns_selects_all_agents_or_all_skills() {
    // a kind prefix deploys one kind of a source without listing its names
    let env = Env::new();
    let _source = pick_source(&env);
    let target = claude_target();
    let dir = path_str(target.path());
    let claude = target.path().join(".claude");

    let deployed = env.run(&["deploy", "src", dir, "agent:*"]);
    assert_eq!(code(&deployed), 0, "{}", stderr(&deployed));
    assert!(
        stderr(&deployed).contains(&summary(2, 0, 0)),
        "{}",
        stderr(&deployed)
    );
    assert_eq!(names(&claude), ["agents"]);
    assert_eq!(names(&claude.join("agents")), ["lint.md", "review-a.md"]);
    assert_eq!(record_keys(&env), ["agent lint src", "agent review-a src"]);

    let deployed = env.run(&["deploy", "src", dir, "skill:*"]);
    assert_eq!(code(&deployed), 0, "{}", stderr(&deployed));
    assert!(
        stderr(&deployed).contains(&summary(2, 0, 0)),
        "{}",
        stderr(&deployed)
    );
    assert_eq!(names(&claude.join("skills")), ["lint", "review-b"]);
    assert_eq!(
        record_keys(&env),
        [
            "agent lint src",
            "agent review-a src",
            "skill lint src",
            "skill review-b src"
        ]
    );
    assert_eq!(
        env.config_json()["targets"][0]["picks"],
        serde_json::json!({ "src": ["agent:*", "skill:*"] })
    );
}

#[test]
fn deploy_with_a_kind_pattern_selects_only_that_kind_of_a_shared_name() {
    // the kind prefix tells apart an agent and a skill of the same name; the prefix has no case
    let env = Env::new();
    let _source = pick_source(&env);
    let target = claude_target();
    let dir = path_str(target.path());
    let claude = target.path().join(".claude");

    let deployed = env.run(&["deploy", "src", dir, "skill:lint"]);
    assert_eq!(code(&deployed), 0, "{}", stderr(&deployed));
    assert_eq!(names(&claude), ["skills"]);
    assert_eq!(names(&claude.join("skills")), ["lint"]);
    assert_eq!(record_keys(&env), ["skill lint src"]);

    let deployed = env.run(&["deploy", "src", dir, "Agent:lint"]);
    assert_eq!(code(&deployed), 0, "{}", stderr(&deployed));
    assert!(
        stderr(&deployed).contains(&summary(1, 0, 0)),
        "{}",
        stderr(&deployed)
    );
    assert_eq!(names(&claude.join("agents")), ["lint.md"]);
    assert_eq!(record_keys(&env), ["skill lint src", "agent lint src"]);
}

#[test]
fn deploy_with_an_unknown_kind_is_a_usage_error() {
    // a typo in the kind must not fall back to a plain glob that silently matches nothing
    let env = Env::new();
    let _source = pick_source(&env);
    let target = claude_target();
    let config = env.config_json();

    for (pattern, kind) in [("agents:*", "agents"), ("foo:bar", "foo")] {
        let deployed = env.run(&["deploy", "src", path_str(target.path()), pattern]);
        assert_eq!(code(&deployed), 2, "{pattern}");
        let message =
            format!("invalid pattern '{pattern}': unknown kind '{kind}'\n  use agent or skill");
        assert!(
            stderr(&deployed).contains(&message),
            "{pattern}: {}",
            stderr(&deployed)
        );
        assert!(
            names(&target.path().join(".claude")).is_empty(),
            "{pattern}"
        );
        assert_eq!(env.config_json(), config, "{pattern}");
    }
}

#[test]
fn deploy_with_a_pattern_that_matches_nothing_fails_but_the_other_patterns_still_write() {
    // one bad pattern is a counted error, not a stop; it is not stored in `picks`
    let env = Env::new();
    let _source = pick_source(&env);
    let target = claude_target();

    let deployed = env.run(&["deploy", "src", path_str(target.path()), "nope", "review-a"]);
    assert_eq!(code(&deployed), 1);
    assert!(
        stderr(&deployed).contains("error: nope: no asset matches\n")
            && stderr(&deployed).contains(&summary(1, 0, 1)),
        "{}",
        stderr(&deployed)
    );
    assert_eq!(
        stdout(&deployed),
        "written\tclaude-code\tagent\treview-a\tsrc\n"
    );
    let claude = target.path().join(".claude");
    assert_eq!(names(&claude), ["agents"]);
    assert_eq!(names(&claude.join("agents")), ["review-a.md"]);
    assert_eq!(record_keys(&env), ["agent review-a src"]);
    assert_eq!(
        env.config_json()["targets"][0]["picks"],
        serde_json::json!({ "src": ["review-a"] })
    );
}

#[test]
fn deploy_with_a_pattern_that_matches_only_an_invalid_asset_shows_the_reason() {
    // an invalid asset is never delivered; the user learns why the pattern selected nothing
    let env = Env::new();
    let _source = pick_source(&env);
    let target = claude_target();
    let config = env.config_json();

    let deployed = env.run(&["deploy", "src", path_str(target.path()), "brok*"]);
    assert_eq!(code(&deployed), 1);
    assert!(
        stderr(&deployed).contains("error: brok*: broken is invalid: no frontmatter\n")
            && stderr(&deployed).contains(&summary(0, 0, 1)),
        "{}",
        stderr(&deployed)
    );
    assert!(names(&target.path().join(".claude")).is_empty());
    assert_eq!(env.config_json(), config);
}

#[test]
fn deploy_from_an_unregistered_url_registers_the_alias_of_its_last_part() {
    // each record reaches its URL through an alias, so a new source is registered implicitly
    let env = Env::new();
    let source = common::Source::named("review-src");
    let commit = commit_pick_assets(&source);
    let target = claude_target();

    let deployed = env.run(&["deploy", &source.url(), path_str(target.path()), "review-*"]);
    assert_eq!(code(&deployed), 0, "{}", stderr(&deployed));
    let err = stderr(&deployed);
    assert!(
        err.starts_with(&header(target.path(), "claude-code"))
            && err.contains(&added_line("review-src", &commit))
            && err.ends_with(&summary(2, 0, 0)),
        "{err}"
    );
    let config = env.config_json();
    assert_eq!(
        config["repos"],
        serde_json::json!([{ "alias": "review-src", "url": source.url(), "commit": commit }])
    );
    assert_eq!(
        record_keys(&env),
        ["agent review-a review-src", "skill review-b review-src"]
    );
    for record in first_records(&env) {
        assert_eq!(record["commit"], commit.as_str());
    }
    assert_eq!(
        config["targets"][0]["picks"],
        serde_json::json!({ "review-src": ["review-*"] })
    );
}

#[test]
fn deploy_from_another_form_of_a_registered_url_uses_its_alias_and_fetches_it() {
    // `same_url` ignores a trailing `/` and a `.git` suffix; a registered source is fetched
    let mut forms: Vec<fn(&str) -> String> = vec![|url| format!("{url}.git")];
    // a local path on Windows ends with `\`, which `same_url` keeps
    if cfg!(unix) {
        forms.push(|url| format!("{url}/"));
    }
    let review_a_v2: &[u8] = b"---\nname: review-a\ndescription: v2\n---\n";
    for form in forms {
        let env = Env::new();
        let source = common::Source::new();
        commit_pick_assets(&source);
        let url = source.url();
        env.run_ok(&["repo", "add", "mine", &url]);
        let new = source.commit(&[("agents/review-a.md", review_a_v2)], &[]);
        let target = claude_target();

        let deployed = env.run(&["deploy", &form(&url), path_str(target.path()), "review-a"]);
        assert_eq!(code(&deployed), 0, "{}", stderr(&deployed));
        assert!(
            !stderr(&deployed).contains("added "),
            "{}",
            stderr(&deployed)
        );
        let repos = &env.config_json()["repos"];
        assert_eq!(repos.as_array().map(Vec::len), Some(1));
        assert_eq!(repos[0]["commit"], new.as_str());
        assert_eq!(record_keys(&env), ["agent review-a mine"]);
        assert_eq!(first_records(&env)[0]["commit"], new.as_str());
        assert_eq!(read(agent_file(&target, "review-a")), review_a_v2);
    }
}

#[test]
fn deploy_from_an_unregistered_alias_like_value_changes_neither_config_nor_cache() {
    // a value shaped like an alias is a typo of an alias, not a URL: git does not run
    let env = Env::new();
    let _source = pick_source(&env);
    let target = claude_target();
    let config_path = env.config.path().join("cadep.json");
    let config = read(&config_path);
    let cache = names(&env.cache.path().join("repos"));

    let deployed = env.run(&["deploy", "review-src", path_str(target.path()), "review-*"]);
    assert_stopped(&deployed, "unknown alias review-src");
    assert_eq!(read(&config_path), config);
    assert_eq!(names(&env.cache.path().join("repos")), cache);
    assert!(names(&target.path().join(".claude")).is_empty());
}

#[test]
fn deploy_from_a_relative_path_shaped_like_an_alias_registers_it() {
    // an existing local path is a source even when its text matches the alias pattern
    let env = Env::new();
    let source = common::Source::named("review-src");
    commit_pick_assets(&source);
    let path = source.path();
    let parent = Path::new(&path).parent().expect("source temp dir");
    let target = claude_target();

    let deployed = env.run_in(
        parent,
        &["deploy", "review-src", path_str(target.path()), "review-a"],
    );
    assert_eq!(code(&deployed), 0, "{}", stderr(&deployed));
    let config = env.config_json();
    assert_eq!(config["repos"][0]["alias"], "review-src");
    assert_eq!(config["repos"][0]["url"], target_key(Path::new(&path)));
    // a folder source commit is a snapshot, not the git HEAD
    let commit = first_repo_commit(&env);
    assert!(
        stderr(&deployed).contains(&added_line("review-src", &commit)),
        "{}",
        stderr(&deployed)
    );
    assert_eq!(record_keys(&env), ["agent review-a review-src"]);
    assert_eq!(first_records(&env)[0]["commit"], commit.as_str());
}

#[test]
fn deploy_from_a_url_with_an_invalid_derived_alias_fails_with_the_repo_add_hint() {
    // the user can still register the source under an alias of their choice
    let env = Env::new();
    let source = common::Source::named("Bad_Name");
    commit_pick_assets(&source);
    let target = claude_target();

    let deployed = env.run(&["deploy", &source.url(), path_str(target.path()), "review-*"]);
    assert_eq!(code(&deployed), 1);
    let error = format!(
        "error: cannot register {} as bad_name: invalid alias: does not match \
         ^[a-z0-9]+(-[a-z0-9]+)*$\n  run cadep repo add <alias> ",
        source.url()
    );
    assert!(stderr(&deployed).contains(&error), "{}", stderr(&deployed));
    assert_eq!(env.config_json(), serde_json::Value::Null);
    assert!(names(&target.path().join(".claude")).is_empty());
}

#[test]
fn deploy_from_a_url_whose_derived_alias_is_in_use_fails_with_the_repo_add_hint() {
    // two sources with the same last URL part must not share one alias
    let env = Env::new();
    let first = common::Source::named("review-src");
    commit_pick_assets(&first);
    env.run_ok(&["repo", "add", "review-src", &first.url()]);
    let second = common::Source::named("review-src");
    commit_pick_assets(&second);
    let target = claude_target();
    let config_path = env.config.path().join("cadep.json");
    let config = read(&config_path);

    let deployed = env.run(&["deploy", &second.url(), path_str(target.path()), "review-*"]);
    assert_eq!(code(&deployed), 1);
    let error = format!(
        "error: cannot register {} as review-src: alias already used by {}\n  \
         run cadep repo add <alias> ",
        second.url(),
        first.url()
    );
    assert!(stderr(&deployed).contains(&error), "{}", stderr(&deployed));
    assert_eq!(read(&config_path), config);
    assert!(names(&target.path().join(".claude")).is_empty());
}

#[test]
fn deploy_from_a_url_without_a_repository_name_fails_before_git_runs() {
    // an empty last URL part gives no alias; user decision: reject, do not guess one
    let env = Env::new();
    let source = common::Source::new();
    commit_pick_assets(&source);
    let target = claude_target();

    for url in [
        format!("{}/", source.url()),
        "https://host.invalid/o/r/".to_owned(),
    ] {
        // git refuses the https protocol before any network access, should the check come late
        let deployed = env
            .command(&["deploy", &url, path_str(target.path()), "review-*"])
            .env("GIT_ALLOW_PROTOCOL", "file")
            .output()
            .expect("run cadep");
        assert_eq!(code(&deployed), 1, "{url}");
        assert!(
            stderr(&deployed).contains("error: cannot register ")
                && stderr(&deployed)
                    .contains(": no repository name in the URL\n  run cadep repo add <alias> "),
            "{}",
            stderr(&deployed)
        );
        assert_eq!(env.config_json(), serde_json::Value::Null);
        assert!(names(env.cache.path()).is_empty(), "{url}");
    }
}

#[test]
fn deploy_from_an_unregistered_url_registers_it_only_when_a_record_is_written() {
    // a run that writes nothing leaves the config unchanged; `--force` replaces untracked files
    let env = Env::new();
    let source = common::Source::named("review-src");
    let commit = commit_pick_assets(&source);
    let target = claude_target();
    let dir = path_str(target.path());
    let claude = target.path().join(".claude");
    let agent = claude.join("agents").join("review-a.md");
    let skill = claude.join("skills").join("review-b");
    std::fs::create_dir(claude.join("agents")).expect("create agents dir");
    std::fs::create_dir_all(&skill).expect("create skill dir");
    std::fs::write(&agent, b"mine\n").expect("write untracked agent");
    std::fs::write(skill.join("SKILL.md"), b"mine\n").expect("write untracked skill");
    let url = source.url();

    let blocked = env.run(&["deploy", &url, dir, "review-*"]);
    assert_eq!(code(&blocked), 1);
    let err = stderr(&blocked);
    assert!(
        err.contains("error: claude-code agent review-a: untracked file conflict")
            && err.contains("error: claude-code skill review-b: untracked file conflict")
            && err.contains(&summary(0, 0, 2))
            && !err.contains("added "),
        "{err}"
    );
    assert_eq!(env.config_json(), serde_json::Value::Null);
    assert_eq!(read(&agent), b"mine\n");

    let forced = env.run(&["deploy", &url, dir, "review-*", "--force"]);
    assert_eq!(code(&forced), 0, "{}", stderr(&forced));
    assert!(
        stderr(&forced).contains(&added_line("review-src", &commit))
            && stderr(&forced).contains(&summary(2, 0, 0)),
        "{}",
        stderr(&forced)
    );
    assert_eq!(read(&agent), AGENT_REVIEW_A);
    assert_eq!(names(&skill), ["SKILL.md"]);
    assert_eq!(read(skill.join("SKILL.md")), SKILL_REVIEW_B);
    assert_eq!(env.config_json()["repos"][0]["alias"], "review-src");
    assert_eq!(
        record_keys(&env),
        ["agent review-a review-src", "skill review-b review-src"]
    );
}

#[test]
fn deploy_from_an_unregistered_url_to_a_target_without_coding_agent_folder_does_not_fetch() {
    // the folder check comes before any fetch, so a wrong target costs no network
    let env = Env::new();
    let source = common::Source::named("review-src");
    commit_pick_assets(&source);
    let target = tempfile::tempdir().expect("target dir");

    let deployed = env.run(&["deploy", &source.url(), path_str(target.path()), "review-*"]);
    assert_stopped(&deployed, &no_folder_reason(target.path()));
    assert_eq!(env.config_json(), serde_json::Value::Null);
    assert!(names(env.cache.path()).is_empty());
    assert!(names(target.path()).is_empty());
}

#[test]
fn update_with_a_pick_suggests_only_new_assets_that_match_its_patterns() {
    // the user picked a subset; a hint for every new upstream asset would be noise
    let env = Env::new();
    let (source, _) = pick_source(&env);
    let target = claude_target();
    let dir = path_str(target.path());
    env.run_ok(&["deploy", "src", dir, "review-*"]);
    env.run_ok(&["deploy", "src", dir, "lint", "review-*"]);
    assert_eq!(
        env.config_json()["targets"][0]["picks"],
        serde_json::json!({ "src": ["review-*", "lint"] })
    );
    source.commit(&[("agents/other.md", &asset_md("other"))], &[]);

    let updated = env.run(&["update", dir]);
    assert_eq!(code(&updated), 0, "{}", stderr(&updated));
    assert!(
        !stderr(&updated).contains("new assets"),
        "{}",
        stderr(&updated)
    );

    source.commit(
        &[(
            "agents/review-c.md",
            b"---\nname: review-c\ndescription: reviews c\n---\n",
        )],
        &[],
    );
    let updated = env.run(&["update", dir]);
    assert_eq!(code(&updated), 0, "{}", stderr(&updated));
    let suggestion = new_assets_hint("src", target.path(), " 'review-*' 'lint'");
    assert!(
        stderr(&updated).contains(&suggestion),
        "{}",
        stderr(&updated)
    );
}

#[test]
fn update_with_a_kind_pick_suggests_only_new_assets_of_that_kind() {
    // a stored kind pattern is read with the deploy rule: a new skill is not a new agent
    let env = Env::new();
    let (source, _) = pick_source(&env);
    let target = claude_target();
    let dir = path_str(target.path());
    env.run_ok(&["deploy", "src", dir, "agent:*"]);
    source.commit(&[("skills/other/SKILL.md", &asset_md("other"))], &[]);

    let updated = env.run(&["update", dir]);
    assert_eq!(code(&updated), 0, "{}", stderr(&updated));
    assert!(
        !stderr(&updated).contains("new assets"),
        "{}",
        stderr(&updated)
    );

    source.commit(&[("agents/other.md", &asset_md("other"))], &[]);
    let updated = env.run(&["update", dir]);
    assert_eq!(code(&updated), 0, "{}", stderr(&updated));
    let suggestion = new_assets_hint("src", target.path(), " 'agent:*'");
    assert!(
        stderr(&updated).contains(&suggestion),
        "{}",
        stderr(&updated)
    );
}

#[test]
fn update_with_a_folder_pick_suggests_only_new_assets_directly_in_that_folder() {
    // `implement/*` takes one folder level, on deploy and on the hint of update
    let env = Env::new();
    let source = common::Source::new();
    source.commit(
        &[
            (
                "agents/implement/coder.md",
                b"---\nname: coder\ndescription: writes code\n---\n",
            ),
            (
                "agents/implement/specialists/expert.md",
                b"---\nname: expert\ndescription: knows one stack\n---\n",
            ),
            (
                "skills/implement/build/SKILL.md",
                b"---\nname: build\ndescription: builds code\n---\n",
            ),
            (
                "skills/implement/specialists/tune/SKILL.md",
                b"---\nname: tune\ndescription: tunes code\n---\n",
            ),
        ],
        &[],
    );
    env.run_ok(&["repo", "add", "src", &source.url()]);
    let target = claude_target();
    let dir = path_str(target.path());

    let deployed = env.run(&["deploy", "src", dir, "implement/*"]);
    assert_eq!(code(&deployed), 0, "{}", stderr(&deployed));
    assert!(
        stderr(&deployed).contains(&summary(2, 0, 0)),
        "{}",
        stderr(&deployed)
    );
    let claude = target.path().join(".claude");
    assert_eq!(names(&claude.join("agents")), ["coder.md"]);
    assert_eq!(names(&claude.join("skills")), ["build"]);
    assert_eq!(record_keys(&env), ["agent coder src", "skill build src"]);
    assert_eq!(
        env.config_json()["targets"][0]["picks"],
        serde_json::json!({ "src": ["implement/*"] })
    );

    source.commit(
        &[("agents/implement/specialists/other.md", &asset_md("other"))],
        &[],
    );
    let updated = env.run(&["update", dir]);
    assert_eq!(code(&updated), 0, "{}", stderr(&updated));
    assert!(
        !stderr(&updated).contains("new assets"),
        "{}",
        stderr(&updated)
    );

    source.commit(
        &[(
            "agents/implement/tester.md",
            b"---\nname: tester\ndescription: tests code\n---\n",
        )],
        &[],
    );
    let updated = env.run(&["update", dir]);
    assert_eq!(code(&updated), 0, "{}", stderr(&updated));
    let suggestion = new_assets_hint("src", target.path(), " 'implement/*'");
    assert!(
        stderr(&updated).contains(&suggestion),
        "{}",
        stderr(&updated)
    );
}

#[test]
fn deploy_with_patterns_after_a_full_deploy_adds_no_pick() {
    // records without an entry come from a full deploy; a later pick must not narrow its hint
    let env = Env::new();
    let (source, _) = pick_source(&env);
    let target = claude_target();
    let dir = path_str(target.path());
    env.run_ok(&["deploy", "src", dir]);
    source.commit(
        &[
            (
                "agents/review-c.md",
                b"---\nname: review-c\ndescription: reviews c\n---\n",
            ),
            ("agents/other.md", &asset_md("other")),
        ],
        &[],
    );

    let deployed = env.run(&["deploy", "src", dir, "review-c"]);
    assert_eq!(code(&deployed), 0, "{}", stderr(&deployed));
    assert_eq!(
        names(&target.path().join(".claude").join("agents")),
        ["lint.md", "review-a.md", "review-c.md"]
    );
    assert_eq!(env.config_json()["targets"][0].get("picks"), None);
}

#[test]
fn undeploy_removes_the_pick_of_that_alias_only() {
    // a pick without records of its alias is stale and must not drive a later hint
    let env = Env::new();
    let _source = pick_source(&env);
    let _other = deploy_source(&env, "other");
    let target = claude_target();
    let dir = path_str(target.path());
    env.run_ok(&["deploy", "src", dir, "review-a"]);
    env.run_ok(&["deploy", "other", dir, "foo"]);
    assert_eq!(
        env.config_json()["targets"][0]["picks"],
        serde_json::json!({ "src": ["review-a"], "other": ["foo"] })
    );

    let undeployed = env.run(&["undeploy", "src", dir]);
    assert_eq!(code(&undeployed), 0, "{}", stderr(&undeployed));
    assert_eq!(
        env.config_json()["targets"][0]["picks"],
        serde_json::json!({ "other": ["foo"] })
    );
    assert_eq!(record_keys(&env), ["agent foo other"]);
}

#[test]
fn deploy_without_patterns_that_writes_nothing_still_removes_the_pick() {
    // the pick goes with the full deploy, not with a write: all assets can be tracked already
    let env = Env::new();
    let (source, _) = pick_source(&env);
    let target = claude_target();
    let dir = path_str(target.path());
    env.run_ok(&["deploy", "src", dir, "review-*", "lint"]);

    let deployed = env.run(&["deploy", "src", dir]);
    assert_eq!(code(&deployed), 0, "{}", stderr(&deployed));
    assert!(
        stderr(&deployed).contains(&summary(0, 4, 0)),
        "{}",
        stderr(&deployed)
    );
    assert_eq!(env.config_json()["targets"][0].get("picks"), None);

    source.commit(&[("agents/other.md", &asset_md("other"))], &[]);
    let updated = env.run(&["update", dir]);
    assert_eq!(code(&updated), 0, "{}", stderr(&updated));
    let suggestion = new_assets_hint("src", target.path(), "");
    assert!(
        stderr(&updated).contains(&suggestion),
        "{}",
        stderr(&updated)
    );
}

#[test]
fn update_hint_leaves_out_stored_patterns_that_select_no_asset_anymore() {
    // the suggested deploy must not fail on a pattern whose assets are gone upstream
    let env = Env::new();
    let (source, _) = pick_source(&env);
    let target = claude_target();
    let dir = path_str(target.path());
    env.run_ok(&["deploy", "src", dir, "review-*", "lint"]);
    source.commit(
        &[(
            "agents/review-c.md",
            b"---\nname: review-c\ndescription: reviews c\n---\n",
        )],
        &["agents/lint.md", "skills/lint/SKILL.md"],
    );

    let updated = env.run(&["update", dir]);
    assert_eq!(code(&updated), 0, "{}", stderr(&updated));
    let suggestion = new_assets_hint("src", target.path(), " 'review-*'");
    assert!(
        stderr(&updated).contains(&suggestion),
        "{}",
        stderr(&updated)
    );
    env.run_ok(&["deploy", "src", dir, "review-*"]);
}

// folder sources: a source whose url is an absolute path; cadep reads the working tree

/// Files of a folder source: agent `foo`, invalid agent `bad`, skill `bar` with one extra file
const FOLDER_FILES: &[(&str, &[u8])] = &[
    ("agents/foo.md", AGENT_FOO),
    ("agents/bad.md", b"no frontmatter\n"),
    ("skills/bar/SKILL.md", SKILL_BAR),
    ("skills/bar/refs/notes.md", SKILL_BAR_NOTES),
];

const SKILL_BAR_V2: &[u8] = b"---\nname: bar\ndescription: does bar v2\n---\n";
const SKILL_BAR_V3: &[u8] = b"---\nname: bar\ndescription: does bar v3\n---\n";

/// Folder `<temp dir>/<name>` with `files` and no git repo; it lives as long as the `TempDir`
fn plain_folder(name: &str, files: &[(&str, &[u8])]) -> (TempDir, PathBuf) {
    let root = tempfile::tempdir().expect("folder temp dir");
    let folder = root.path().join(name);
    std::fs::create_dir(&folder).expect("create folder");
    write_files(&folder, files);
    (root, folder)
}

/// `FOLDER_FILES` folder registered as `src`
fn folder_source(env: &Env) -> (TempDir, PathBuf) {
    let (root, folder) = plain_folder("folder", FOLDER_FILES);
    env.run_ok(&["repo", "add", "src", path_str(&folder)]);
    (root, folder)
}

/// `folder_source` deployed into a new target
fn deployed_folder(env: &Env) -> (TempDir, PathBuf, TempDir) {
    let (root, folder) = folder_source(env);
    let target = claude_target();
    env.run_ok(&["deploy", "src", path_str(target.path())]);
    (root, folder, target)
}

/// `FOLDER_FILES` folder with the targets itself and `sub`, each with a `.claude` folder; returns
/// the dir guard, the folder and `sub`
fn folder_with_targets_inside() -> (TempDir, PathBuf, PathBuf) {
    let (root, folder) = plain_folder("folder", FOLDER_FILES);
    let inside = folder.join("sub");
    for target in [&folder, &inside] {
        std::fs::create_dir_all(target.join(".claude")).expect("create .claude");
    }
    (root, folder, inside)
}

#[test]
fn repo_add_of_a_folder_without_git_stores_the_canonical_path_and_lists_the_assets() {
    let env = Env::new();
    let (_root, folder) = plain_folder("folder", FOLDER_FILES);

    let added = env.run(&["repo", "add", "src", path_str(&folder)]);
    assert_eq!(code(&added), 0, "{}", stderr(&added));
    let repo = env.config_json()["repos"][0].clone();
    assert_eq!(repo["url"], target_key(&folder));
    assert!(repo.get("ref").is_none(), "{repo}");
    let commit = repo["commit"].as_str().expect("repo commit");
    assert_eq!(commit.len(), 40, "{commit}");
    let summary = format!(
        "added src at {}: skills=1 claude-code=1 grok-build=1 invalid=1",
        &commit[..7]
    );
    assert!(stderr(&added).contains(&summary), "{}", stderr(&added));
}

#[test]
fn repo_list_shows_a_dash_as_the_ref_of_a_folder_source() {
    // a folder source has no ref; `HEAD` would suggest a git ref
    let env = Env::new();
    let (_root, folder) = folder_source(&env);
    let commit = first_repo_commit(&env);

    let listed = env.run(&["repo", "list"]);
    assert_eq!(code(&listed), 0, "{}", stderr(&listed));
    assert_eq!(
        stdout(&listed),
        format!(
            "src\t{}\t-\t{}\tskills=1 claude-code=1 grok-build=1\n",
            target_key(&folder),
            &commit[..7]
        )
    );
}

#[test]
fn repo_add_of_an_empty_folder_registers_it_without_assets() {
    // an empty folder is an empty tree, not an error
    let env = Env::new();
    let (_root, folder) = plain_folder("folder", &[]);

    let added = env.run(&["repo", "add", "src", path_str(&folder)]);
    assert_eq!(code(&added), 0, "{}", stderr(&added));
    assert!(
        stderr(&added).contains(": skills=0 claude-code=0 grok-build=0 invalid=0"),
        "{}",
        stderr(&added)
    );
    let shown = env.run(&["repo", "show", "src"]);
    assert_eq!(code(&shown), 0, "{}", stderr(&shown));
    assert_eq!(stdout(&shown), "");
}

#[test]
fn repo_add_of_a_git_repo_path_reads_the_working_tree_and_ignores_git() {
    // a local path that is a git repo is a folder source: uncommitted files count, history does not
    let env = Env::new();
    let source = common::Source::new();
    let head = source.commit(&[("skills/old/SKILL.md", &asset_md("old"))], &[]);
    let repo = PathBuf::from(source.path());
    // uncommitted: a new skill, and one inside `.git`, which a snapshot skips
    write_files(
        &repo,
        &[
            ("skills/fresh/SKILL.md", &asset_md("fresh")),
            (".git/skills/hidden/SKILL.md", &asset_md("hidden")),
        ],
    );

    env.run_ok(&["repo", "add", "src", &source.path()]);
    // a snapshot commit, not the commit of the git history
    assert_ne!(first_repo_commit(&env), head);
    let shown = env.run(&["repo", "show", "src"]);
    assert_eq!(code(&shown), 0, "{}", stderr(&shown));
    assert_eq!(
        stdout(&shown),
        "skill\tfresh\tshared\tskills/fresh\nskill\told\tshared\tskills/old\n"
    );
}

#[test]
fn repo_add_of_a_registered_folder_with_a_trailing_separator_fails() {
    // `same_url` ignores trailing separators of two folder paths
    let env = Env::new();
    let (_root, folder) = folder_source(&env);
    let config = env.config_json();

    let again = format!("{}{}", path_str(&folder), std::path::MAIN_SEPARATOR);
    let added = env.run(&["repo", "add", "other", &again]);
    assert_eq!(code(&added), 1);
    assert!(
        stderr(&added).contains("is already registered as `src`"),
        "{}",
        stderr(&added)
    );
    assert_eq!(env.config_json(), config);
}

#[test]
fn repo_add_of_a_file_or_a_missing_folder_fails_and_leaves_the_config_unchanged() {
    let env = Env::new();
    let (_root, folder) = plain_folder("folder", FOLDER_FILES);
    let file = folder.join("agents").join("foo.md");

    let as_file = env.run(&["repo", "add", "src", path_str(&file)]);
    assert_eq!(code(&as_file), 1);
    assert!(
        stderr(&as_file).contains("not a directory"),
        "{}",
        stderr(&as_file)
    );

    let missing = env.home.path().join("no-such-folder");
    let as_missing = env.run(&["repo", "add", "src", path_str(&missing)]);
    assert_eq!(code(&as_missing), 1);
    assert!(
        stderr(&as_missing).contains("cannot read folder"),
        "{}",
        stderr(&as_missing)
    );
    assert_eq!(env.config_json(), serde_json::Value::Null);
}

#[test]
fn deploy_of_a_file_path_as_source_fails_with_not_a_directory() {
    let env = Env::new();
    let (_root, folder) = plain_folder("folder", FOLDER_FILES);
    let file = folder.join("agents").join("foo.md");
    let target = claude_target();

    let deployed = env.run(&["deploy", path_str(&file), path_str(target.path())]);
    assert_eq!(code(&deployed), 1);
    assert!(
        stderr(&deployed).contains("not a directory"),
        "{}",
        stderr(&deployed)
    );
    assert_eq!(env.config_json(), serde_json::Value::Null);
    assert!(names(&target.path().join(".claude")).is_empty());
}

#[test]
fn repo_add_with_a_ref_of_a_folder_source_fails_and_leaves_the_config_unchanged() {
    let env = Env::new();
    let (_root, folder) = plain_folder("folder", FOLDER_FILES);

    let added = env.run(&["repo", "add", "src", path_str(&folder), "--ref", "x"]);
    assert_eq!(code(&added), 1);
    assert!(
        stderr(&added).contains("a folder source has no ref"),
        "{}",
        stderr(&added)
    );
    assert_eq!(env.config_json(), serde_json::Value::Null);
}

#[test]
fn repo_set_ref_head_of_a_folder_source_fails_and_leaves_the_config_unchanged() {
    let env = Env::new();
    let _folder = folder_source(&env);
    let config = env.config_json();

    let moved = env.run(&["repo", "set-ref", "src", "HEAD"]);
    assert_eq!(code(&moved), 1);
    assert!(
        stderr(&moved).contains("a folder source has no ref"),
        "{}",
        stderr(&moved)
    );
    assert_eq!(stdout(&moved), "");
    assert_eq!(env.config_json(), config);
}

#[test]
fn update_of_a_folder_is_up_to_date_until_a_file_changes_then_picks_up_the_change() {
    // same contents = same snapshot commit
    let env = Env::new();
    let (_root, folder, target) = deployed_folder(&env);
    let dir = path_str(target.path());
    let old = first_repo_commit(&env);
    let skill = skill_dir(&target, "bar").join("SKILL.md");

    let same = env.run(&["update", dir]);
    assert_eq!(code(&same), 0, "{}", stderr(&same));
    assert_eq!(stdout(&same), "src\tup to date\n");

    write_files(&folder, &[("skills/bar/SKILL.md", SKILL_BAR_V2)]);
    let changed = env.run(&["update", dir]);
    assert_eq!(code(&changed), 0, "{}", stderr(&changed));
    let new = first_repo_commit(&env);
    assert_eq!(
        stdout(&changed),
        format!(
            "src\t{} → {}\n\
             written\tclaude-code\tagent\tfoo\tsrc\n\
             written\tclaude-code\tskill\tbar\tsrc\n",
            &old[..7],
            &new[..7]
        )
    );
    assert_eq!(read(&skill), SKILL_BAR_V2);
    for record in first_records(&env) {
        assert_eq!(record["commit"], new.as_str());
    }

    let again = env.run(&["update", dir]);
    assert_eq!(stdout(&again), "src\tup to date\n");
}

#[test]
fn folder_source_skips_ignored_directories_at_any_depth() {
    // names such as `node_modules` are never asset names, so no skill is found or deployed there
    let env = Env::new();
    let (_root, folder) = plain_folder(
        "folder",
        &[
            ("skills/bar/SKILL.md", SKILL_BAR),
            ("skills/bar/bin/run.sh", b"#!/bin/sh\necho bar\n"),
            (
                "skills/bar/node_modules/dep/index.js",
                b"module.exports = 1;\n",
            ),
            ("node_modules/pkg/skills/ghost/SKILL.md", &asset_md("ghost")),
        ],
    );
    env.run_ok(&["repo", "add", "src", path_str(&folder)]);
    let shown = env.run(&["repo", "show", "src"]);
    assert_eq!(stdout(&shown), "skill\tbar\tshared\tskills/bar\n");

    let target = claude_target();
    let deployed = env.run(&["deploy", "src", path_str(target.path())]);
    assert_eq!(code(&deployed), 0, "{}", stderr(&deployed));
    // `bin` is not on the ignore list: its files stay
    let bar = skill_dir(&target, "bar");
    assert_eq!(names(&bar), ["SKILL.md", "bin"]);
    assert_eq!(
        read(bar.join("bin").join("run.sh")),
        b"#!/bin/sh\necho bar\n"
    );
}

#[test]
fn deploy_of_a_folder_keeps_the_bytes_of_files_exact() {
    // no line ending or filter conversion: CRLF, a lone CR, a NUL and a non-UTF-8 byte survive
    const NOTES: &[u8] = b"one\r\ntwo\r\nthree\r\x00\xff\r\n";
    let env = Env::new();
    let (_root, folder) = plain_folder("folder", FOLDER_FILES);
    write_files(&folder, &[("skills/bar/refs/notes.md", NOTES)]);
    env.run_ok(&["repo", "add", "src", path_str(&folder)]);
    let target = claude_target();

    let deployed = env.run(&["deploy", "src", path_str(target.path())]);
    assert_eq!(code(&deployed), 0, "{}", stderr(&deployed));
    assert_eq!(read(agent_file(&target, "foo")), AGENT_FOO);
    let notes = skill_dir(&target, "bar").join("refs").join("notes.md");
    assert_eq!(read(notes), NOTES);
}

#[test]
fn deploy_of_an_unregistered_folder_registers_it_under_the_alias_of_the_folder_name() {
    let env = Env::new();
    let (_root, folder) = plain_folder("review-src", FOLDER_FILES);
    let target = claude_target();

    let deployed = env.run(&["deploy", path_str(&folder), path_str(target.path())]);
    assert_eq!(code(&deployed), 0, "{}", stderr(&deployed));
    let config = env.config_json();
    assert_eq!(config["repos"][0]["alias"], "review-src");
    assert_eq!(config["repos"][0]["url"], target_key(&folder));
    let commit = first_repo_commit(&env);
    let message = format!(
        "added review-src at {}: skills=1 claude-code=1 grok-build=1 invalid=1\n",
        &commit[..7]
    );
    assert!(
        stderr(&deployed).contains(&message),
        "{}",
        stderr(&deployed)
    );
    assert_eq!(
        record_keys(&env),
        ["agent foo review-src", "skill bar review-src"]
    );
    for record in first_records(&env) {
        assert_eq!(record["commit"], commit.as_str());
    }
}

/// Asserts that `deploy` stopped after its header on the overlap of source folder and `target`
fn assert_overlap_refused(output: &Output, source: &Path, target: &Path) {
    let header = header(target, "claude-code");
    let error = format!(
        "error: cannot deploy {} into {}: the source folder is the target or contains it\n  \
         use a source folder that does not contain the target\n",
        target_key(source),
        target_key(target)
    );
    assert_eq!(code(output), 1);
    let err = stderr(output);
    assert!(
        err.starts_with(&header) && err.ends_with(&format!("{error}{}", summary(0, 0, 1))),
        "{err}"
    );
}

#[test]
fn deploy_of_an_unregistered_folder_into_itself_or_a_target_inside_fails_before_any_fetch() {
    let env = Env::new();
    let (_root, folder, inside) = folder_with_targets_inside();

    for target in [&folder, &inside] {
        let deployed = env.run(&["deploy", path_str(&folder), path_str(target)]);
        assert_overlap_refused(&deployed, &folder, target);
        assert!(names(&target.join(".claude")).is_empty());
    }
    // no fetch: neither a config nor a cache
    assert_eq!(env.config_json(), serde_json::Value::Null);
    assert!(names(env.cache.path()).is_empty());
}

#[cfg(unix)]
#[test]
fn deploy_of_a_folder_through_links_is_refused_as_an_overlap_and_writes_nothing() {
    let env = Env::new();
    let (_root, folder, inside) = folder_with_targets_inside();
    let links = tempfile::tempdir().expect("links dir");
    let link = |name: &str, to: &Path| {
        let link = links.path().join(name);
        std::os::unix::fs::symlink(to, &link).expect("create link");
        link
    };
    let (to_folder, to_inside) = (link("to-folder", &folder), link("to-inside", &inside));

    // unregistered source: the target is reached through a link
    for (target, real) in [(&to_folder, &folder), (&to_inside, &inside)] {
        let deployed = env.run(&["deploy", path_str(&folder), path_str(target)]);
        assert_overlap_refused(&deployed, &folder, real);
        assert!(names(&real.join(".claude")).is_empty());
    }
    // unregistered source: the source is reached through a link
    let deployed = env.run(&["deploy", path_str(&to_folder), path_str(&inside)]);
    assert_overlap_refused(&deployed, &folder, &inside);
    assert!(names(&inside.join(".claude")).is_empty());

    // registered by the canonical path, target through a link
    env.run_ok(&["repo", "add", "src", path_str(&folder)]);
    let config = env.config_json();
    for (target, real) in [(&to_folder, &folder), (&to_inside, &inside)] {
        let deployed = env.run(&["deploy", "src", path_str(target)]);
        assert_overlap_refused(&deployed, &folder, real);
        assert!(names(&real.join(".claude")).is_empty());
    }
    assert_eq!(env.config_json(), config);
}

#[test]
fn deploy_of_a_registered_folder_into_a_target_inside_it_fails_and_changes_nothing() {
    let env = Env::new();
    let (_root, folder) = folder_source(&env);
    let target = folder.join("vendor");
    std::fs::create_dir_all(target.join(".claude")).expect("create .claude");
    let config = env.config_json();

    let deployed = env.run(&["deploy", "src", path_str(&target)]);
    assert_overlap_refused(&deployed, &folder, &target);
    assert!(names(&target.join(".claude")).is_empty());
    assert_eq!(env.config_json(), config);
}

#[test]
fn deploy_of_a_folder_inside_the_target_works() {
    // the target holds the source, not the reverse: the snapshot never sees the deployed files
    let env = Env::new();
    let target = claude_target();
    let folder = target.path().join("vendor").join("review-src");
    write_files(&folder, FOLDER_FILES);

    let deployed = env.run(&["deploy", path_str(&folder), path_str(target.path())]);
    assert_eq!(code(&deployed), 0, "{}", stderr(&deployed));
    assert!(
        stderr(&deployed).ends_with(&summary(2, 0, 0)),
        "{}",
        stderr(&deployed)
    );
    assert_eq!(
        record_keys(&env),
        ["agent foo review-src", "skill bar review-src"]
    );
}

/// Deployed folder whose deployed snapshot is gone: the source cache was deleted and the folder
/// changed to v3; returns the folder, the target and the short deployed commit that `update`
/// cannot restore
fn deployed_folder_with_lost_snapshot(env: &Env) -> (TempDir, PathBuf, TempDir, String) {
    let (root, folder, target) = deployed_folder(env);
    let lost = first_repo_commit(env);
    std::fs::remove_dir_all(env.cache.path().join("repos")).expect("delete source cache");
    write_files(&folder, &[("skills/bar/SKILL.md", SKILL_BAR_V3)]);
    (root, folder, target, lost[..7].to_owned())
}

#[test]
fn update_of_a_folder_whose_snapshot_is_gone_and_changed_fails_for_the_record() {
    let env = Env::new();
    let (_root, folder, target, lost) = deployed_folder_with_lost_snapshot(&env);
    let config = env.config_json();

    let updated = env.run(&["update", path_str(target.path())]);
    assert_eq!(code(&updated), 1);
    let error = format!(
        "snapshot {lost} of {} is gone and the folder changed\n  run cadep update <target> --force\n",
        target_key(&folder)
    );
    assert!(stderr(&updated).contains(&error), "{}", stderr(&updated));
    // the fetch moved the commit of the source; the records keep theirs
    assert_eq!(env.config_json()["targets"], config["targets"]);
    assert_eq!(read(skill_dir(&target, "bar").join("SKILL.md")), SKILL_BAR);
}

#[test]
fn update_force_of_a_folder_works_when_the_old_snapshot_is_gone() {
    // the old commit is only the baseline of change detection, which `--force` skips
    let env = Env::new();
    let (_root, _folder, target, _lost) = deployed_folder_with_lost_snapshot(&env);
    let dir = path_str(target.path());

    let plain = env.run(&["update", dir]);
    assert_eq!(code(&plain), 1);
    assert!(
        stderr(&plain).contains("is gone and the folder changed"),
        "{}",
        stderr(&plain)
    );

    let forced = env.run(&["update", dir, "--force"]);
    assert_eq!(code(&forced), 0, "{}", stderr(&forced));
    assert_eq!(
        read(skill_dir(&target, "bar").join("SKILL.md")),
        SKILL_BAR_V3
    );
    let new = first_repo_commit(&env);
    for record in first_records(&env) {
        assert_eq!(record["commit"], new.as_str());
    }
}

#[test]
fn set_asset_on_restores_the_snapshot_of_an_unchanged_folder_after_the_cache_is_deleted() {
    let env = Env::new();
    let (_root, _folder, target) = deployed_folder(&env);
    assert_eq!(code(&set_asset(&env, &target, "agent", &["off", "foo"])), 0);
    std::fs::remove_dir_all(env.cache.path().join("repos")).expect("delete source cache");

    let on = set_asset(&env, &target, "agent", &["on", "foo"]);
    assert_eq!(code(&on), 0, "{}", stderr(&on));
    assert!(!stderr(&on).contains("is gone"), "{}", stderr(&on));
    assert_eq!(read(agent_file(&target, "foo")), AGENT_FOO);
}

#[test]
fn repo_add_of_a_folder_that_contains_the_cache_fails_and_leaves_the_config_unchanged() {
    let env = Env::new();
    let (_root, folder) = plain_folder("folder", FOLDER_FILES);
    let cache = folder.join("cache");

    let added = env
        .command(&["repo", "add", "src", path_str(&folder)])
        .env("CADEP_CACHE_DIR", &cache)
        .output()
        .expect("run cadep");
    assert_eq!(code(&added), 1);
    assert!(
        stderr(&added).contains("the source folder contains the cadep cache"),
        "{}",
        stderr(&added)
    );
    assert_eq!(env.config_json(), serde_json::Value::Null);
}

#[test]
fn deploy_force_of_a_folder_inside_a_coding_agent_folder_fails_and_writes_nothing() {
    // `--force` would overwrite the source files, and `undeploy` would delete them
    let env = Env::new();
    let target = claude_target();
    let agent_folder = target.path().join(".claude");
    for (alias, folder) in [
        ("one", agent_folder.clone()),
        ("two", agent_folder.join("skills-src")),
    ] {
        write_files(&folder, FOLDER_FILES);
        env.run_ok(&["repo", "add", alias, path_str(&folder)]);
        let config = env.config_json();

        let deployed = env.run(&["deploy", alias, path_str(target.path()), "--force"]);
        let error = format!(
            "error: cannot deploy {} into {}: the source folder is inside the coding agent folder {}\n  \
             use a source folder outside it\n",
            target_key(&folder),
            target_key(target.path()),
            target_key(&agent_folder)
        );
        assert_eq!(code(&deployed), 1);
        assert!(
            stderr(&deployed).ends_with(&format!("{error}{}", summary(0, 0, 1))),
            "{}",
            stderr(&deployed)
        );
        assert_eq!(env.config_json(), config);
    }
    assert_eq!(names(&agent_folder), ["agents", "skills", "skills-src"]);
    assert_eq!(names(&agent_folder.join("skills")), ["bar"]);
}

#[cfg(unix)]
#[test]
fn deploy_force_of_a_folder_inside_a_linked_coding_agent_folder_fails_and_writes_nothing() {
    let env = Env::new();
    let target = tempfile::tempdir().expect("target dir");
    let outside = tempfile::tempdir().expect("outside dir");
    let folder = outside.path().join("skills-src");
    write_files(&folder, FOLDER_FILES);
    let agent_folder = target.path().join(".claude");
    std::os::unix::fs::symlink(outside.path(), &agent_folder).expect("link coding agent folder");
    env.run_ok(&["repo", "add", "src", path_str(&folder)]);
    let config = env.config_json();

    let deployed = env.run(&["deploy", "src", path_str(target.path()), "--force"]);
    let error = format!(
        "error: cannot deploy {} into {}: the source folder is inside the coding agent folder {}/.claude\n  \
         use a source folder outside it\n",
        target_key(&folder),
        target_key(target.path()),
        target_key(target.path())
    );
    assert_eq!(code(&deployed), 1);
    assert!(
        stderr(&deployed).ends_with(&format!("{error}{}", summary(0, 0, 1))),
        "{}",
        stderr(&deployed)
    );
    assert_eq!(env.config_json(), config);
    assert_eq!(names(outside.path()), ["skills-src"]);
}

// hidden paths: discovery ignores assets below a hidden directory

const SKILL_HANDOFF: &[u8] = b"---\nname: handoff\ndescription: does handoff\n---\n";

/// Files of a source with skill `handoff` and a same-named copy below the hidden `.claude` dir
fn hidden_copy_files() -> [(&'static str, &'static [u8]); 2] {
    [
        ("skills/workflow/handoff/SKILL.md", SKILL_HANDOFF),
        (".claude/skills/handoff/SKILL.md", SKILL_HANDOFF),
    ]
}

/// Registers `location` as `alias`, deploys `skill:handoff` into a claude target, and checks
/// that nothing is reported as an error and the skill is written once
fn assert_hidden_copy_is_ignored(alias: &str, location: &str) {
    let env = Env::new();
    let added = env.run(&["repo", "add", alias, location]);
    assert_eq!(code(&added), 0, "{}", stderr(&added));
    assert!(
        stderr(&added).contains("skills=1 claude-code=0 grok-build=0 invalid=0"),
        "{}",
        stderr(&added)
    );
    let target = claude_target();

    let deployed = env.run(&["deploy", alias, path_str(target.path()), "skill:handoff"]);
    assert_eq!(code(&deployed), 0, "{}", stderr(&deployed));
    assert!(
        stderr(&deployed).contains(&summary(1, 0, 0)),
        "{}",
        stderr(&deployed)
    );
    let skills = target.path().join(".claude").join("skills");
    assert_eq!(names(&skills), ["handoff"]);
    assert!(skills.join("handoff").join("SKILL.md").is_file());
}

#[test]
fn folder_source_ignores_a_skill_below_a_hidden_directory() {
    let source = common::Source::new();
    source.commit(&hidden_copy_files(), &[]);
    assert_hidden_copy_is_ignored("src", &source.path());
}

#[test]
fn folder_source_with_a_hidden_root_name_still_discovers_its_skills() {
    let source = common::Source::named(".hidden-src");
    source.commit(&hidden_copy_files(), &[]);
    assert_hidden_copy_is_ignored("src", &source.path());
}

// state lock: one cadep process at a time

#[test]
fn a_command_waits_for_the_state_lock_before_it_loads_the_config() {
    let env = Env::new();
    let (first, _) = source_with_assets();
    let (second, _) = source_with_assets();
    env.run_ok(&["repo", "add", "first", &first.url()]);
    let lock = std::fs::File::create(env.config.path().join("cadep.lock")).expect("create lock");
    lock.lock().expect("lock the state");

    let mut child = env.spawn(&["repo", "add", "second", &second.url()]);
    // time to finish without the lock; a slow machine can only hide a failure, never cause one
    std::thread::sleep(std::time::Duration::from_secs(3));
    assert!(child.try_wait().expect("poll cadep").is_none());
    // the save of the process that holds the lock
    let mut config = env.config_json();
    config["repos"][0]["alias"] = "renamed".into();
    write_config(&env, &config);
    drop(lock);

    let added = child.wait_with_output().expect("wait for cadep");
    assert_eq!(code(&added), 0, "{}", stderr(&added));
    let config = env.config_json();
    assert_eq!(config["repos"][0]["alias"], "renamed");
    assert_eq!(config["repos"][1]["alias"], "second");
}

// coverage of failure paths: fetch, write, partial runs, refusals

/// Bytes of a valid agent `name`; `version` changes the file
fn agent_bytes(name: &str, version: &str) -> Vec<u8> {
    format!("---\nname: {name}\ndescription: does {name} {version}\n---\n").into_bytes()
}

/// Commits each agent (name, bytes) at `agents/<name>.md`; returns the commit
fn commit_agent_files(source: &common::Source, agents: &[(&str, Vec<u8>)]) -> String {
    let files: Vec<(String, &[u8])> = agents
        .iter()
        .map(|(name, bytes)| (format!("agents/{name}.md"), bytes.as_slice()))
        .collect();
    let files: Vec<(&str, &[u8])> = files
        .iter()
        .map(|(path, bytes)| (path.as_str(), *bytes))
        .collect();
    source.commit(&files, &[])
}

/// Commits one agent per name of `names` with `agent_bytes`; returns the commit
fn commit_agents(source: &common::Source, names: &[&str], version: &str) -> String {
    let agents: Vec<(&str, Vec<u8>)> = names
        .iter()
        .map(|name| (*name, agent_bytes(name, version)))
        .collect();
    commit_agent_files(source, &agents)
}

/// Source `src` with one agent per name of `names`, registered and deployed into a new target
fn deployed_agents(env: &Env, names: &[&str]) -> (common::Source, TempDir) {
    let source = common::Source::new();
    commit_agents(&source, names, "v1");
    env.run_ok(&["repo", "add", "src", &source.url()]);
    let target = claude_target();
    env.run_ok(&["deploy", "src", path_str(target.path())]);
    (source, target)
}

#[test]
fn deploy_with_a_failed_fetch_changes_nothing_and_does_not_fall_back_to_the_old_commit() {
    let env = Env::new();
    let (source, target) = deployed_target(&env);
    // a new commit that only a successful fetch could deploy
    source.commit(&[("agents/new.md", &agent_bytes("new", "v1"))], &[]);
    let fresh = claude_target();
    let config = break_first_url(&env);

    for dir in [&target, &fresh] {
        let deployed = env.run(&["deploy", "src", path_str(dir.path())]);
        assert_eq!(code(&deployed), 1, "{}", stderr(&deployed));
        assert!(
            stderr(&deployed).contains("error: git fetch --depth 1 -- gone HEAD failed: ")
                && stderr(&deployed).ends_with(&summary(0, 0, 1)),
            "{}",
            stderr(&deployed)
        );
        // commit of the source and records stay as they were
        assert_eq!(env.config_json(), config);
    }
    assert!(names(&fresh.path().join(".claude")).is_empty());
    assert_eq!(
        names(&target.path().join(".claude").join("agents")),
        ["foo.md"]
    );
}

#[test]
fn update_with_a_failed_write_keeps_the_old_commit_and_path_of_that_record_only() {
    let env = Env::new();
    let (source, target) = deployed_agents(&env, &["aaa", "bbb"]);
    let old = first_repo_commit(&env);
    // `aaa` moves to another path in the new commit
    let new = source.commit(
        &[
            ("agents/sub/aaa.md", &agent_bytes("aaa", "v2")),
            ("agents/bbb.md", &agent_bytes("bbb", "v2")),
        ],
        &["agents/aaa.md"],
    );
    // a directory at the temp path of `aaa` makes its write fail; the old file stays
    let blocker = target
        .path()
        .join(".claude")
        .join("agents")
        .join(".aaa.md.cadep-tmp");
    std::fs::create_dir(&blocker).expect("block the temp path");

    let updated = env.run(&["update", path_str(target.path())]);
    assert_eq!(code(&updated), 1, "{}", stderr(&updated));
    assert!(
        stderr(&updated).contains("error: claude-code agent aaa: cannot write")
            && stderr(&updated).contains(
                "done: 1 written, 0 deleted, 0 updated, 0 skipped, errors: 1, warnings: 0\n"
            ),
        "{}",
        stderr(&updated)
    );
    assert_eq!(read(agent_file(&target, "aaa")), agent_bytes("aaa", "v1"));
    assert_eq!(read(agent_file(&target, "bbb")), agent_bytes("bbb", "v2"));
    // the save after `bbb` holds the config of `aaa` as before the failed write
    let config = env.config_json();
    assert_eq!(config["repos"][0]["commit"], new.as_str());
    let records = first_records(&env);
    assert_eq!(records[0]["name"], "aaa");
    assert_eq!(records[0]["commit"], old.as_str());
    assert_eq!(records[0]["path"], "agents/aaa.md");
    assert_eq!(records[1]["name"], "bbb");
    assert_eq!(records[1]["commit"], new.as_str());
    assert_eq!(records[1]["path"], "agents/bbb.md");
}

#[test]
fn deploy_continues_after_an_untracked_file_conflict_and_records_the_written_assets() {
    let env = Env::new();
    let source = common::Source::new();
    commit_agents(&source, &["aaa", "bbb", "ccc"], "v1");
    env.run_ok(&["repo", "add", "src", &source.url()]);
    let target = claude_target();
    let agents = target.path().join(".claude").join("agents");
    std::fs::create_dir(&agents).expect("create agents folder");
    std::fs::write(agent_file(&target, "bbb"), b"mine\n").expect("write untracked agent");

    let deployed = env.run(&["deploy", "src", path_str(target.path())]);
    assert_eq!(code(&deployed), 1, "{}", stderr(&deployed));
    assert!(
        stderr(&deployed).contains("error: claude-code agent bbb: untracked file conflict:")
            && stderr(&deployed).contains(
                "done: 2 written, 0 deleted, 0 updated, 0 skipped, errors: 1, warnings: 0\n"
            ),
        "{}",
        stderr(&deployed)
    );
    assert_eq!(names(&agents), ["aaa.md", "bbb.md", "ccc.md"]);
    assert_eq!(read(agent_file(&target, "bbb")), b"mine\n");
    // saved after each written asset: `aaa` before the conflict, `ccc` after it
    assert_eq!(record_keys(&env), ["agent aaa src", "agent ccc src"]);
}

#[test]
fn undeploy_removes_only_the_clean_records_and_keeps_the_changed_one() {
    let env = Env::new();
    let (_source, target) = deployed_agents(&env, &["aaa", "bbb"]);
    std::fs::write(agent_file(&target, "aaa"), b"edited\n").expect("edit agent");

    let undeployed = env.run(&["undeploy", "src", path_str(target.path())]);
    assert_eq!(code(&undeployed), 1, "{}", stderr(&undeployed));
    assert!(
        stderr(&undeployed).contains("error: claude-code agent aaa: changed file conflict")
            && stderr(&undeployed).contains(
                "done: 0 written, 1 deleted, 0 updated, 0 skipped, errors: 1, warnings: 0\n"
            ),
        "{}",
        stderr(&undeployed)
    );
    assert_eq!(read(agent_file(&target, "aaa")), b"edited\n");
    assert!(!agent_file(&target, "bbb").exists());
    assert_eq!(record_keys(&env), ["agent aaa src"]);
}

#[test]
fn set_asset_off_turns_off_only_the_clean_records_and_keeps_the_changed_one_on() {
    let env = Env::new();
    let (_source, target) = deployed_agents(&env, &["aaa", "bbb"]);
    std::fs::write(agent_file(&target, "aaa"), b"edited\n").expect("edit agent");

    let off = set_asset(&env, &target, "agent", &["off", "*"]);
    assert_eq!(code(&off), 1, "{}", stderr(&off));
    assert!(
        stderr(&off).contains("error: claude-code agent aaa: changed file conflict")
            && stderr(&off).contains(
                "done: 0 written, 1 deleted, 0 updated, 0 skipped, errors: 1, warnings: 0\n"
            ),
        "{}",
        stderr(&off)
    );
    assert_eq!(read(agent_file(&target, "aaa")), b"edited\n");
    assert!(!agent_file(&target, "bbb").exists());
    assert!(is_active(&env, "aaa"));
    assert!(!is_active(&env, "bbb"));
}

#[test]
fn the_home_directory_is_refused_by_every_target_command_with_and_without_force() {
    let env = Env::new();
    let (_source, target) = deployed_target(&env);
    let home = env.home.path();
    let home_claude = home.join(".claude");
    std::fs::create_dir(&home_claude).expect("create home .claude");
    // a hand-edited config tracks the home as a target: a refusal that failed would act on it
    let mut config = env.config_json();
    let mut tracked = config["targets"][0].clone();
    tracked["path"] = target_key(home).into();
    config["targets"]
        .as_array_mut()
        .expect("targets")
        .push(tracked);
    write_config(&env, &config);
    let (home, dir) = (path_str(home), path_str(target.path()));

    for args in [
        vec!["show", home],
        vec!["undeploy", "src", home],
        vec!["undeploy", "src", home, "--force"],
        vec!["update", home],
        vec!["update", home, "--force"],
        vec!["set-asset", "agent", home, "off", "foo"],
        vec!["set-asset", "agent", home, "off", "foo", "--force"],
    ] {
        let refused = env.run(&args);
        assert_eq!(code(&refused), 1, "{args:?}: {}", stderr(&refused));
        // no header, no summary: the run stops before the target exists
        let err = stderr(&refused);
        assert!(
            err.starts_with("error: target ") && err.contains("is the home directory"),
            "{args:?}: {err}"
        );
        assert_eq!(env.config_json(), config, "{args:?}");
        assert!(names(&home_claude).is_empty(), "{args:?}");
    }
    assert_eq!(
        names(&target.path().join(".claude").join("agents")),
        ["foo.md"]
    );
    env.run_ok(&["show", dir]);
}

#[cfg(unix)]
#[test]
fn deploy_force_through_a_linked_agents_folder_is_refused_and_writes_nothing_outside() {
    let env = Env::new();
    let _source = deploy_source(&env, "src");
    let target = claude_target();
    let outside = tempfile::tempdir().expect("outside dir");
    let agents = target.path().join(".claude").join("agents");
    std::os::unix::fs::symlink(outside.path(), &agents).expect("link agents folder");

    let deployed = env.run(&["deploy", "src", path_str(target.path()), "--force"]);
    assert_eq!(code(&deployed), 1, "{}", stderr(&deployed));
    assert!(
        stderr(&deployed).contains("error: claude-code agent foo: path safety:")
            && stderr(&deployed).contains(
                "done: 1 written, 0 deleted, 0 updated, 0 skipped, errors: 1, warnings: 0\n"
            ),
        "{}",
        stderr(&deployed)
    );
    assert!(names(outside.path()).is_empty());
    // the skills folder is a real one: its asset is written
    assert_eq!(record_keys(&env), ["skill bar src"]);
}

/// State of the copy of `foo` from `src` in the target before the `deploy other` of a
/// `DeployCase`
#[derive(Clone, Copy)]
enum CopyState {
    /// Active and unchanged
    Clean,
    /// Active, file edited
    Changed,
    /// Inactive, no file
    Off,
    /// Inactive, an untracked file at its location
    OffWithFile,
}

/// One case of the deploy decision matrix: source, flags, copy, exit code, text of stderr, and
/// alias of `foo` afterwards
type DeployCase = (
    &'static str,
    &'static [&'static str],
    CopyState,
    i32,
    &'static str,
    &'static str,
);

#[test]
fn deploy_decides_per_asset_by_alias_replace_state_and_force() {
    let cases: [DeployCase; 10] = [
        ("src", &[], CopyState::Clean, 0, "2 skipped", "src"),
        (
            "src",
            &["--replace"],
            CopyState::Changed,
            0,
            "2 skipped",
            "src",
        ),
        (
            "other",
            &[],
            CopyState::Clean,
            1,
            "foo already deployed from src\n  --replace replaces it",
            "src",
        ),
        (
            "other",
            &["--force"],
            CopyState::Clean,
            1,
            "foo already deployed from src\n  --replace replaces it",
            "src",
        ),
        (
            "other",
            &["--replace"],
            CopyState::Clean,
            0,
            "warning: claude-code agent foo: replaced the copy from src",
            "other",
        ),
        (
            "other",
            &["--replace"],
            CopyState::Changed,
            1,
            "changed file conflict",
            "src",
        ),
        (
            "other",
            &["--replace", "--force"],
            CopyState::Changed,
            0,
            "replaced the copy from src",
            "other",
        ),
        (
            "other",
            &["--replace"],
            CopyState::Off,
            0,
            "replaced the copy from src",
            "other",
        ),
        (
            "other",
            &["--replace"],
            CopyState::OffWithFile,
            1,
            "untracked file conflict",
            "src",
        ),
        (
            "other",
            &["--replace", "--force"],
            CopyState::OffWithFile,
            0,
            "replaced the copy from src",
            "other",
        ),
    ];
    for (source, flags, copy, exit, text, alias) in cases {
        let label = format!("{source} {flags:?}");
        let env = Env::new();
        let (target, _, _sources) = replace_setup(&env, OTHER_FOO_V2);
        let agent = agent_file(&target, "foo");
        match copy {
            CopyState::Clean => {}
            CopyState::Changed => std::fs::write(&agent, b"mine\n").expect("edit agent"),
            CopyState::Off | CopyState::OffWithFile => {
                let off = set_asset(&env, &target, "agent", &["off", "foo"]);
                assert_eq!(code(&off), 0, "{label}: {}", stderr(&off));
                if matches!(copy, CopyState::OffWithFile) {
                    std::fs::write(&agent, b"mine\n").expect("write untracked agent");
                }
            }
        }
        let before = env.config_json();

        let deployed = env.run(&[&["deploy", source, path_str(target.path())], flags].concat());
        assert_eq!(code(&deployed), exit, "{label}: {}", stderr(&deployed));
        assert!(
            stderr(&deployed).contains(text),
            "{label}: {}",
            stderr(&deployed)
        );
        let foo = &env.config_json()["targets"][0]["records"][0];
        assert_eq!(foo["name"], "foo", "{label}");
        assert_eq!(foo["alias"], alias, "{label}");
        if exit == 1 {
            assert_eq!(env.config_json(), before, "{label}");
        } else if alias == "other" {
            assert_eq!(foo["active"], true, "{label}");
            assert_eq!(read(&agent), AGENT_FOO_V2, "{label}");
        }
    }
}

#[test]
fn deploy_of_a_folder_with_trailing_separators_is_refused_as_an_overlap() {
    let env = Env::new();
    let (_root, folder, inside) = folder_with_targets_inside();
    let separator = std::path::MAIN_SEPARATOR;
    let with_separator = |path: &Path| format!("{}{separator}", path_str(path));

    for target in [&folder, &inside] {
        // separator on the source, on the target, and on both
        for (source, target_arg) in [
            (with_separator(&folder), path_str(target).to_owned()),
            (path_str(&folder).to_owned(), with_separator(target)),
            (with_separator(&folder), with_separator(target)),
        ] {
            let deployed = env.run(&["deploy", &source, &target_arg]);
            assert_overlap_refused(&deployed, &folder, target);
            assert!(names(&target.join(".claude")).is_empty());
        }
    }
    // no fetch: neither a config nor a cache
    assert_eq!(env.config_json(), serde_json::Value::Null);
    assert!(names(env.cache.path()).is_empty());
}

// skill classes, `deploy --agent`, `update --allow-mismatch`: a skill with frontmatter fields that a
// coding agent does not accept is a mismatch for that agent, and only the user can accept it

const CLAUDE_FIELD: &str = "context: fork\n";
const GROK_FIELD: &str = "when-to-use: always\n";
const UNKNOWN_FIELD: &str = "color: red\n";

const AGENT_SCOPE: &str = "--agent applies to all selected assets; use patterns to limit them\n";

const CHOOSE_AGENT_HINT: &str = "hint: nothing was written; add --agent <id> to select the coding agent\n  \
     --agent applies to all selected assets; use patterns to limit them\n";

/// `SKILL.md` of a valid skill `name`; `fields`: extra frontmatter lines
fn skill_md(name: &str, fields: &str) -> Vec<u8> {
    format!("---\nname: {name}\ndescription: does {name}\n{fields}---\n").into_bytes()
}

/// Commits each skill (name, extra frontmatter lines) at `skills/<name>`; returns the commit
fn commit_skills(source: &common::Source, skills: &[(&str, &str)]) -> String {
    let files: Vec<(String, Vec<u8>)> = skills
        .iter()
        .map(|(name, fields)| (format!("skills/{name}/SKILL.md"), skill_md(name, fields)))
        .collect();
    let files: Vec<(&str, &[u8])> = files
        .iter()
        .map(|(path, bytes)| (path.as_str(), bytes.as_slice()))
        .collect();
    source.commit(&files, &[])
}

/// Source with the skills of `commit_skills`, registered as `alias`
fn skill_source(env: &Env, alias: &str, skills: &[(&str, &str)]) -> common::Source {
    let source = common::Source::new();
    commit_skills(&source, skills);
    env.run_ok(&["repo", "add", alias, &source.url()]);
    source
}

/// Path of `SKILL.md` of skill `name` in coding agent folder `folder` of `target`
fn skill_file(target: &TempDir, folder: &str, name: &str) -> PathBuf {
    let skills = target.path().join(folder).join("skills");
    skills.join(name).join("SKILL.md")
}

/// Asserts that the coding agent folders of `target` are empty
fn assert_no_assets(target: &TempDir) {
    for folder in names(target.path()) {
        assert!(names(&target.path().join(&folder)).is_empty(), "{folder}");
    }
}

/// Warning of a written `grok-build` skill with fields that Grok Build does not accept
fn grok_mismatch_warning(name: &str, fields: &str) -> String {
    format!("warning: grok-build skill {name}: grok-build does not accept all fields: {fields}\n")
}

/// Error of `update` for a `grok-build` skill with a mismatch that the user did not accept
fn grok_mismatch_error(name: &str, fields: &str) -> String {
    format!(
        "error: grok-build skill {name}: new mismatch: {fields}\n  --allow-mismatch accepts it\n"
    )
}

#[test]
fn repo_show_shows_the_class_of_each_skill() {
    // the class tells the user which coding agent a skill is for before a deploy
    let env = Env::new();
    let mixed = format!("{CLAUDE_FIELD}{GROK_FIELD}");
    let unknown = format!("{CLAUDE_FIELD}{UNKNOWN_FIELD}");
    let _source = skill_source(
        &env,
        "src",
        &[
            ("a", CLAUDE_FIELD),
            ("b", GROK_FIELD),
            ("c", "license: MIT\nmodel: x\n"),
            ("d", &mixed),
            ("e", &unknown),
        ],
    );

    assert_eq!(
        stdout(&env.run_ok(&["repo", "show", "src"])),
        "skill\ta\tclaude-code\tskills/a\n\
         skill\tb\tgrok-build\tskills/b\n\
         skill\tc\tshared\tskills/c\n\
         skill\td\tmixed\tskills/d\n\
         skill\te\tunknown\tskills/e\n"
    );
}

#[test]
fn repo_show_rescans_a_scan_cache_without_skill_fields() {
    // a cache of a build without skill classes tags each skill for all coding agents
    let env = Env::new();
    let _source = skill_source(&env, "src", &[("foo", CLAUDE_FIELD)]);
    let scan_path = scan_cache_file(&env);
    let current = read(&scan_path);
    let mut scan: serde_json::Value = serde_json::from_slice(&current).expect("scan json");
    let asset = scan["assets"][0].as_object_mut().expect("asset");
    asset.remove("fields").expect("fields of the asset");
    asset["tags"] = serde_json::json!(["claude-code", "grok-build"]);
    std::fs::write(&scan_path, serde_json::to_vec(&scan).expect("scan json")).expect("write scan");

    let shown = env.run_ok(&["repo", "show", "src"]);
    assert_eq!(stdout(&shown), "skill\tfoo\tclaude-code\tskills/foo\n");
    assert_eq!(read(&scan_path), current);
}

#[test]
fn deploy_of_an_asset_that_matches_two_folders_without_agent_changes_nothing() {
    // cadep must not guess the folder, for a skill or for an agent file
    for (path, kind) in [("skills/foo/SKILL.md", "skill"), ("agents/foo.md", "agent")] {
        let env = Env::new();
        let source = common::Source::new();
        source.commit(&[(path, &asset_md("foo"))], &[]);
        let target = target_with(&[".claude", ".grok"]);
        let dir = path_str(target.path());
        let assert_undecided = |deployed: &Output| {
            assert_eq!(code(deployed), 1, "{}", stderr(deployed));
            let tail = format!(
                "error: {kind} foo: matches claude-code, grok-build\n{CHOOSE_AGENT_HINT}{}",
                summary(0, 0, 1)
            );
            assert!(stderr(deployed).ends_with(&tail), "{}", stderr(deployed));
            assert_eq!(stdout(deployed), "");
            assert_no_assets(&target);
        };

        // a new source is not registered
        assert_undecided(&env.run(&["deploy", &source.url(), dir]));
        assert_eq!(env.config_json(), serde_json::Value::Null);

        env.run_ok(&["repo", "add", "src", &source.url()]);
        let config = env.config_json();
        assert_undecided(&env.run(&["deploy", "src", dir]));
        assert_eq!(env.config_json(), config);
    }
}

#[test]
fn deploy_without_agent_writes_a_skill_to_the_only_folder_that_accepts_its_fields() {
    let env = Env::new();
    let _source = skill_source(
        &env,
        "src",
        &[("for-claude", CLAUDE_FIELD), ("for-grok", GROK_FIELD)],
    );
    let target = target_with(&[".claude", ".grok"]);

    let deployed = env.run_ok(&["deploy", "src", path_str(target.path())]);
    assert_eq!(
        stdout(&deployed),
        "written\tclaude-code\tskill\tfor-claude\tsrc\nwritten\tgrok-build\tskill\tfor-grok\tsrc\n"
    );
    // no warning: each skill matches its folder
    assert!(
        stderr(&deployed).ends_with(&summary(2, 0, 0)),
        "{}",
        stderr(&deployed)
    );
    for (folder, skill) in [(".claude", "for-claude"), (".grok", "for-grok")] {
        assert_eq!(names(&target.path().join(folder).join("skills")), [skill]);
    }
    for record in first_records(&env) {
        assert_eq!(record.get("mismatch"), None);
    }
}

#[test]
fn deploy_of_a_mismatched_skill_needs_agent_also_with_force() {
    // the skill would load but silently lose behavior; --force is for file conflicts only
    let mixed = format!("{CLAUDE_FIELD}{GROK_FIELD}");
    let mixed_text = "1 field of claude-code (context), 1 field of grok-build (when-to-use)";
    let claude_text = "1 field of claude-code (context)";
    let unknown_text = "1 unknown field (color)";
    for (folders, fields, class, text) in [
        (&[".grok"][..], CLAUDE_FIELD, "claude-code", claude_text),
        (&[".claude", ".grok"], &mixed, "mixed", mixed_text),
        (&[".grok"], UNKNOWN_FIELD, "unknown", unknown_text),
    ] {
        let env = Env::new();
        let _source = skill_source(&env, "src", &[("foo", fields)]);
        let target = target_with(folders);
        let dir = path_str(target.path());
        let config = env.config_json();
        for force in [&[][..], &["--force"]] {
            let deployed = env.run(&[&["deploy", "src", dir], force].concat());
            assert_eq!(code(&deployed), 1, "{class} {force:?}");
            let tail = format!(
                "error: skill foo: {class}: {text}\n{CHOOSE_AGENT_HINT}{}",
                summary(0, 0, 1)
            );
            assert!(stderr(&deployed).ends_with(&tail), "{}", stderr(&deployed));
            assert_no_assets(&target);
            assert_eq!(env.config_json(), config);
        }

        let deployed = env.run_ok(&["deploy", "src", dir, "--agent", "grok-build"]);
        assert_eq!(stdout(&deployed), "written\tgrok-build\tskill\tfoo\tsrc\n");
        let done = "\ndone: 1 written, 0 deleted, 0 updated, 0 skipped, errors: 0, warnings: 1\n";
        assert!(
            stderr(&deployed).contains(&grok_mismatch_warning("foo", text))
                && stderr(&deployed).ends_with(done),
            "{}",
            stderr(&deployed)
        );
        // the file is a copy without changes
        assert_eq!(
            read(skill_file(&target, ".grok", "foo")),
            skill_md("foo", fields)
        );
        assert!(!skill_file(&target, ".claude", "foo").exists());
        let records = first_records(&env);
        assert_eq!(records.len(), 1);
        assert_eq!(records[0]["coding_agent"], "grok-build");
        assert_eq!(records[0]["mismatch"], true);

        // the skip of a deployed asset does not warn again
        let again = env.run_ok(&["deploy", "src", dir, "--agent", "grok-build"]);
        assert!(
            stderr(&again).ends_with(&summary(0, 1, 0)),
            "{}",
            stderr(&again)
        );
    }
}

#[test]
fn deploy_that_stops_on_an_ambiguous_asset_writes_no_clear_asset_and_keeps_the_picks() {
    let env = Env::new();
    let _source = skill_source(
        &env,
        "src",
        &[
            ("clear", CLAUDE_FIELD),
            ("nowhere", UNKNOWN_FIELD),
            ("shared", ""),
        ],
    );
    let target = target_with(&[".claude", ".grok"]);
    let dir = path_str(target.path());
    let config = env.config_json();
    // each undecided asset has its error, before one hint
    let undecided = format!(
        "error: skill nowhere: unknown: 1 unknown field (color)\n\
         error: skill shared: matches claude-code, grok-build\n{CHOOSE_AGENT_HINT}{}",
        summary(0, 0, 2)
    );

    let deployed = env.run(&["deploy", "src", dir]);
    assert_eq!(code(&deployed), 1);
    assert!(
        stderr(&deployed).ends_with(&undecided),
        "{}",
        stderr(&deployed)
    );
    assert_no_assets(&target);
    assert_eq!(env.config_json(), config);

    // a pattern that leaves out the undecided assets
    env.run_ok(&["deploy", "src", dir, "cl*"]);
    assert!(skill_file(&target, ".claude", "clear").is_file());
    let config = env.config_json();
    assert_eq!(
        config["targets"][0]["picks"],
        serde_json::json!({ "src": ["cl*"] })
    );

    // a written run would drop the picks (no patterns) or add a pattern to them
    for patterns in [&[][..], &["clear", "shared"]] {
        let deployed = env.run(&[&["deploy", "src", dir], patterns].concat());
        assert_eq!(code(&deployed), 1, "{patterns:?}");
        assert_eq!(env.config_json(), config, "{patterns:?}");
    }
    assert!(!target.path().join(".grok").join("skills").exists());
}

#[test]
fn deploy_with_agent_of_an_absent_folder_fails_before_any_fetch() {
    let env = Env::new();
    let target = claude_target();
    let dir = path_str(target.path());
    let missing_url = format!("{}-gone", common::Source::new().url());

    // the present folder does not hide the absent one
    for agents in [
        &["--agent", "grok-build"][..],
        &["--agent", "claude-code", "--agent", "grok-build"],
    ] {
        let deployed = env.run(&[&["deploy", &missing_url, dir], agents].concat());
        let reason = format!("no .grok folder in {}", target_key(target.path()));
        assert_stopped(&deployed, &reason);
    }
    // a source access creates the cache
    assert!(names(env.cache.path()).is_empty());
    // premise: a fetch of this source fails with another error
    let fetched = env.run(&["deploy", &missing_url, dir, "--agent", "claude-code"]);
    assert_eq!(code(&fetched), 1);
    assert!(
        stderr(&fetched).contains("error: git fetch"),
        "{}",
        stderr(&fetched)
    );
    assert_eq!(env.config_json(), serde_json::Value::Null);
}

#[test]
fn deploy_with_an_unknown_agent_id_is_a_usage_error() {
    let env = Env::new();
    let _source = deploy_source(&env, "src");
    let target = claude_target();
    let config = env.config_json();

    let deployed = env.run(&["deploy", "src", path_str(target.path()), "--agent", "nope"]);
    assert_eq!(code(&deployed), 2);
    // the message lists the valid ids
    assert!(
        stderr(&deployed).contains("claude-code, grok-build"),
        "{}",
        stderr(&deployed)
    );
    assert_no_assets(&target);
    assert_eq!(env.config_json(), config);
}

#[test]
fn second_deploy_without_agent_keeps_the_folders_of_the_records() {
    // without this rule each second deploy would stop on the assets that are already deployed
    let env = Env::new();
    let _source = skill_source(&env, "src", &[("mismatch", CLAUDE_FIELD), ("shared", "")]);
    let target = target_with(&[".claude", ".grok"]);
    let dir = path_str(target.path());
    env.run_ok(&["deploy", "src", dir, "--agent", "grok-build"]);
    let config = env.config_json();

    let again = env.run_ok(&["deploy", "src", dir]);
    assert_eq!(stdout(&again), "");
    assert!(
        stderr(&again).ends_with(&summary(0, 2, 0)),
        "{}",
        stderr(&again)
    );
    assert_eq!(env.config_json(), config);
    assert!(names(&target.path().join(".claude")).is_empty());
}

#[test]
fn deploy_with_replace_takes_over_a_mismatched_skill_only_with_agent() {
    // a record of another alias does not select the folder, and --replace accepts no mismatch
    let env = Env::new();
    let _first = skill_source(&env, "src", &[("foo", "")]);
    let _second = skill_source(&env, "other", &[("foo", UNKNOWN_FIELD)]);
    let target = target_with(&[".claude", ".grok"]);
    let dir = path_str(target.path());
    env.run_ok(&["deploy", "src", dir, "--agent", "grok-build"]);
    let config = env.config_json();
    let skill = skill_file(&target, ".grok", "foo");

    let undecided = env.run(&["deploy", "other", dir, "--replace"]);
    assert_eq!(code(&undecided), 1);
    assert!(
        stderr(&undecided).contains("error: skill foo: unknown: 1 unknown field (color)\n"),
        "{}",
        stderr(&undecided)
    );
    assert_eq!(env.config_json(), config);
    assert_eq!(read(&skill), skill_md("foo", ""));

    let replaced = env.run_ok(&["deploy", "other", dir, "--replace", "--agent", "grok-build"]);
    assert!(
        stderr(&replaced).contains("warning: grok-build skill foo: replaced the copy from src")
            && stderr(&replaced).contains(&grok_mismatch_warning("foo", "1 unknown field (color)")),
        "{}",
        stderr(&replaced)
    );
    assert_eq!(read(&skill), skill_md("foo", UNKNOWN_FIELD));
    assert_eq!(record_keys(&env), ["skill foo other"]);
    assert_eq!(first_records(&env)[0]["mismatch"], true);
}

#[test]
fn update_asks_once_for_a_new_mismatch_until_the_skill_matches_again() {
    // an inactive record is blocked too, because `set-asset on` does not ask later
    let claude_and_unknown = format!("{CLAUDE_FIELD}{UNKNOWN_FIELD}");
    let context = "1 field of claude-code (context)";
    for active in [true, false] {
        let env = Env::new();
        let source = skill_source(&env, "src", &[("foo", "")]);
        let target = target_with(&[".grok"]);
        let dir = path_str(target.path());
        env.run_ok(&["deploy", "src", dir]);
        if !active {
            let off = set_asset(&env, &target, "skill", &["off", "foo"]);
            assert_eq!(code(&off), 0, "{}", stderr(&off));
        }
        let skill = skill_file(&target, ".grok", "foo");
        let assert_file = |fields: &str| {
            if active {
                assert_eq!(read(&skill), skill_md("foo", fields));
            } else {
                assert!(!skill.exists());
            }
        };
        let assert_blocked = |flags: &[&str]| {
            let before = env.config_json()["targets"].clone();
            let updated = env.run(&[&["update", dir], flags].concat());
            assert_eq!(code(&updated), 1, "active: {active}, {flags:?}");
            assert!(
                stderr(&updated).contains(&grok_mismatch_error("foo", context))
                    && stderr(&updated).ends_with(&summary(0, 0, 1)),
                "{}",
                stderr(&updated)
            );
            // the record keeps its old commit
            assert_eq!(env.config_json()["targets"], before);
        };
        let assert_moved = |commit: &str, mismatch: bool| {
            let record = &first_records(&env)[0];
            assert_eq!(record["commit"], commit);
            assert_eq!(record["active"], active);
            let expected = mismatch.then_some(serde_json::Value::Bool(true));
            assert_eq!(record.get("mismatch"), expected.as_ref());
        };

        let commit = commit_skills(&source, &[("foo", CLAUDE_FIELD)]);
        assert_blocked(&[]);
        // blocked again at the same commit; --force never accepts a mismatch
        assert_blocked(&["--force"]);
        assert_file("");

        let accepted = env.run_ok(&["update", dir, "--allow-mismatch"]);
        assert!(
            stderr(&accepted).contains(&grok_mismatch_warning("foo", context)),
            "{}",
            stderr(&accepted)
        );
        assert_moved(&commit, true);
        assert_file(CLAUDE_FIELD);

        // accepted for later commits, also with other fields
        let commit = commit_skills(&source, &[("foo", &claude_and_unknown)]);
        let updated = env.run_ok(&["update", dir]);
        assert!(
            stderr(&updated).ends_with("warnings: 0\n"),
            "{}",
            stderr(&updated)
        );
        assert_moved(&commit, true);
        assert_file(&claude_and_unknown);

        let commit = commit_skills(&source, &[("foo", GROK_FIELD)]);
        env.run_ok(&["update", dir]);
        assert_moved(&commit, false);
        assert_file(GROK_FIELD);

        commit_skills(&source, &[("foo", CLAUDE_FIELD)]);
        assert_blocked(&[]);
        assert_file(GROK_FIELD);
    }
}

#[test]
fn update_with_a_blocked_mismatch_still_moves_the_other_records() {
    let env = Env::new();
    let source = skill_source(&env, "src", &[("blocked", ""), ("moved", "")]);
    let target = target_with(&[".grok"]);
    let dir = path_str(target.path());
    env.run_ok(&["deploy", "src", dir]);
    let old = first_repo_commit(&env);
    let new = commit_skills(&source, &[("blocked", CLAUDE_FIELD), ("moved", GROK_FIELD)]);

    let updated = env.run(&["update", dir]);
    assert_eq!(code(&updated), 1);
    let blocked = grok_mismatch_error("blocked", "1 field of claude-code (context)");
    assert!(
        stderr(&updated).contains(&blocked) && stderr(&updated).ends_with(&summary(1, 0, 1)),
        "{}",
        stderr(&updated)
    );
    assert_eq!(
        read(skill_file(&target, ".grok", "blocked")),
        skill_md("blocked", "")
    );
    assert_eq!(
        read(skill_file(&target, ".grok", "moved")),
        skill_md("moved", GROK_FIELD)
    );
    let records = first_records(&env);
    assert_eq!(records[0]["name"], "blocked");
    assert_eq!(records[0]["commit"], old.as_str());
    assert_eq!(records[1]["name"], "moved");
    assert_eq!(records[1]["commit"], new.as_str());
}

#[test]
fn update_and_set_asset_keep_an_accepted_mismatch_without_a_flag() {
    // the skill has no tag for its coding agent: update must not remove it as gone
    let env = Env::new();
    let _source = skill_source(&env, "src", &[("foo", CLAUDE_FIELD)]);
    let target = target_with(&[".grok"]);
    let dir = path_str(target.path());
    env.run_ok(&["deploy", "src", dir, "--agent", "grok-build"]);
    let config = env.config_json();
    let skill = skill_file(&target, ".grok", "foo");

    let updated = env.run_ok(&["update", dir]);
    assert!(
        stderr(&updated).ends_with(&summary(0, 1, 0)),
        "{}",
        stderr(&updated)
    );
    assert_eq!(env.config_json(), config);

    let off = set_asset(&env, &target, "skill", &["off", "foo"]);
    assert_eq!(code(&off), 0, "{}", stderr(&off));
    assert!(!skill.exists());
    assert_eq!(first_records(&env)[0]["mismatch"], true);

    let on = set_asset(&env, &target, "skill", &["on", "foo"]);
    assert_eq!(code(&on), 0, "{}", stderr(&on));
    assert_eq!(read(&skill), skill_md("foo", CLAUDE_FIELD));
    assert_eq!(env.config_json(), config);
}

#[test]
fn update_does_not_suggest_a_skill_deployed_to_one_of_two_folders_as_new() {
    // the user chose one folder; a hint at each update would never go away
    let env = Env::new();
    let source = skill_source(&env, "src", &[("foo", "")]);
    let target = target_with(&[".claude", ".grok"]);
    let dir = path_str(target.path());
    env.run_ok(&["deploy", "src", dir, "--agent", "claude-code"]);

    let updated = env.run_ok(&["update", dir]);
    assert!(
        !stderr(&updated).contains("new assets"),
        "{}",
        stderr(&updated)
    );

    // a skill without any record is new, also when no coding agent accepts it
    commit_skills(&source, &[("bar", UNKNOWN_FIELD)]);
    let updated = env.run_ok(&["update", dir]);
    assert!(
        stderr(&updated).contains(&new_assets_hint("src", target.path(), " --agent <id>")),
        "{}",
        stderr(&updated)
    );
}

#[test]
fn update_hint_names_agent_only_when_the_suggested_deploy_needs_it() {
    let env = Env::new();
    let source = skill_source(&env, "src", &[("foo", "")]);
    let target = target_with(&[".claude", ".grok"]);
    let dir = path_str(target.path());
    env.run_ok(&["deploy", "src", dir, "--agent", "claude-code"]);

    // one folder accepts the fields: the plain command works
    commit_skills(&source, &[("for-claude", CLAUDE_FIELD)]);
    let updated = env.run_ok(&["update", dir]);
    assert!(
        stderr(&updated).contains(&new_assets_hint("src", target.path(), "")),
        "{}",
        stderr(&updated)
    );

    // both folders match: the plain command would stop
    commit_skills(&source, &[("shared", "")]);
    let updated = env.run_ok(&["update", dir]);
    assert!(
        stderr(&updated).contains(&format!(
            "{}  {AGENT_SCOPE}",
            new_assets_hint("src", target.path(), " --agent <id>")
        )),
        "{}",
        stderr(&updated)
    );
}

#[test]
fn deploy_writes_an_asset_again_when_the_folder_of_its_record_is_gone() {
    let env = Env::new();
    let _source = skill_source(&env, "src", &[("shared", ""), ("for-grok", GROK_FIELD)]);
    let target = target_with(&[".grok"]);
    let dir = path_str(target.path());
    env.run_ok(&["deploy", "src", dir]);
    std::fs::remove_dir_all(target.path().join(".grok")).expect("remove folder");
    std::fs::create_dir(target.path().join(".claude")).expect("create folder");

    // the class rules apply: the present folder does not accept the Grok Build skill
    let config = env.config_json();
    let undecided = env.run(&["deploy", "src", dir]);
    assert_eq!(code(&undecided), 1, "{}", stderr(&undecided));
    assert!(
        stderr(&undecided).contains("error: skill for-grok: grok-build: "),
        "{}",
        stderr(&undecided)
    );
    assert_eq!(env.config_json(), config);

    let deployed = env.run_ok(&["deploy", "src", dir, "shared"]);
    assert_eq!(
        stdout(&deployed),
        "written\tclaude-code\tskill\tshared\tsrc\n"
    );
}

#[test]
fn update_moves_the_other_records_when_the_folder_of_one_is_gone() {
    let env = Env::new();
    let source = skill_source(&env, "src", &[("foo", "")]);
    let target = target_with(&[".grok"]);
    let dir = path_str(target.path());
    env.run_ok(&["deploy", "src", dir]);
    std::fs::remove_dir_all(target.path().join(".grok")).expect("remove folder");
    std::fs::create_dir(target.path().join(".claude")).expect("create folder");
    env.run_ok(&["deploy", "src", dir]);
    let new = commit_skills(&source, &[("foo", "license: MIT\n")]);

    let updated = env.run_ok(&["update", dir]);
    assert!(
        stderr(&updated).contains("warning: grok-build skill foo: the grok-build folder is absent"),
        "{}",
        stderr(&updated)
    );
    let records = first_records(&env);
    let commit_of = |id: &str| {
        let record = records.iter().find(|record| record["coding_agent"] == id);
        record.expect("record")["commit"].clone()
    };
    assert_eq!(commit_of("claude-code"), new.as_str());
    assert_ne!(commit_of("grok-build"), new.as_str());
}

#[test]
fn deploy_into_an_added_folder_names_the_agent_flag() {
    // the assets stay in the folder of their records: the user must learn how to copy them
    let env = Env::new();
    let _source = skill_source(&env, "src", &[("foo", "")]);
    let target = claude_target();
    let dir = path_str(target.path());
    env.run_ok(&["deploy", "src", dir]);
    std::fs::create_dir(target.path().join(".grok")).expect("create folder");

    let again = env.run_ok(&["deploy", "src", dir]);
    let hint = format!(
        "nothing to deploy for grok-build\n\
         hint: to copy the deployed assets there, add --agent grok-build\n  {AGENT_SCOPE}"
    );
    assert!(stderr(&again).contains(&hint), "{}", stderr(&again));
}

/// Makes each write of the skill in `skill_dir` fail while the returned value lives: Windows does
/// not rename a folder with a file that is open without delete sharing
#[cfg(windows)]
fn block_skill_write(skill_dir: &Path) -> Option<std::fs::File> {
    use std::os::windows::fs::OpenOptionsExt;
    const FILE_SHARE_READ: u32 = 1;
    let file = std::fs::OpenOptions::new()
        .read(true)
        .share_mode(FILE_SHARE_READ)
        .open(skill_dir.join("SKILL.md"))
        .expect("open SKILL.md");
    Some(file)
}

/// Makes each write of the skill in `skill_dir`, and of no other skill, fail while the returned
/// value lives: a read-only folder with a file is at its temp path, so it cannot be removed.
/// `None` when the user ignores permissions (root)
#[cfg(unix)]
fn block_skill_write(skill_dir: &Path) -> Option<ReadOnlyFolder> {
    use std::os::unix::fs::PermissionsExt;
    let name = skill_dir.file_name().expect("skill name").to_string_lossy();
    let temp = skill_dir.with_file_name(format!(".{name}.cadep-tmp"));
    std::fs::create_dir(&temp).expect("create the temp folder");
    std::fs::write(temp.join("kept"), b"").expect("write a file");
    std::fs::set_permissions(&temp, std::fs::Permissions::from_mode(0o555))
        .expect("block the folder");
    let blocked = ReadOnlyFolder(temp);
    let ignored = std::fs::write(blocked.0.join("probe"), b"").is_ok();
    (!ignored).then_some(blocked)
}

#[cfg(unix)]
struct ReadOnlyFolder(PathBuf);

#[cfg(unix)]
impl Drop for ReadOnlyFolder {
    fn drop(&mut self) {
        use std::os::unix::fs::PermissionsExt;
        // best effort: a folder that stays fails the next write of the test
        let _ = std::fs::set_permissions(&self.0, std::fs::Permissions::from_mode(0o755));
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

#[test]
fn update_with_a_failed_write_restores_the_mismatch_state() {
    // the write of `zed` succeeds and saves the config, which would persist a state of `foo` that
    // is not restored
    let env = Env::new();
    let source = skill_source(&env, "src", &[("foo", ""), ("zed", "")]);
    let target = target_with(&[".grok"]);
    let dir = path_str(target.path());
    env.run_ok(&["deploy", "src", dir]);
    let skill_dir = target.path().join(".grok").join("skills").join("foo");
    if block_skill_write(&skill_dir).is_none() {
        eprintln!("skipped: this user ignores folder permissions");
        return;
    }
    let failed_update = |args: &[&str]| {
        let before = env.config_json();
        let blocked = block_skill_write(&skill_dir).expect("blocked write");
        let updated = env.run(args);
        drop(blocked);
        assert_eq!(code(&updated), 1, "{}", stderr(&updated));
        assert!(
            stderr(&updated).contains("error: grok-build skill foo: cannot "),
            "{}",
            stderr(&updated)
        );
        assert!(
            stdout(&updated).contains("written\tgrok-build\tskill\tzed\tsrc\n"),
            "{}",
            stdout(&updated)
        );
        assert_eq!(
            env.config_json()["targets"][0]["records"][0],
            before["targets"][0]["records"][0]
        );
    };

    // a new mismatch is not accepted when its write fails
    commit_skills(&source, &[("foo", CLAUDE_FIELD), ("zed", "license: a\n")]);
    failed_update(&["update", dir, "--allow-mismatch"]);
    assert_eq!(first_records(&env)[0].get("mismatch"), None);
    env.run_ok(&["update", dir, "--allow-mismatch"]);
    assert_eq!(first_records(&env)[0]["mismatch"], true);

    // an accepted mismatch stays when the write of a matching version fails
    commit_skills(
        &source,
        &[("foo", "license: MIT\n"), ("zed", "license: b\n")],
    );
    failed_update(&["update", dir]);
    assert_eq!(first_records(&env)[0]["mismatch"], true);
}

/// Target with both folders and skill `foo` of `src` in `.grok` only; `other` has `foo` too.
/// Returns the sources, which own the repos
fn takeover_across_folders(env: &Env) -> (TempDir, [common::Source; 2]) {
    let first = skill_source(env, "src", &[("foo", "")]);
    let second = skill_source(env, "other", &[("foo", "license: MIT\n")]);
    let target = target_with(&[".claude", ".grok"]);
    let dir = path_str(target.path());
    env.run_ok(&["deploy", "src", dir, "--agent", "grok-build"]);
    (target, [first, second])
}

#[test]
fn deploy_of_a_name_deployed_from_another_alias_in_another_folder_fails() {
    let env = Env::new();
    let (target, _sources) = takeover_across_folders(&env);
    let dir = path_str(target.path());
    let config = env.config_json();

    for force in [&[][..], &["--force"]] {
        let args = ["deploy", "other", dir, "--agent", "claude-code"];
        let deployed = env.run(&[&args[..], force].concat());
        assert_eq!(code(&deployed), 1);
        assert!(
            stderr(&deployed).contains(
                "error: claude-code skill foo: foo already deployed from src\n  --replace replaces it\n"
            ),
            "{}",
            stderr(&deployed)
        );
        assert!(!skill_file(&target, ".claude", "foo").exists());
        assert_eq!(env.config_json(), config);
    }
}

#[test]
fn deploy_with_replace_takes_over_a_copy_in_another_folder() {
    let env = Env::new();
    let (target, _sources) = takeover_across_folders(&env);
    let dir = path_str(target.path());

    let args = [
        "deploy",
        "other",
        dir,
        "--agent",
        "claude-code",
        "--replace",
    ];
    let replaced = env.run_ok(&args);
    assert_eq!(
        stdout(&replaced),
        "replaced\tclaude-code\tskill\tfoo\tother\n\
         removed\tgrok-build\tskill\tfoo\tsrc\n"
    );
    assert!(
        stderr(&replaced)
            .contains("warning: grok-build skill foo: replaced the copy from src\n  removed\n")
            && stderr(&replaced).contains(
                "done: 1 written, 1 deleted, 0 updated, 0 skipped, errors: 0, warnings: 1\n"
            ),
        "{}",
        stderr(&replaced)
    );
    assert_eq!(
        read(skill_file(&target, ".claude", "foo")),
        skill_md("foo", "license: MIT\n")
    );
    assert!(
        !target
            .path()
            .join(".grok")
            .join("skills")
            .join("foo")
            .exists()
    );
    assert_eq!(record_keys(&env), ["skill foo other"]);
}

#[test]
fn deploy_with_replace_of_a_changed_copy_in_another_folder_needs_force() {
    let env = Env::new();
    let (target, _sources) = takeover_across_folders(&env);
    let dir = path_str(target.path());
    let old = skill_file(&target, ".grok", "foo");
    std::fs::write(&old, b"mine\n").expect("edit skill");
    let config = env.config_json();
    let args = [
        "deploy",
        "other",
        dir,
        "--replace",
        "--agent",
        "claude-code",
    ];

    // two routed folders report the changed copy once
    let both = [&args[..], &["--agent", "grok-build"]].concat();
    for args in [&args[..], &both] {
        let replaced = env.run(args);
        assert_eq!(code(&replaced), 1);
        assert!(
            stderr(&replaced).contains("error: grok-build skill foo: changed file conflict:")
                && stderr(&replaced).ends_with(&summary(0, 0, 1)),
            "{}",
            stderr(&replaced)
        );
        assert!(!skill_file(&target, ".claude", "foo").exists());
        assert_eq!(read(&old), b"mine\n");
        assert_eq!(env.config_json(), config);
    }

    env.run_ok(&[&args[..], &["--force"]].concat());
    assert!(!old.exists());
    assert_eq!(record_keys(&env), ["skill foo other"]);
}

#[test]
fn deploy_with_replace_keeps_the_old_copy_when_the_new_write_fails() {
    let env = Env::new();
    let (target, _sources) = takeover_across_folders(&env);
    let dir = path_str(target.path());
    // a file in place of the skills folder
    std::fs::write(target.path().join(".claude").join("skills"), b"").expect("block skills");
    let config = env.config_json();

    let args = [
        "deploy",
        "other",
        dir,
        "--agent",
        "claude-code",
        "--replace",
    ];
    let replaced = env.run(&args);
    assert_eq!(code(&replaced), 1);
    assert!(
        stderr(&replaced).contains("error: claude-code skill foo: cannot "),
        "{}",
        stderr(&replaced)
    );
    assert_eq!(
        read(skill_file(&target, ".grok", "foo")),
        skill_md("foo", "")
    );
    assert_eq!(env.config_json(), config);
}

#[test]
fn deploy_with_replace_drops_the_record_of_an_absent_folder() {
    let env = Env::new();
    let (target, _sources) = takeover_across_folders(&env);
    let dir = path_str(target.path());
    std::fs::remove_dir_all(target.path().join(".grok")).expect("remove folder");

    let replaced = env.run_ok(&["deploy", "other", dir, "--replace"]);
    assert!(
        stderr(&replaced)
            .contains("done: 1 written, 0 deleted, 1 updated, 0 skipped, errors: 0, warnings: 1\n"),
        "{}",
        stderr(&replaced)
    );
    assert!(!target.path().join(".grok").exists());
    assert_eq!(record_keys(&env), ["skill foo other"]);
}

#[test]
fn update_skips_an_inactive_mismatch_of_an_absent_folder_with_a_warning() {
    let env = Env::new();
    let source = skill_source(&env, "src", &[("foo", "")]);
    let target = target_with(&[".grok"]);
    let dir = path_str(target.path());
    env.run_ok(&["deploy", "src", dir]);
    let off = set_asset(&env, &target, "skill", &["off", "foo"]);
    assert_eq!(code(&off), 0, "{}", stderr(&off));
    std::fs::remove_dir_all(target.path().join(".grok")).expect("remove folder");
    let records = first_records(&env);
    commit_skills(&source, &[("foo", CLAUDE_FIELD)]);

    let updated = env.run_ok(&["update", dir]);
    assert!(
        stderr(&updated).contains("warning: grok-build skill foo: the grok-build folder is absent"),
        "{}",
        stderr(&updated)
    );
    assert_eq!(first_records(&env), records);
}

// set-asset --agent

/// Target with both folders and the skills `foo` and `bar` of `src`: `foo` in each folder, `bar`
/// in `.claude` only
fn foo_in_both_folders(env: &Env) -> (common::Source, TempDir) {
    let source = skill_source(env, "src", &[("foo", ""), ("bar", "")]);
    let target = target_with(&[".claude", ".grok"]);
    let dir = path_str(target.path());
    let both = ["--agent", "claude-code", "--agent", "grok-build"];
    env.run_ok(&[&["deploy", "src", dir, "foo"], &both[..]].concat());
    env.run_ok(&["deploy", "src", dir, "bar", "--agent", "claude-code"]);
    (source, target)
}

/// `config` with `active` = false in the first target's records of `name` of these coding agents
fn with_copies_off(config: &serde_json::Value, name: &str, ids: &[&str]) -> serde_json::Value {
    let mut config = config.clone();
    let records = config["targets"][0]["records"]
        .as_array_mut()
        .expect("records");
    for id in ids {
        let record = records
            .iter_mut()
            .find(|record| record["coding_agent"] == *id && record["name"] == name)
            .expect("record of the copy");
        record["active"] = false.into();
    }
    config
}

#[test]
fn set_asset_with_agent_changes_only_the_copy_of_that_coding_agent() {
    // the purpose of the flag: off in one folder, on in the other
    let env = Env::new();
    let (_source, target) = foo_in_both_folders(&env);
    let config = env.config_json();
    let [claude, grok] = [".claude", ".grok"].map(|folder| skill_file(&target, folder, "foo"));

    let off = set_asset(
        &env,
        &target,
        "skill",
        &["off", "foo", "--agent", "grok-build"],
    );
    assert_eq!(code(&off), 0, "{}", stderr(&off));
    assert!(
        stderr(&off).ends_with(&summary_with_deleted(0, 1, 0, 0)),
        "{}",
        stderr(&off)
    );
    assert!(!grok.exists());
    assert_eq!(read(&claude), skill_md("foo", ""));
    assert_eq!(
        env.config_json(),
        with_copies_off(&config, "foo", &["grok-build"])
    );

    let on = set_asset(
        &env,
        &target,
        "skill",
        &["on", "foo", "--agent", "grok-build"],
    );
    assert_eq!(code(&on), 0, "{}", stderr(&on));
    // the active copy in `.claude` is not selected: it is not counted as skipped
    assert!(stderr(&on).ends_with(&summary(1, 0, 0)), "{}", stderr(&on));
    assert_eq!(read(&grok), skill_md("foo", ""));
    assert_eq!(env.config_json(), config);
}

#[test]
fn set_asset_without_agent_or_with_both_ids_changes_both_copies() {
    // scripts without the flag must keep their effect on all folders
    let env = Env::new();
    let (_source, target) = foo_in_both_folders(&env);
    let config = env.config_json();
    let copies = [".claude", ".grok"].map(|folder| skill_file(&target, folder, "foo"));

    for agents in [
        &[][..],
        &["--agent", "claude-code", "--agent", "grok-build"],
    ] {
        let off = set_asset(&env, &target, "skill", &[&["off", "foo"], agents].concat());
        assert_eq!(code(&off), 0, "{agents:?}: {}", stderr(&off));
        assert!(copies.iter().all(|copy| !copy.exists()), "{agents:?}");
        assert_eq!(
            env.config_json(),
            with_copies_off(&config, "foo", &["claude-code", "grok-build"]),
            "{agents:?}"
        );

        let on = set_asset(&env, &target, "skill", &[&["on", "foo"], agents].concat());
        assert_eq!(code(&on), 0, "{agents:?}: {}", stderr(&on));
        for copy in &copies {
            assert_eq!(read(copy), skill_md("foo", ""), "{agents:?}");
        }
        assert_eq!(env.config_json(), config, "{agents:?}");
    }
}

#[test]
fn set_asset_with_agent_without_records_of_the_kind_changes_nothing() {
    let env = Env::new();
    let (_source, _) = deploy_source(&env, "src");
    let target = target_with(&[".claude", ".grok"]);
    let dir = path_str(target.path());
    // `.grok` has an agent: records of another kind do not count
    env.run_ok(&["deploy", "src", dir, "skill:bar", "--agent", "claude-code"]);
    env.run_ok(&["deploy", "src", dir, "agent:foo", "--agent", "grok-build"]);
    let config = env.config_json();

    // an id with records does not hide the id without records
    for agents in [
        &["--agent", "grok-build"][..],
        &["--agent", "claude-code", "--agent", "grok-build"],
    ] {
        let off = set_asset(&env, &target, "skill", &[&["off", "*"], agents].concat());
        assert_stopped(&off, "no skill assets deployed for grok-build");
        assert_eq!(env.config_json(), config);
        assert_eq!(read(skill_dir(&target, "bar").join("SKILL.md")), SKILL_BAR);
    }
}

#[test]
fn set_asset_with_an_unknown_agent_id_is_a_usage_error() {
    let env = Env::new();
    let (_source, target) = foo_in_both_folders(&env);
    let config = env.config_json();

    let off = set_asset(&env, &target, "skill", &["off", "foo", "--agent", "nope"]);
    assert_eq!(code(&off), 2);
    // the message lists the valid ids
    assert!(
        stderr(&off).contains("claude-code, grok-build"),
        "{}",
        stderr(&off)
    );
    assert_eq!(env.config_json(), config);
}

#[test]
fn set_asset_off_with_agent_of_a_deleted_folder_turns_the_record_off() {
    // the flag filters records: it must not need the folder, as `deploy --agent` does
    let env = Env::new();
    let (_source, target) = foo_in_both_folders(&env);
    let config = env.config_json();
    std::fs::remove_dir_all(target.path().join(".grok")).expect("delete .grok");

    let off = set_asset(
        &env,
        &target,
        "skill",
        &["off", "foo", "--agent", "grok-build"],
    );
    assert_eq!(code(&off), 0, "{}", stderr(&off));
    assert_eq!(
        env.config_json(),
        with_copies_off(&config, "foo", &["grok-build"])
    );
    assert!(!target.path().join(".grok").exists());
    assert_eq!(
        read(skill_file(&target, ".claude", "foo")),
        skill_md("foo", "")
    );
}

#[test]
fn set_asset_on_with_agent_of_a_deleted_folder_names_that_folder() {
    // `.claude` is present: "no coding agent folder" would be false
    let env = Env::new();
    let (_source, target) = foo_in_both_folders(&env);
    let agent = ["--agent", "grok-build"];
    let off = set_asset(
        &env,
        &target,
        "skill",
        &[&["off", "foo"], &agent[..]].concat(),
    );
    assert_eq!(code(&off), 0, "{}", stderr(&off));
    let config = env.config_json();
    std::fs::remove_dir_all(target.path().join(".grok")).expect("delete .grok");

    let on = set_asset(
        &env,
        &target,
        "skill",
        &[&["on", "foo"], &agent[..]].concat(),
    );
    let reason = format!("no .grok folder in {}", target_key(target.path()));
    assert_stopped(&on, &reason);
    assert_eq!(env.config_json(), config);
    assert!(!target.path().join(".grok").exists());
    assert_eq!(
        read(skill_file(&target, ".claude", "foo")),
        skill_md("foo", "")
    );
}

/// Creates directory link `link` to `to`; a junction on Windows, which needs no symlink rights
fn link_dir(to: &Path, link: &Path) {
    #[cfg(unix)]
    std::os::unix::fs::symlink(to, link).expect("create link");
    #[cfg(windows)]
    {
        let output = Command::new("cmd")
            .args(["/C", "mklink", "/J"])
            .args([link, to])
            .output()
            .expect("run mklink");
        assert!(output.status.success(), "{}", stderr(&output));
    }
}

/// `foo_in_both_folders` with `.grok` as a link to `.claude`
fn foo_in_linked_folders(env: &Env) -> (common::Source, TempDir) {
    let (source, target) = foo_in_both_folders(env);
    let grok = target.path().join(".grok");
    std::fs::remove_dir_all(&grok).expect("delete .grok");
    link_dir(&target.path().join(".claude"), &grok);
    (source, target)
}

#[test]
fn set_asset_off_with_agent_keeps_files_that_a_linked_folder_shares_with_an_active_record() {
    let env = Env::new();
    let (_source, target) = foo_in_linked_folders(&env);
    let config = env.config_json();
    let copy = skill_file(&target, ".claude", "foo");

    // `--force` does not override the refusal
    for force in [&[][..], &["--force"]] {
        let args = [&["off", "foo", "--agent", "grok-build"], force].concat();
        let off = set_asset(&env, &target, "skill", &args);
        // the named command keeps `--force`
        let flag = if force.is_empty() { "" } else { " --force" };
        let reason = format!(
            "grok-build skill foo: linked folder conflict: claude-code skill foo has the same \
             files and stays on\n  without --agent, both go off: cadep set-asset skill '{}' off \
             'foo'{flag}",
            target_key(target.path())
        );
        assert_stopped(&off, &reason);
        assert_eq!(env.config_json(), config, "{force:?}");
        assert_eq!(read(&copy), skill_md("foo", ""), "{force:?}");
    }

    // no active record keeps the files when both records go off
    let off = set_asset(&env, &target, "skill", &["off", "foo"]);
    assert_eq!(code(&off), 0, "{}", stderr(&off));
    assert!(!copy.exists());
    assert_eq!(
        env.config_json(),
        with_copies_off(&config, "foo", &["claude-code", "grok-build"])
    );
}

#[test]
fn set_asset_off_keeps_shared_files_when_the_off_of_the_linked_record_fails() {
    let env = Env::new();
    let (source, target) = foo_in_linked_folders(&env);
    // `update` moves only the grok-build record, so the files are a change for claude-code
    commit_skills(&source, &[("foo", GROK_FIELD), ("bar", "")]);
    env.run(&["update", path_str(target.path())]);
    let config = env.config_json();
    let copy = skill_file(&target, ".claude", "foo");
    assert_eq!(read(&copy), skill_md("foo", GROK_FIELD));

    // no hint: without `--agent`, the claude-code record fails too
    for agents in [&[][..], &["--agent", "grok-build"]] {
        let off = set_asset(&env, &target, "skill", &[&["off", "foo"], agents].concat());
        assert_eq!(code(&off), 1, "{agents:?}");
        let errors = stderr(&off);
        assert!(
            errors.contains(
                "error: grok-build skill foo: linked folder conflict: claude-code skill foo has \
                 the same files and stays on\n"
            ) && !errors.contains("without --agent"),
            "{agents:?}: {errors}"
        );
        assert_eq!(
            errors.contains("error: claude-code skill foo: changed file conflict"),
            agents.is_empty(),
            "{errors}"
        );
        assert_eq!(env.config_json(), config, "{agents:?}");
        assert_eq!(read(&copy), skill_md("foo", GROK_FIELD), "{agents:?}");
    }

    let forced = set_asset(&env, &target, "skill", &["off", "foo", "--force"]);
    assert_eq!(code(&forced), 0, "{}", stderr(&forced));
    assert!(!copy.exists());
    assert_eq!(
        env.config_json(),
        with_copies_off(&config, "foo", &["claude-code", "grok-build"])
    );
}

#[test]
fn set_asset_off_keeps_shared_files_when_path_safety_refuses_the_linked_record() {
    let env = Env::new();
    let (_source, target) = foo_in_both_folders(&env);
    // only the skills folder is a link: its files are outside `.claude`
    let [claude, grok] = [".claude", ".grok"].map(|folder| target.path().join(folder));
    std::fs::remove_dir_all(claude.join("skills")).expect("delete claude skills");
    link_dir(&grok.join("skills"), &claude.join("skills"));
    let config = env.config_json();

    let off = set_asset(&env, &target, "skill", &["off", "foo", "--force"]);
    assert_eq!(code(&off), 1);
    let errors = stderr(&off);
    assert!(
        errors.contains("error: claude-code skill foo: path safety")
            && errors.contains("error: grok-build skill foo: linked folder conflict")
            && !errors.contains("without --agent"),
        "{errors}"
    );
    assert_eq!(env.config_json(), config);
    assert_eq!(
        read(skill_file(&target, ".grok", "foo")),
        skill_md("foo", "")
    );
}

#[test]
fn set_asset_on_accepts_the_files_that_an_active_record_wrote_through_a_linked_folder() {
    let env = Env::new();
    let (_source, target) = foo_in_linked_folders(&env);
    let config = env.config_json();
    let copy = skill_file(&target, ".claude", "foo");

    // both records in one run, then one run each
    for runs in [
        &[&[][..]][..],
        &[&["--agent", "claude-code"], &["--agent", "grok-build"]],
    ] {
        let off = set_asset(&env, &target, "skill", &["off", "foo"]);
        assert_eq!(code(&off), 0, "{}", stderr(&off));
        for agents in runs {
            let on = set_asset(&env, &target, "skill", &[&["on", "foo"], *agents].concat());
            assert_eq!(code(&on), 0, "{runs:?}: {}", stderr(&on));
        }
        assert_eq!(env.config_json(), config, "{runs:?}");
        assert_eq!(read(&copy), skill_md("foo", ""), "{runs:?}");
    }

    // other files at the shared location stay a conflict
    let grok_off = with_copies_off(&config, "foo", &["grok-build"]);
    write_config(&env, &grok_off);
    std::fs::write(&copy, b"mine\n").expect("edit skill");
    let on = set_asset(&env, &target, "skill", &["on", "foo"]);
    assert_eq!(code(&on), 1);
    assert!(
        stderr(&on).contains("error: grok-build skill foo: untracked file conflict"),
        "{}",
        stderr(&on)
    );
    assert_eq!(env.config_json(), grok_off);
    assert_eq!(read(&copy), b"mine\n");
}

#[test]
fn set_asset_on_of_a_record_with_an_unknown_coding_agent_id_names_the_id() {
    let env = Env::new();
    let (_source, target) = foo_in_both_folders(&env);
    let mut config = with_copies_off(&env.config_json(), "foo", &["grok-build"]);
    let record = config["targets"][0]["records"]
        .as_array_mut()
        .expect("records")
        .iter_mut()
        .find(|record| record["coding_agent"] == "grok-build")
        .expect("grok-build record");
    record["coding_agent"] = "nope".into();
    write_config(&env, &config);

    let on = set_asset(&env, &target, "skill", &["on", "foo"]);
    assert_stopped(&on, "unknown coding agent nope");
    assert_eq!(env.config_json(), config);
}

#[test]
fn set_asset_with_a_pattern_that_matches_only_a_copy_outside_agent_is_an_error() {
    // a silent success would hide that the asset in the other folder did not change
    let env = Env::new();
    let (_source, target) = foo_in_both_folders(&env);
    let config = env.config_json();

    let off = set_asset(
        &env,
        &target,
        "skill",
        &["off", "bar", "--agent", "grok-build"],
    );
    assert_stopped(&off, "bar: no skill asset matches");
    assert_eq!(env.config_json(), config);
    assert_eq!(
        read(skill_file(&target, ".claude", "bar")),
        skill_md("bar", "")
    );
    assert!(skill_file(&target, ".grok", "foo").is_file());
}

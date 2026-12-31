//! Smoke tests, ignored by default: a real `https` source and the runs that need a terminal
//! (interactive `set-asset`, colors). They replace manual checks (smoke test plan, 2026-12-23).
//!
//! The network tests use the tags `v1.4.0` and `v1.5.8` of the public repo
//! `gsscoder/claude-coding-agents`: the tags must not move

use std::io::{Read, Write};
use std::sync::mpsc;
use std::thread;
use std::time::{Duration, Instant};

use portable_pty::{Child, CommandBuilder, MasterPty, PtySize, native_pty_system};

use super::*;

const GITHUB_SOURCE: &str = "gsscoder/claude-coding-agents";

/// First 8 characters of the git blob id of the file at `path`: equal ids are equal bytes
fn blob(path: &Path) -> String {
    let dir = path.parent().expect("file parent");
    let mut id = git_in(dir, &["hash-object", "--no-filters", path_str(path)]);
    id.truncate(8);
    id
}

/// A cadep run on a pseudo-terminal
struct Terminal {
    child: Box<dyn Child + Send + Sync>,
    writer: Box<dyn Write + Send>,
    received: mpsc::Receiver<Vec<u8>>,
    /// Output that is received so far
    bytes: Vec<u8>,
    /// Keeps the terminal open during the run
    _master: Box<dyn MasterPty + Send>,
}

impl Terminal {
    fn send(&mut self, text: &str) {
        self.writer
            .write_all(text.as_bytes())
            .expect("write terminal");
    }

    /// Waits until `text` is `times` times in the output, and returns the output
    fn wait_for(&mut self, text: &str, times: usize) -> String {
        let deadline = Instant::now() + Duration::from_secs(30);
        loop {
            let output = String::from_utf8_lossy(&self.bytes);
            if output.matches(text).count() >= times {
                return output.into_owned();
            }
            let left = deadline.saturating_duration_since(Instant::now());
            match self.received.recv_timeout(left) {
                Ok(chunk) => self.bytes.extend(chunk),
                Err(error) => {
                    panic!("no {times} x {text:?} in the terminal output ({error}): {output:?}")
                }
            }
        }
    }

    /// Returns the exit code and the terminal output up to the summary line
    fn finish(mut self) -> (u32, String) {
        // the summary is the last line; no wait for EOF: ConPTY sends it only when the terminal closes
        let output = self.wait_for("warnings: ", 1);
        let status = self.child.wait().expect("wait for cadep");
        (status.exit_code(), output)
    }
}

/// Starts cadep on a pseudo-terminal
fn start_in_terminal(env: &Env, args: &[&str]) -> Terminal {
    let piped = env.command(args);
    let mut command = CommandBuilder::new(piped.get_program());
    command.args(piped.get_args());
    for (key, value) in piped.get_envs() {
        match value {
            Some(value) => command.env(key, value),
            None => command.env_remove(key),
        }
    }
    command.cwd(piped.get_current_dir().expect("working dir"));
    command.env("TERM", "xterm-256color");
    command.env_remove("NO_COLOR");
    command.env_remove("CLICOLOR");

    // wide enough that no line wraps
    let size = PtySize {
        rows: 50,
        cols: 200,
        pixel_width: 0,
        pixel_height: 0,
    };
    let terminal = native_pty_system().openpty(size).expect("open terminal");
    let child = terminal.slave.spawn_command(command).expect("run cadep");
    drop(terminal.slave);
    let mut reader = terminal.master.try_clone_reader().expect("terminal reader");
    let writer = terminal.master.take_writer().expect("terminal writer");
    let (chunks, received) = mpsc::channel();
    let mut run = Terminal {
        child,
        writer,
        received,
        bytes: Vec::new(),
        _master: terminal.master,
    };
    // ConPTY is opened with the "inherit cursor" flag: it waits for this cursor position reply
    if cfg!(windows) {
        run.send("\x1b[1;1R");
    }

    thread::spawn(move || {
        let mut chunk = [0; 4096];
        while let Ok(length @ 1..) = reader.read(&mut chunk) {
            if chunks.send(chunk[..length].to_vec()).is_err() {
                break;
            }
        }
    });
    run
}

/// Runs cadep on a pseudo-terminal and writes `keys` when the interactive list is on screen;
/// returns the exit code and the terminal output up to the summary line
fn run_in_terminal(env: &Env, args: &[&str], keys: Option<&str>) -> (u32, String) {
    let mut terminal = start_in_terminal(env, args);
    if let Some(keys) = keys {
        terminal.wait_for("esc: cancel", 1);
        terminal.send(keys);
    }
    terminal.finish()
}

/// Count of write system calls of process `pid`, read when it sleeps: after a frame of the list
/// is on screen, it sleeps only when it has made all writes of the frame
#[cfg(target_os = "linux")]
fn write_calls_when_idle(pid: u32) -> u64 {
    let proc_file = |name: &str| {
        std::fs::read_to_string(format!("/proc/{pid}/{name}")).expect("read process file")
    };
    let deadline = Instant::now() + Duration::from_secs(30);
    // the state follows the command name in parentheses
    while !proc_file("stat")
        .rsplit_once(") ")
        .is_some_and(|(_, fields)| fields.starts_with('S'))
    {
        assert!(Instant::now() < deadline, "process {pid} does not sleep");
        thread::yield_now();
    }
    proc_file("io")
        .lines()
        .find_map(|line| line.strip_prefix("syscw: "))
        .and_then(|count| count.parse().ok())
        .expect("syscw count")
}

// network

#[test]
#[ignore = "smoke: needs network"]
fn github_source_goes_through_the_full_lifecycle() {
    // only a real remote shows that fetch works over `https` and keeps the bytes
    let env = Env::new();
    let target = claude_target();
    let dir = path_str(target.path());
    let agent = agent_file(&target, "bug-hunter");
    let skill = skill_dir(&target, "code-engineer").join("SKILL.md");

    env.run_ok(&["repo", "add", "smoke", GITHUB_SOURCE, "--ref", "v1.5.8"]);
    assert_eq!(
        first_repo_commit(&env),
        "21565b590a181f58cdd3367d8c8fe20de19dc99e"
    );

    env.run_ok(&[
        "deploy",
        "smoke",
        dir,
        "agent:bug-hunter",
        "skill:code-engineer",
    ]);
    assert_eq!(blob(&agent), "18b7a6f9");
    assert_eq!(blob(&skill), "5fc8a23d");
    let shown = stdout(&env.run_ok(&["show", dir]));
    assert!(shown.contains("\tagent\tbug-hunter\tsmoke\t"), "{shown}");
    assert!(shown.contains("\tskill\tcode-engineer\tsmoke\t"), "{shown}");

    env.run_ok(&["set-asset", "agent", dir, "off", "bug-hunter"]);
    assert!(!agent.exists());
    env.run_ok(&["set-asset", "agent", dir, "on", "bug-hunter"]);
    assert_eq!(blob(&agent), "18b7a6f9");

    env.run_ok(&["undeploy", "smoke", dir]);
    assert!(!agent.exists());
    assert!(!skill.exists());
    env.run_ok(&["repo", "remove", "smoke"]);
    assert_eq!(env.config_json()["repos"], serde_json::json!([]));
}

#[test]
#[ignore = "smoke: needs network"]
fn update_moves_a_github_source_between_two_tags() {
    // the two tags differ by a kept, a changed and a removed agent
    let env = Env::new();
    let target = claude_target();
    let dir = path_str(target.path());

    env.run_ok(&["repo", "add", "smoke", GITHUB_SOURCE, "--ref", "v1.4.0"]);
    env.run_ok(&[
        "deploy",
        "smoke",
        dir,
        "agent:bug-hunter",
        "agent:test-auditor",
        "agent:strategy-planner",
    ]);
    assert!(agent_file(&target, "strategy-planner").exists());
    // only an inactive record is `repinned`: `update` writes each active record that moves
    env.run_ok(&["set-asset", "agent", dir, "off", "bug-hunter"]);

    env.run_ok(&["repo", "set-ref", "smoke", "v1.5.8"]);
    let updated = stdout(&env.run_ok(&["update", dir]));
    for (action, name) in [
        ("repinned", "bug-hunter"),
        ("written", "test-auditor"),
        ("removed", "strategy-planner"),
    ] {
        let row = format!("{action}\tclaude-code\tagent\t{name}\tsmoke\n");
        assert!(updated.contains(&row), "{updated}");
    }
    assert!(!agent_file(&target, "bug-hunter").exists());
    assert_eq!(blob(&agent_file(&target, "test-auditor")), "0a5cdc89");
    assert!(!agent_file(&target, "strategy-planner").exists());
}

#[test]
#[ignore = "smoke: needs network"]
fn a_github_repo_that_does_not_exist_is_an_error_and_is_not_saved() {
    let env = Env::new();
    // without a prompt: `git` asks for a username when GitHub answers "not found"
    let added = env
        .command(&["repo", "add", "missing", "gsscoder/cadep-smoke-missing"])
        .env("GIT_TERMINAL_PROMPT", "0")
        .env_remove("GIT_ASKPASS")
        .env_remove("SSH_ASKPASS")
        .output()
        .expect("run cadep");

    assert_eq!(code(&added), 1);
    assert!(stderr(&added).contains("fetch"), "{}", stderr(&added));
    assert_eq!(env.config_json(), serde_json::Value::Null);
}

// terminal

/// Target with the agents `foo` (on) and `baz` (off) of a local source
fn foo_on_baz_off() -> (Env, common::Source, TempDir) {
    let env = Env::new();
    let source = common::Source::new();
    source.commit(
        &[
            ("agents/foo.md", &asset_md("foo")),
            ("agents/baz.md", &asset_md("baz")),
        ],
        &[],
    );
    let target = claude_target();
    let dir = path_str(target.path());
    env.run_ok(&["deploy", &source.url(), dir]);
    env.run_ok(&["set-asset", "agent", dir, "off", "baz"]);
    (env, source, target)
}

#[test]
#[ignore = "smoke: needs a pseudo-terminal"]
fn interactive_set_asset_applies_the_changed_checks() {
    let (env, _source, target) = foo_on_baz_off();
    let dir = path_str(target.path());

    // rows `baz`, `foo`: check `baz`, go down, uncheck `foo`, confirm
    let (code, output) = run_in_terminal(&env, &["set-asset", "agent", dir], Some(" j \r"));

    assert_eq!(code, 0, "{output:?}");
    assert!(is_active(&env, "baz"));
    assert!(!is_active(&env, "foo"));
    assert_eq!(read(agent_file(&target, "baz")), asset_md("baz"));
    assert!(!agent_file(&target, "foo").exists());
    let shown = stdout(&env.run_ok(&["show", dir]));
    assert!(shown.contains("\tbaz\tsource\ton\t"), "{shown}");
    assert!(shown.contains("\tfoo\tsource\toff\t"), "{shown}");
}

#[test]
#[ignore = "smoke: needs a pseudo-terminal"]
fn interactive_set_asset_changes_nothing_on_esc() {
    let (env, _source, target) = foo_on_baz_off();
    let dir = path_str(target.path());
    let config = env.config_json();

    let (code, output) = run_in_terminal(&env, &["set-asset", "agent", dir], Some("\x1b"));

    assert_eq!(code, 0, "{output:?}");
    assert!(output.contains("cancelled"), "{output:?}");
    assert_eq!(env.config_json(), config);
    assert_eq!(read(agent_file(&target, "foo")), asset_md("foo"));
    assert!(!agent_file(&target, "baz").exists());
}

#[cfg(target_os = "linux")]
#[test]
#[ignore = "smoke: needs a pseudo-terminal"]
fn interactive_set_asset_redraws_the_list_with_few_writes() {
    // a write for each cursor move and row makes the list flicker
    const ROWS: usize = 20;
    let env = Env::new();
    let source = common::Source::new();
    let agents: Vec<(String, Vec<u8>)> = (0..ROWS)
        .map(|row| format!("agent-{row:02}"))
        .map(|name| (format!("agents/{name}.md"), asset_md(&name)))
        .collect();
    let files: Vec<(&str, &[u8])> = agents
        .iter()
        .map(|(path, bytes)| (path.as_str(), bytes.as_slice()))
        .collect();
    source.commit(&files, &[]);
    let target = claude_target();
    let dir = path_str(target.path());
    env.run_ok(&["deploy", &source.url(), dir]);

    let mut terminal = start_in_terminal(&env, &["set-asset", "agent", dir]);
    let pid = terminal.child.process_id().expect("process id");
    let last_row = format!("agent-{:02}", ROWS - 1);
    let first_frame = terminal.wait_for(&last_row, 1);
    // all rows in one frame: the list is not paged
    assert!(first_frame.contains("agent-00"), "{first_frame:?}");
    let before = write_calls_when_idle(pid);
    terminal.send("j");
    terminal.wait_for(&last_row, 2);
    let writes = write_calls_when_idle(pid) - before;
    terminal.send("\x1b");
    let (code, output) = terminal.finish();

    assert!(
        (1..=ROWS as u64 / 4).contains(&writes),
        "{writes} writes to redraw {ROWS} rows"
    );
    assert_eq!(code, 0, "{output:?}");
}

#[test]
#[ignore = "smoke: needs a pseudo-terminal"]
fn interactive_set_asset_of_two_coding_agents_is_an_error_without_a_list() {
    // one check per name cannot show two copies with different states
    let env = Env::new();
    let (_source, target) = foo_in_both_folders(&env);
    let dir = path_str(target.path());
    let config = env.config_json();

    for agents in [
        &[][..],
        &["--agent", "claude-code", "--agent", "grok-build"],
    ] {
        let args = [&["set-asset", "skill", dir], agents].concat();
        let (code, output) = run_in_terminal(&env, &args, None);

        assert_eq!(code, 1, "{output:?}");
        assert!(
            output.contains("skill assets are deployed for claude-code, grok-build")
                && output.contains("--agent <id>")
                && !output.contains("esc: cancel"),
            "{output:?}"
        );
        assert_eq!(env.config_json(), config);
        for folder in [".claude", ".grok"] {
            assert!(skill_file(&target, folder, "foo").is_file(), "{folder}");
        }
    }
}

#[test]
#[ignore = "smoke: needs a pseudo-terminal"]
fn interactive_set_asset_with_agent_changes_only_the_copy_of_that_coding_agent() {
    let env = Env::new();
    let (_source, target) = foo_in_both_folders(&env);
    let config = env.config_json();
    let args = [
        "set-asset",
        "skill",
        path_str(target.path()),
        "--agent",
        "grok-build",
    ];

    // the only row is `foo`: uncheck it, confirm
    let (code, output) = run_in_terminal(&env, &args, Some(" \r"));

    assert_eq!(code, 0, "{output:?}");
    assert!(output.contains("skill assets of grok-build"), "{output:?}");
    assert_eq!(
        env.config_json(),
        with_copies_off(&config, "foo", &["grok-build"])
    );
    assert!(!skill_file(&target, ".grok", "foo").exists());
    assert_eq!(
        read(skill_file(&target, ".claude", "foo")),
        skill_md("foo", "")
    );
}

#[test]
#[ignore = "smoke: needs a pseudo-terminal"]
fn asset_rows_have_colors_on_a_terminal() {
    // a pipe gets plain rows, so only a terminal run can show the colors
    let env = Env::new();
    let (_source, _) = deploy_source(&env, "src");
    let target = claude_target();

    let (code, output) = run_in_terminal(&env, &["deploy", "src", path_str(target.path())], None);

    assert_eq!(code, 0, "{output:?}");
    let gold_name = "38;2;255;215;0m";
    assert!(output.contains(gold_name), "{output:?}");
}

#[test]
#[ignore = "smoke: needs a pseudo-terminal"]
fn show_groups_rows_under_coding_agent_headings_on_a_terminal() {
    let env = Env::new();
    let _source = skill_source(&env, "src", &[("foo", "")]);
    let target = target_with(&[".claude", ".grok"]);
    let dir = path_str(target.path());
    let both = ["--agent", "claude-code", "--agent", "grok-build"];
    env.run_ok(&[&["deploy", "src", dir], &both[..]].concat());

    let (code, output) = run_in_terminal(&env, &["show", dir], None);

    assert_eq!(code, 0, "{output:?}");
    let position = |text: &str| {
        output
            .find(text)
            .unwrap_or_else(|| panic!("{text}: {output:?}"))
    };
    // bold: the target header also names the coding agents
    let claude = position("\x1b[1mclaude-code");
    let grok = position("\x1b[1mgrok-build");
    let rows: Vec<usize> = output.match_indices("foo").map(|(at, _)| at).collect();
    assert!(
        matches!(rows[..], [first, second] if claude < first && first < grok && grok < second),
        "{output:?}"
    );
}

#[test]
#[ignore = "smoke: needs a pseudo-terminal"]
fn update_on_a_terminal_accepts_a_mismatch_only_when_the_write_succeeds() {
    let env = Env::new();
    // `zed` saves the config after the failed write of `foo`
    let source = skill_source(&env, "src", &[("foo", ""), ("zed", "")]);
    let target = target_with(&[".grok"]);
    let dir = path_str(target.path());
    env.run_ok(&["deploy", "src", dir]);
    commit_skills(&source, &[("foo", CLAUDE_FIELD), ("zed", "license: a\n")]);
    let update = ["update", dir, "--allow-mismatch"];

    let skill_dir = target.path().join(".grok").join("skills").join("foo");
    let Some(blocked) = block_skill_write(&skill_dir) else {
        eprintln!("skipped: this user ignores folder permissions");
        return;
    };
    let (code, output) = run_in_terminal(&env, &update, None);
    drop(blocked);
    assert_eq!(code, 1, "{output:?}");
    assert!(output.contains("cannot "), "{output:?}");
    assert_eq!(first_records(&env)[0].get("mismatch"), None);

    let (code, output) = run_in_terminal(&env, &update, None);
    assert_eq!(code, 0, "{output:?}");
    assert!(output.contains("does not accept all fields"), "{output:?}");
    assert_eq!(first_records(&env)[0]["mismatch"], true);
}

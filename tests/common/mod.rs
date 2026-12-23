//! Local git source repos for tests: a non-bare work repo in a temp dir; `url()` is its `file://` URL
//! (a git source), `path()` its plain path (a folder source)

use std::fs;
use std::path::PathBuf;
use std::process::Command;

use tempfile::TempDir;

/// Hides the git configuration of the user and the system from `command` and from the git
/// processes that it starts, so that a test does not depend on the machine. Removes the repository
/// variables that a git hook sets, so that a test cannot change the repository of the caller
pub fn isolate_git(command: &mut Command) -> &mut Command {
    command
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("XDG_CONFIG_HOME", "/dev/null")
        .env_remove("GIT_DIR")
        .env_remove("GIT_WORK_TREE")
        .env_remove("GIT_COMMON_DIR")
        .env_remove("GIT_OBJECT_DIRECTORY")
        .env_remove("GIT_INDEX_FILE")
}

pub struct Source {
    /// Owns the temp dir: the repo is deleted when the source is dropped
    _root: TempDir,
    repo: PathBuf,
}

impl Source {
    /// Empty repo at `<temp dir>/source`
    pub fn new() -> Self {
        Self::named("source")
    }

    /// Empty repo at `<temp dir>/<name>`: `cadep` derives an alias from the last part of a URL,
    /// so `name` gives the alias; local config keeps committed bytes and modes exactly as the
    /// test gives them
    pub fn named(name: &str) -> Self {
        let root = TempDir::new().expect("create source temp dir");
        let repo = root.path().join(name);
        fs::create_dir(&repo).expect("create source dir");
        let source = Self { _root: root, repo };
        source.git(&["init", "-q"]);
        for (key, value) in [
            ("user.name", "cadep test"),
            ("user.email", "test@cadep.invalid"),
            ("core.autocrlf", "false"),
            ("core.fileMode", "false"),
            ("commit.gpgsign", "false"),
        ] {
            source.git(&["config", key, value]);
        }
        source
    }

    /// `file://` URL of the repo, so that cadep treats it as a git source: `file:///C:/x/source`
    /// on Windows, `file:///tmp/x/source` on Unix
    pub fn url(&self) -> String {
        let path = self.path().replace('\\', "/");
        format!(
            "file://{}{path}",
            if path.starts_with('/') { "" } else { "/" }
        )
    }

    /// Plain directory path of the repo; cadep treats it as a folder source
    pub fn path(&self) -> String {
        self.repo.to_string_lossy().into_owned()
    }

    /// Writes `files` (path, bytes), deletes `removed`, commits all changes, returns the full SHA
    pub fn commit(&self, files: &[(&str, &[u8])], removed: &[&str]) -> String {
        for (path, bytes) in files {
            let file = self.repo.join(path);
            if let Some(parent) = file.parent() {
                fs::create_dir_all(parent).expect("create source dir");
            }
            fs::write(&file, bytes).expect("write source file");
        }
        for path in removed {
            fs::remove_file(self.repo.join(path)).expect("remove source file");
        }
        self.git(&["add", "-A"]);
        self.git(&["commit", "-q", "-m", "fixture"]);
        self.git(&["rev-parse", "HEAD"]).trim().to_owned()
    }

    /// Runs git in the work repo (branches, mode changes) and returns stdout
    pub fn git(&self, args: &[&str]) -> String {
        let mut command = Command::new("git");
        let output = isolate_git(&mut command)
            .arg("-C")
            .arg(&self.repo)
            .args(args)
            .output()
            .expect("run git");
        assert!(
            output.status.success(),
            "git {} failed: {}",
            args.join(" "),
            String::from_utf8_lossy(&output.stderr)
        );
        String::from_utf8_lossy(&output.stdout).into_owned()
    }
}

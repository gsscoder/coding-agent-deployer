//! Local git source repos for tests: a non-bare work repo in a temp dir; its path is the source URL

use std::fs;
use std::process::Command;

use tempfile::TempDir;

/// Hides the git configuration of the user and the system from `command` and from the git
/// processes that it starts, so that a test does not depend on the machine
pub fn isolate_git(command: &mut Command) -> &mut Command {
    command
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("XDG_CONFIG_HOME", "/dev/null")
}

pub struct Source {
    dir: TempDir,
}

impl Source {
    /// Empty repo; local config keeps committed bytes and modes exactly as the test gives them
    pub fn new() -> Self {
        let source = Self {
            dir: TempDir::new().expect("create source temp dir"),
        };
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

    pub fn url(&self) -> String {
        self.dir.path().to_string_lossy().into_owned()
    }

    /// Writes `files` (path, bytes), deletes `removed`, commits all changes, returns the full SHA
    pub fn commit(&self, files: &[(&str, &[u8])], removed: &[&str]) -> String {
        for (path, bytes) in files {
            let file = self.dir.path().join(path);
            if let Some(parent) = file.parent() {
                fs::create_dir_all(parent).expect("create source dir");
            }
            fs::write(&file, bytes).expect("write source file");
        }
        for path in removed {
            fs::remove_file(self.dir.path().join(path)).expect("remove source file");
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
            .arg(self.dir.path())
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

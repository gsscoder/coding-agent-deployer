use std::collections::BTreeSet;
use std::fmt::Display;
use std::process::ExitCode;

use crate::agents::PROFILES;

/// Counters, problems, and file changes of one target command run
#[derive(Default)]
pub struct Report {
    written: usize,
    deleted: usize,
    updated: usize,
    skipped: usize,
    errors: usize,
    warnings: usize,
    /// Ids of the coding agents whose files changed
    changed: BTreeSet<String>,
}

impl Report {
    /// Counts a record whose files were written in the folder of coding agent `id`
    pub fn written(&mut self, id: &str) {
        self.written += 1;
        self.changed.insert(id.to_owned());
    }

    /// Counts a record whose files were deleted in the folder of coding agent `id`
    pub fn deleted(&mut self, id: &str) {
        self.deleted += 1;
        self.changed.insert(id.to_owned());
    }

    /// Counts a record changed in the config only
    pub fn updated(&mut self) {
        self.updated += 1;
    }

    /// Counts a record left as it was
    pub fn skipped(&mut self) {
        self.skipped += 1;
    }

    /// Prints `error: <subject>: <reason>` on stderr and counts it
    pub fn error(&mut self, subject: &str, reason: impl Display) {
        eprintln!("{}", error_line(format!("{subject}: {reason:#}")));
        self.errors += 1;
    }

    /// Prints `warning: <subject>: <reason>` on stderr and counts it
    pub fn warning(&mut self, subject: &str, reason: impl Display) {
        eprintln!("{}", warning_line(format!("{subject}: {reason:#}")));
        self.warnings += 1;
    }

    /// Prints `error: <reason>` for an error that stops the command, and counts it
    pub fn stopped(&mut self, reason: impl Display) {
        eprintln!("{}", error_line(format!("{reason:#}")));
        self.errors += 1;
    }

    /// Prints the reload hint of each coding agent with changed files, then the summary line,
    /// which ends each target command; exit code 1 when an error was counted
    pub fn finish(self) -> ExitCode {
        for profile in PROFILES
            .iter()
            .filter(|profile| self.changed.contains(profile.id))
        {
            eprintln!("{}", profile.reload_hint);
        }
        eprintln!(
            "\ndone: {} written, {} deleted, {} updated, {} skipped, {}, {}",
            self.written,
            self.deleted,
            self.updated,
            self.skipped,
            count("errors", self.errors, RED),
            count("warnings", self.warnings, YELLOW)
        );
        if self.errors > 0 {
            ExitCode::FAILURE
        } else {
            ExitCode::SUCCESS
        }
    }
}

const RED: &str = "31";
const YELLOW: &str = "33";

/// `error: <message>` line on stderr: the label in red, the message in bold
pub fn error_line(message: impl Display) -> String {
    format!(
        "{} {}",
        paint(RED, "error:"),
        paint("1", &message.to_string())
    )
}

/// `warning: <message>` line on stderr: the label in yellow, the message in bold
fn warning_line(message: impl Display) -> String {
    format!(
        "{} {}",
        paint(YELLOW, "warning:"),
        paint("1", &message.to_string())
    )
}

/// `<label>: <n>`, in `color` when `n` > 0
fn count(label: &str, n: usize, color: &str) -> String {
    let text = format!("{label}: {n}");
    if n > 0 { paint(color, &text) } else { text }
}

/// `text` in the ANSI `color` when `console` enables colors on stderr (terminal, `NO_COLOR`, `CLICOLOR`)
fn paint(color: &str, text: &str) -> String {
    if dialoguer::console::colors_enabled_stderr() {
        format!("\x1b[{color}m{text}\x1b[0m")
    } else {
        text.to_owned()
    }
}

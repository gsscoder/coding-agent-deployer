use std::collections::{BTreeMap, BTreeSet};
use std::ffi::OsString;
use std::fmt::Display;
use std::fs;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use anyhow::{Context, Result, anyhow, bail};

use crate::agents::{PROFILES, Profile};
use crate::git;
use crate::state::{self, Asset, Config, Kind, Record, RepoEntry, Target, printable, short};

/// The target directory of one target command
pub struct TargetDir {
    /// Canonical path; absolute path for a target that no longer exists
    pub root: PathBuf,
    /// Stored form of `root` (`targets[].path`)
    pub key: String,
    /// Profiles whose coding agent folder exists in `root`
    pub coding_agents: Vec<&'static Profile>,
}

impl TargetDir {
    /// Existing directory other than the home directory
    pub fn resolve(target: &Path) -> Result<Self> {
        let root = fs::canonicalize(target)
            .with_context(|| format!("cannot resolve target {}", target.display()))?;
        if !root.is_dir() {
            bail!("target {} is not a directory", target.display());
        }
        let key = state::target_key(&root)?;
        // a home directory that does not resolve cannot equal an existing target
        if fs::canonicalize(state::home_dir()?).is_ok_and(|home| home == root) {
            bail!(
                "target {key} is the home directory, which holds the user-level coding agent folders"
            );
        }
        let coding_agents = PROFILES
            .iter()
            .filter(|profile| root.join(profile.folder).is_dir())
            .collect();
        Ok(Self {
            root,
            key,
            coding_agents,
        })
    }

    /// Target directory that no longer exists (`undeploy` only): absolute path, no coding agents
    pub fn absent(target: &Path) -> Result<Self> {
        // ponytail: links and short names are not resolved (spec ceiling), so the user types the
        // regular full path; canonicalize the longest existing ancestor if that is not enough
        let root: PathBuf = std::path::absolute(target)
            .with_context(|| format!("cannot resolve target {}", target.display()))?
            // drops a trailing separator, which no stored key has; a root path keeps its own
            .components()
            .collect();
        Ok(Self {
            key: state::target_key(&root)?,
            root,
            coding_agents: Vec::new(),
        })
    }

    /// Prints the header, then runs `body`, the rest of a target command; an error that stops
    /// `body` is printed as `error: <reason>` and counted; the summary line ends the command
    pub fn run(&self, body: impl FnOnce(&mut Report) -> Result<()>) -> ExitCode {
        self.print_header();
        let mut report = Report::default();
        if let Err(e) = body(&mut report) {
            eprintln!("{}", error_line(format!("{e:#}")));
            report.errors += 1;
        }
        report.finish()
    }

    /// `cadep · <target> · coding agents: <ids or none>` on stderr
    fn print_header(&self) {
        let ids: Vec<&str> = self
            .coding_agents
            .iter()
            .map(|profile| profile.id)
            .collect();
        let ids = if ids.is_empty() {
            "none".to_owned()
        } else {
            ids.join(", ")
        };
        eprintln!("cadep · {} · coding agents: {ids}", self.key);
    }

    /// True when the coding agent folder of coding agent `id` exists in this target
    pub fn has_coding_agent(&self, id: &str) -> bool {
        self.coding_agents.iter().any(|profile| profile.id == id)
    }

    /// Index of this target in `config.targets`; keys compare case-insensitively on Windows
    pub fn position_in(&self, config: &Config) -> Option<usize> {
        config.targets.iter().position(|entry| {
            if cfg!(windows) {
                entry.path.to_lowercase() == self.key.to_lowercase()
            } else {
                entry.path == self.key
            }
        })
    }

    /// Records of this target in `config`; empty when the target has no entry
    pub fn records<'a>(&self, config: &'a Config) -> &'a [Record] {
        self.position_in(config)
            .map_or(&[], |index| &config.targets[index].records)
    }

    /// Records of this target in `config`; adds the target entry when absent
    pub fn records_mut<'a>(&self, config: &'a mut Config) -> &'a mut Vec<Record> {
        &mut self.entry_mut(config).records
    }

    /// Entry of this target in `config`; added when absent
    pub fn entry_mut<'a>(&self, config: &'a mut Config) -> &'a mut Target {
        let index = self.position_in(config).unwrap_or_else(|| {
            config.targets.push(Target {
                path: self.key.clone(),
                records: Vec::new(),
                picks: BTreeMap::new(),
            });
            config.targets.len() - 1
        });
        &mut config.targets[index]
    }

    /// Location of `record` in this target, from its coding agent profile, kind, and name:
    /// the agent file or the skill directory
    pub fn location(&self, record: &Record) -> Result<PathBuf> {
        let profile = profile(&record.coding_agent)?;
        let folder = self.root.join(profile.folder);
        Ok(match record.kind {
            Kind::Agent => {
                let dir = profile
                    .agent_dir
                    .with_context(|| format!("no agents in {}", profile.id))?;
                folder.join(dir).join(format!("{}.md", record.name))
            }
            Kind::Skill => folder.join(profile.skill_dir).join(&record.name),
        })
    }

    /// Change detection against the files of `record` at its pinned commit; its alias must be
    /// registered in `config`; inactive records get no flags and no source access
    pub fn inspect(&self, config: &Config, record: &Record) -> Result<FileState> {
        let url = &source(config, &record.alias)?.url;
        if !record.active {
            return Ok(FileState::default());
        }
        detect(&self.location(record)?, &read_asset(record, url)?).map_err(escaped)
    }

    /// Changed-file conflict: error when active `record` is changed, unless `force`; the source
    /// of its alias (from `config`) is needed only for that check
    pub fn check_unchanged(&self, config: &Config, record: &Record, force: bool) -> Result<()> {
        if force || !record.active {
            return Ok(());
        }
        if self.inspect(config, record)?.changed {
            bail!(self.changed_conflict(record)?);
        }
        Ok(())
    }

    /// Message of the changed-file conflict of `record`
    pub fn changed_conflict(&self, record: &Record) -> Result<String> {
        Ok(format!(
            "changed file conflict: {} differs from commit {}\n  --force discards the changes",
            self.relative(&self.location(record)?).display(),
            short(&record.commit)
        ))
    }

    /// Untracked file conflict: error when a file exists at the location of `record`, unless
    /// `force`
    pub fn check_untracked(&self, record: &Record, force: bool) -> Result<()> {
        let location = self.location(record)?;
        if !force && location.symlink_metadata().is_ok() {
            bail!(
                "untracked file conflict: {} exists\n  --force overwrites it",
                self.relative(&location).display()
            );
        }
        Ok(())
    }

    /// `path` relative to the target root, for messages: the root is in the header, and on
    /// Windows its canonical form has the verbatim prefix `\\?\`
    fn relative<'a>(&self, path: &'a Path) -> &'a Path {
        path.strip_prefix(&self.root).unwrap_or(path)
    }

    /// Error of a command that needs a coding agent folder absent from this target
    pub fn missing_folder_error(&self) -> anyhow::Error {
        anyhow!("no coding agent folder in {}", self.key)
    }

    /// Writes the files of `record` at its pinned commit, replacing the files at its location;
    /// `url`: source of its alias; fails when the coding agent folder is absent
    pub fn materialize(&self, record: &Record, url: &str) -> Result<()> {
        let folder = self
            .coding_agent_folder(record)?
            .ok_or_else(|| self.missing_folder_error())?;
        let files = read_asset(record, url)?;
        write_asset(&folder, &self.location(record)?, &files).map_err(escaped)
    }

    /// Deletes the files of `record`; true when there were files to delete; absent files (or
    /// coding agent folder) are not an error
    pub fn dematerialize(&self, record: &Record) -> Result<bool> {
        match self.coding_agent_folder(record)? {
            Some(folder) => remove_path(&folder, &self.location(record)?),
            None => Ok(false),
        }
    }

    /// Canonical coding agent folder of the record coding agent; `None` when absent
    fn coding_agent_folder(&self, record: &Record) -> Result<Option<PathBuf>> {
        let folder = self.root.join(profile(&record.coding_agent)?.folder);
        if !folder.is_dir() {
            return Ok(None);
        }
        let canonical = fs::canonicalize(&folder)
            .with_context(|| format!("cannot resolve {}", folder.display()))?;
        Ok(Some(canonical))
    }
}

/// `error` on one line with its control characters escaped, for errors that name source file paths
fn escaped(error: anyhow::Error) -> anyhow::Error {
    anyhow!("{}", printable(&format!("{error:#}")))
}

/// Change detection result of one record
#[derive(Default, Debug, PartialEq)]
pub struct FileState {
    pub changed: bool,
    pub missing: bool,
}

impl FileState {
    /// `changed`, `missing`, comma-joined; empty when none
    pub fn flags(&self) -> String {
        [("changed", self.changed), ("missing", self.missing)]
            .into_iter()
            .filter_map(|(flag, set)| set.then_some(flag))
            .collect::<Vec<_>>()
            .join(",")
    }
}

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

    /// Prints the reload hint of each coding agent with changed files, then the summary line,
    /// which ends each target command; exit code 1 when an error was counted
    fn finish(self) -> ExitCode {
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

/// Registered source `alias`
pub fn source<'a>(config: &'a Config, alias: &str) -> Result<&'a RepoEntry> {
    config
        .repos
        .iter()
        .find(|repo| repo.alias == alias)
        .with_context(|| format!("unknown alias {alias}"))
}

/// Subject of per-record messages: `<coding agent> <kind> <name>`
pub fn subject(record: &Record) -> String {
    format!("{} {} {}", record.coding_agent, record.kind, record.name)
}

/// Spec "Pattern": matches the whole name; `*` = any characters, including none, `?` = exactly
/// one character; the pattern is lowercased first
pub fn matches_pattern(pattern: &str, name: &str) -> bool {
    let pattern: Vec<char> = pattern.to_lowercase().chars().collect();
    let name: Vec<char> = name.chars().collect();
    glob(&pattern, &name)
}

/// Spec "Pattern" of `deploy`: `[<kind>:][<folder>/...]<name>`, case-insensitive; all text before
/// the first `:` is the kind, an unknown kind matches nothing. The folders match the end of the
/// parent path of the asset: a `**` folder matches zero or more folders, a last segment `**`
/// matches every asset at any depth; an empty segment matches nothing
pub fn matches_asset(pattern: &str, asset: &Asset) -> bool {
    let pattern = match pattern.split_once(':') {
        Some((prefix, rest)) => {
            if !<Kind as clap::ValueEnum>::from_str(prefix, true)
                .is_ok_and(|kind| kind == asset.kind)
            {
                return false;
            }
            rest
        }
        None => pattern,
    };
    // the last part of the path is the skill root or the agent file: the asset name replaces it
    let path = asset.path.to_lowercase();
    let mut parts: Vec<&str> = path.split('/').collect();
    parts.pop();
    // valid names are lowercase; an invalid name keeps the case of the source
    let name = asset.name.to_lowercase();
    parts.push(&name);
    // the leading `**` anchors the pattern at the end of the path
    let mut segments: Vec<&str> = std::iter::once("**").chain(pattern.split('/')).collect();
    // a last `**` stands for folders, so a name must follow
    if segments.ends_with(&["**"]) {
        segments.push("*");
    }
    matches_segments(&segments, &parts)
}

/// `**` matches zero or more parts, each other segment one part
fn matches_segments(segments: &[&str], parts: &[&str]) -> bool {
    match segments.split_first() {
        None => parts.is_empty(),
        Some((&"**", rest)) => (0..=parts.len()).any(|skip| matches_segments(rest, &parts[skip..])),
        Some((segment, rest)) => parts.split_first().is_some_and(|(part, tail)| {
            matches_pattern(segment, part) && matches_segments(rest, tail)
        }),
    }
}

// ponytail: backtracking is exponential in the count of `*`; fine for names of at most 64
// characters and hand-typed patterns; switch to a two-pointer wildcard match if it ever matters
fn glob(pattern: &[char], name: &[char]) -> bool {
    match pattern.split_first() {
        None => name.is_empty(),
        Some(('*', rest)) => (0..=name.len()).any(|skip| glob(rest, &name[skip..])),
        Some(('?', rest)) => name.split_first().is_some_and(|(_, tail)| glob(rest, tail)),
        Some((c, rest)) => name
            .split_first()
            .is_some_and(|(first, tail)| first == c && glob(rest, tail)),
    }
}

fn profile(id: &str) -> Result<&'static Profile> {
    PROFILES
        .iter()
        .find(|profile| profile.id == id)
        .with_context(|| format!("unknown coding agent {id}"))
}

/// One file of an asset at a commit
struct Blob {
    /// Blob mode `100755`
    executable: bool,
    bytes: Vec<u8>,
}

/// Files of an asset at a commit
enum AssetFiles {
    Agent(Blob),
    /// Keyed by path relative to the skill root, `/`-separated
    Skill(BTreeMap<String, Blob>),
}

/// Reads the files of `record` at its commit from the source cache; creates the cache and
/// fetches the commit when absent
fn read_asset(record: &Record, url: &str) -> Result<AssetFiles> {
    let cache = state::source_cache_path(url)?;
    git::ensure_cache(&cache)?;
    git::ensure_commit(&cache, url, &record.commit)?;
    let read = |mode: &str, path: &str| -> Result<Blob> {
        Ok(Blob {
            executable: mode == "100755",
            bytes: git::read_blob(&cache, &record.commit, path)?,
        })
    };
    let not_found = || {
        anyhow!(
            "{} not found at commit {}",
            printable(&record.path),
            short(&record.commit)
        )
    };
    // ponytail: one `ls-tree` per record, and `update` reads each active record twice (change
    // check at the old commit, write at the new one); list the tree once per alias commit if it
    // is slow
    let tree = git::list_tree(&cache, &record.commit)?;
    match record.kind {
        Kind::Agent => {
            let (mode, path) = tree
                .files
                .iter()
                .find(|(_, path)| *path == record.path)
                .ok_or_else(not_found)?;
            Ok(AssetFiles::Agent(read(mode, path)?))
        }
        Kind::Skill => {
            let root = format!("{}/", record.path);
            let mut files = BTreeMap::new();
            for (mode, path) in &tree.files {
                if let Some(relative) = path.strip_prefix(&root) {
                    files.insert(relative.to_owned(), read(mode, path)?);
                }
            }
            if files.is_empty() {
                return Err(not_found());
            }
            Ok(AssetFiles::Skill(files))
        }
    }
}

/// Spec "Change Detection" for the files at `location` (agent file or skill directory)
fn detect(location: &Path, files: &AssetFiles) -> Result<FileState> {
    let mut state = FileState::default();
    match files {
        AssetFiles::Agent(blob) => compare(location, blob, &mut state)?,
        AssetFiles::Skill(files) => {
            // a file in place of the folder is user data, not a missing skill
            if location.is_file() {
                state.changed = true;
                return Ok(state);
            }
            for (relative, blob) in files {
                compare(&join_relative(location, relative), blob, &mut state)?;
            }
            if location.is_dir() && has_extra_file(location, "", files)? {
                state.changed = true;
            }
        }
    }
    Ok(state)
}

fn compare(path: &Path, blob: &Blob, state: &mut FileState) -> Result<()> {
    match fs::read(path) {
        Ok(bytes) => state.changed |= bytes != blob.bytes,
        Err(e) if e.kind() == ErrorKind::NotFound => state.missing = true,
        // a directory in place of the file, or a file in place of one of its directories
        Err(e) if e.kind() == ErrorKind::NotADirectory || path.is_dir() => state.changed = true,
        Err(e) => return Err(e).with_context(|| format!("cannot read {}", path.display())),
    }
    Ok(())
}

/// True when `dir` holds a file whose skill-relative path (`prefix` + name) is not in `files`
fn has_extra_file(dir: &Path, prefix: &str, files: &BTreeMap<String, Blob>) -> Result<bool> {
    let entries = fs::read_dir(dir).with_context(|| format!("cannot read {}", dir.display()))?;
    for entry in entries {
        let entry = entry.with_context(|| format!("cannot read {}", dir.display()))?;
        let file_name = entry.file_name();
        // a non-UTF-8 name cannot be a source file
        let Some(name) = file_name.to_str() else {
            return Ok(true);
        };
        let relative = format!("{prefix}{name}");
        let extra = if entry.file_type()?.is_dir() {
            has_extra_file(&entry.path(), &format!("{relative}/"), files)?
        } else {
            !files.contains_key(&relative)
        };
        if extra {
            return Ok(true);
        }
    }
    Ok(false)
}

/// Joins a `/`-separated relative path component by component (Windows verbatim paths do
/// not accept `/` as a separator)
fn join_relative(dir: &Path, relative: &str) -> PathBuf {
    let mut path = dir.to_path_buf();
    path.extend(relative.split('/'));
    path
}

/// Spec "Writes": agent = temp file next to `location`, then rename; skill = full tree in
/// `.<name>.cadep-tmp` next to `location`, then swap it in. A failed write removes the temp
fn write_asset(folder: &Path, location: &Path, files: &AssetFiles) -> Result<()> {
    let (Some(dir), Some(name)) = (location.parent(), location.file_name()) else {
        bail!("invalid asset location {}", location.display());
    };
    let sibling = |suffix: &str| {
        let mut sibling_name = OsString::from(".");
        sibling_name.push(name);
        sibling_name.push(suffix);
        dir.join(sibling_name)
    };
    let temp = sibling(".cadep-tmp");
    let staged = match files {
        AssetFiles::Agent(blob) => write_file(folder, &temp, blob),
        AssetFiles::Skill(files) => {
            // left over by an interrupted run
            remove_path(folder, &temp)?;
            files.iter().try_for_each(|(relative, blob)| {
                write_file(folder, &join_relative(&temp, relative), blob)
            })
        }
    };
    let written =
        staged.and_then(|()| move_into_place(folder, &temp, location, &sibling(".cadep-old")));
    if written.is_err() {
        // best effort: the write error is the one to report
        let _ = remove_path(folder, &temp);
    }
    written
}

/// Renames `temp` to `location`. A file replaces a file in one rename; any other old entry moves
/// to `aside` first and is deleted last, so a failed rename leaves it at `location`
fn move_into_place(folder: &Path, temp: &Path, location: &Path, aside: &Path) -> Result<()> {
    check_entry_inside(folder, location)?;
    // left over by an interrupted run
    remove_path(folder, aside)?;
    let rename = || {
        fs::rename(temp, location).with_context(|| format!("cannot replace {}", location.display()))
    };
    match fs::symlink_metadata(location) {
        Ok(old) if old.is_dir() || temp.is_dir() => {}
        _ => return rename(),
    }
    fs::rename(location, aside)
        .with_context(|| format!("cannot replace {}", location.display()))?;
    if let Err(e) = rename() {
        // best effort: the rename error is the one to report
        let _ = fs::rename(aside, location);
        return Err(e);
    }
    // the new files are in place: a leftover is removed by the next write
    let _ = remove_path(folder, aside);
    Ok(())
}

/// Writes `blob` at `path`, creating missing parent directories
fn write_file(folder: &Path, path: &Path, blob: &Blob) -> Result<()> {
    if let Some(dir) = path.parent() {
        create_dir(folder, dir)?;
    }
    check_inside(folder, path)?;
    fs::write(path, &blob.bytes).with_context(|| format!("cannot write {}", path.display()))?;
    if blob.executable {
        set_executable(path)?;
    }
    Ok(())
}

/// Creates `dir` and its missing parents; the coding agent folder exists, so it is never created
fn create_dir(folder: &Path, dir: &Path) -> Result<()> {
    if dir.is_dir() {
        return Ok(());
    }
    if let Some(parent) = dir.parent() {
        create_dir(folder, parent)?;
    }
    check_inside(folder, dir)?;
    fs::create_dir(dir).with_context(|| format!("cannot create {}", dir.display()))
}

/// Deletes the file or directory at `path`; true when it existed; an absent path is not an error
fn remove_path(folder: &Path, path: &Path) -> Result<bool> {
    let metadata = match fs::symlink_metadata(path) {
        Ok(metadata) => metadata,
        Err(e) if e.kind() == ErrorKind::NotFound => return Ok(false),
        Err(e) => return Err(e).with_context(|| format!("cannot read {}", path.display())),
    };
    check_entry_inside(folder, path)?;
    if metadata.is_dir() {
        fs::remove_dir_all(path)
    } else {
        fs::remove_file(path)
    }
    .with_context(|| format!("cannot delete {}", path.display()))?;
    Ok(true)
}

/// Path Safety guard before each write or delete: `path`, with links and `..` resolved, must be
/// inside the canonical coding agent `folder`, and not the folder itself
fn check_inside(folder: &Path, path: &Path) -> Result<()> {
    let resolved = match fs::canonicalize(path) {
        Ok(resolved) => resolved,
        // a path to create: resolve its parent; a dangling link is not a path to create
        Err(e) if e.kind() == ErrorKind::NotFound && fs::symlink_metadata(path).is_err() => {
            let (Some(dir), Some(name)) = (path.parent(), path.file_name()) else {
                bail!("path safety: cannot resolve {}", path.display());
            };
            fs::canonicalize(dir)
                .with_context(|| format!("cannot resolve {}", dir.display()))?
                .join(name)
        }
        Err(e) => return Err(e).with_context(|| format!("cannot resolve {}", path.display())),
    };
    if resolved == folder || !resolved.starts_with(folder) {
        bail!(
            "path safety: {} is outside {}",
            path.display(),
            folder.display()
        );
    }
    Ok(())
}

/// Path Safety guard before the entry at `path` is deleted or renamed over: neither follows a
/// dangling link, which has no target to resolve, so only its parent is checked; a write still
/// uses `check_inside`, because it follows a dangling link
fn check_entry_inside(folder: &Path, path: &Path) -> Result<()> {
    match path.parent() {
        Some(dir) if is_dangling_link(path) => check_inside(folder, dir),
        _ => check_inside(folder, path),
    }
}

fn is_dangling_link(path: &Path) -> bool {
    fs::symlink_metadata(path).is_ok_and(|metadata| metadata.is_symlink()) && !path.exists()
}

#[cfg(unix)]
fn set_executable(path: &Path) -> Result<()> {
    use std::os::unix::fs::PermissionsExt;
    fs::set_permissions(path, fs::Permissions::from_mode(0o755))
        .with_context(|| format!("cannot set permissions of {}", path.display()))
}

/// Other platforms: default permissions
#[cfg(not(unix))]
fn set_executable(_path: &Path) -> Result<()> {
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn blob(bytes: &[u8]) -> Blob {
        Blob {
            executable: false,
            bytes: bytes.to_vec(),
        }
    }

    /// Skill with `files` (path, bytes)
    fn skill_files(files: &[(&str, &[u8])]) -> AssetFiles {
        AssetFiles::Skill(
            files
                .iter()
                .map(|(path, bytes)| ((*path).to_owned(), blob(bytes)))
                .collect(),
        )
    }

    fn assert_path_safety(error: anyhow::Error) {
        assert!(error.to_string().contains("path safety"), "{error}");
    }

    /// Temp target with a `.claude` folder; returns the dir guard and the canonical folder
    fn folder() -> (tempfile::TempDir, PathBuf) {
        let dir = tempfile::tempdir().expect("temp dir");
        fs::create_dir(dir.path().join(".claude")).expect("create .claude");
        let folder = fs::canonicalize(dir.path().join(".claude")).expect("canonical folder");
        (dir, folder)
    }

    #[test]
    fn pattern_matches_the_whole_name() {
        for (pattern, name, expected) in [
            ("*", "", true),
            ("task*", "task", true),
            ("task*", "task-builder", true),
            ("*-builder", "task-builder", true),
            ("t?sk", "task", true),
            ("t?sk", "tsk", false),
            ("t?sk", "taask", false),
            ("TASK-*", "task-builder", true),
            ("task", "task-builder", false),
            ("builder", "task-builder", false),
            ("ask", "task", false),
        ] {
            assert_eq!(matches_pattern(pattern, name), expected, "{pattern} {name}");
        }
    }

    fn asset(kind: Kind, name: &str, path: &str) -> Asset {
        Asset {
            kind,
            name: name.to_owned(),
            path: path.to_owned(),
            tags: Vec::new(),
            invalid: None,
        }
    }

    #[test]
    fn pattern_with_a_kind_matches_only_that_kind() {
        for (pattern, kind, name, expected) in [
            ("agent:*", Kind::Agent, "review", true),
            ("agent:*", Kind::Skill, "review", false),
            ("SKILL:re*", Kind::Skill, "review", true),
            ("review", Kind::Agent, "review", true),
            ("review", Kind::Skill, "review", true),
            ("agents:*", Kind::Agent, "review", false),
            ("agent:task-*", Kind::Agent, "task-builder", true),
        ] {
            assert_eq!(
                matches_asset(pattern, &asset(kind, name, name)),
                expected,
                "{pattern} {kind} {name}"
            );
        }
    }

    #[test]
    fn pattern_with_folders_matches_the_end_of_the_parent_path() {
        let direct = asset(Kind::Agent, "x", "agents/implement/x.md");
        let nested = asset(Kind::Agent, "y", "agents/implement/specialists/y.md");
        let skill = asset(Kind::Skill, "s", "skills/implement/s");
        let root = asset(Kind::Skill, "r", "");
        let top = asset(Kind::Skill, "t", "t");
        let capitals = asset(Kind::Agent, "Big", "Agents/Implement/big.md");
        for (pattern, asset, expected) in [
            ("implement/*", &direct, true),
            ("implement/*", &nested, false),
            ("implement/**", &direct, true),
            ("implement/**", &nested, true),
            ("specialists/*", &direct, false),
            ("specialists/*", &nested, true),
            ("implement/x", &direct, true),
            ("implement/y", &direct, false),
            ("agents/**/y", &nested, true),
            ("agents/**/x", &direct, true),
            ("agents/**", &nested, true),
            ("**/*", &root, true),
            ("**", &root, true),
            ("agents/implement/*", &direct, true),
            ("skills/implement/*", &skill, true),
            ("skills/implement/*", &direct, false),
            ("imp*/?", &direct, true),
            ("agents/*", &nested, false),
            ("plement/*", &direct, false),
            ("IMPLEMENT/X", &direct, true),
            ("implement/big", &capitals, true),
            ("skills/*", &root, false),
            ("skills/*", &top, false),
            ("implement/", &direct, false),
            ("/x", &direct, false),
            ("/*", &root, false),
            ("agents//x", &direct, false),
            ("implement//**", &direct, false),
            ("implement/**/", &direct, false),
            ("implement/**/x", &direct, true),
            ("**", &nested, true),
            ("**/**", &direct, true),
            ("implement/**/**", &direct, true),
            ("agents/implement/specialists/y/*", &nested, false),
            ("root/agents/implement/*", &direct, false),
            ("agents/implement/x/extra", &direct, false),
            ("agent:implement/*", &direct, true),
            ("skill:implement/*", &direct, false),
            ("skill:implement/*", &skill, true),
        ] {
            assert_eq!(
                matches_asset(pattern, asset),
                expected,
                "{pattern} {}",
                asset.path
            );
        }
    }

    #[test]
    fn guard_rejects_paths_outside_the_coding_agent_folder() {
        let (dir, folder) = folder();
        let root = folder.parent().expect("target root").to_path_buf();
        assert!(check_inside(&folder, &folder.join("agents")).is_ok());
        assert!(check_inside(&folder, &folder).is_err());
        assert!(check_inside(&folder, &root.join("other.md")).is_err());
        assert!(check_inside(&folder, &folder.join("..").join("x.md")).is_err());
        let error = write_file(&folder, &root.join("x").join("y.md"), &blob(b"x"))
            .expect_err("write outside");
        assert_path_safety(error);
        assert!(!dir.path().join("x").exists());
    }

    #[cfg(unix)]
    #[test]
    fn guard_rejects_a_linked_skills_dir_that_points_outside_the_coding_agent_folder() {
        let (_dir, folder) = folder();
        let outside = tempfile::tempdir().expect("outside dir");
        let outside_skill = outside.path().join("s");
        fs::create_dir(&outside_skill).expect("create outside skill");
        std::os::unix::fs::symlink(outside.path(), folder.join("skills")).expect("link skills");
        let location = folder.join("skills").join("s");
        let files = skill_files(&[("SKILL.md", b"skill")]);

        let error = write_asset(&folder, &location, &files).expect_err("write through the link");
        assert_path_safety(error);
        let error = remove_path(&folder, &location).expect_err("delete through the link");
        assert_path_safety(error);
        let count = |dir: &Path| fs::read_dir(dir).expect("read outside dir").count();
        assert_eq!(count(outside.path()), 1);
        assert_eq!(count(&outside_skill), 0);
    }

    #[cfg(unix)]
    #[test]
    fn write_never_follows_a_dangling_link_at_a_temp_path() {
        let (dir, folder) = folder();
        let agents = folder.join("agents");
        fs::create_dir(&agents).expect("create agents dir");
        let outside = dir.path().join("outside.md");
        std::os::unix::fs::symlink(&outside, agents.join(".a.md.cadep-tmp")).expect("link temp");
        let files = AssetFiles::Agent(blob(b"agent"));

        assert!(write_asset(&folder, &agents.join("a.md"), &files).is_err());
        assert!(!outside.exists());
    }

    #[test]
    fn write_replaces_stale_temps_left_by_an_interrupted_run() {
        let (_dir, folder) = folder();
        let skills = folder.join("skills");
        let stale_skill = skills.join(".s.cadep-tmp");
        fs::create_dir_all(&stale_skill).expect("create stale skill temp");
        fs::write(stale_skill.join("stale.md"), b"stale").expect("write stale skill file");
        // a run stopped between the two renames: the old entry is aside and `location` is absent
        let stale_old = skills.join(".s.cadep-old");
        fs::create_dir(&stale_old).expect("create stale old skill");
        fs::write(stale_old.join("old.md"), b"old").expect("write stale old file");
        let location = skills.join("s");
        let files = skill_files(&[("SKILL.md", b"skill")]);
        write_asset(&folder, &location, &files).expect("write skill");
        assert!(!stale_skill.exists());
        assert!(!stale_old.exists());
        assert_eq!(
            detect(&location, &files).expect("detect"),
            FileState::default()
        );
    }

    #[test]
    fn failed_swap_leaves_the_old_entry_at_its_location() {
        let (_dir, folder) = folder();
        let skills = folder.join("skills");
        let location = skills.join("s");
        fs::create_dir_all(&location).expect("create old skill");
        fs::write(location.join("old.md"), b"old").expect("write old file");
        let aside = skills.join(".s.cadep-old");
        // the temp does not exist, so the rename to `location` fails after the old entry moved
        let temp = skills.join(".s.cadep-tmp");
        assert!(move_into_place(&folder, &temp, &location, &aside).is_err());
        assert_eq!(
            fs::read(location.join("old.md")).expect("read old file"),
            b"old"
        );
        assert!(!aside.exists());
    }

    #[test]
    fn failed_skill_write_removes_the_temp_folder() {
        let (_dir, folder) = folder();
        let skills = folder.join("skills");
        let location = skills.join("s");
        // "SKILL.md" is written as a file, so its child "SKILL.md/x.md" cannot create the parent dir
        let files = skill_files(&[("SKILL.md", b"skill"), ("SKILL.md/x.md", b"x")]);
        assert!(write_asset(&folder, &location, &files).is_err());
        assert!(!skills.join(".s.cadep-tmp").exists());
        assert!(!location.exists());
    }

    #[test]
    fn skill_write_leaves_a_clean_tree_that_later_edits_make_changed_and_missing() {
        let (_dir, folder) = folder();
        let location = folder.join("skills").join("s");
        let files = skill_files(&[("SKILL.md", b"skill"), ("ref/notes.md", b"notes")]);
        fs::create_dir_all(&location).expect("create old skill");
        fs::write(location.join("old.md"), b"old").expect("write old file");
        write_asset(&folder, &location, &files).expect("write skill");
        assert!(!location.join("old.md").exists());
        assert!(!folder.join("skills").join(".s.cadep-tmp").exists());
        assert_eq!(
            fs::read(location.join("ref").join("notes.md")).expect("read notes"),
            b"notes"
        );
        assert_eq!(
            detect(&location, &files).expect("detect"),
            FileState::default()
        );

        fs::write(location.join("ref").join("extra.md"), b"x").expect("write extra file");
        fs::remove_file(location.join("SKILL.md")).expect("remove SKILL.md");
        assert_eq!(
            detect(&location, &files).expect("detect").flags(),
            "changed,missing"
        );
    }
}

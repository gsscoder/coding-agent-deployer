use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use anyhow::{Context, Result, anyhow, bail};

use crate::agents::{PROFILES, Profile};
use crate::asset_files::{FileState, check_removal, detect, read_asset, remove_path, write_asset};
use crate::report::Report;
use crate::state::{self, Config, Kind, Record, RepoEntry, Target, printable, short};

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

    /// Target directory that no longer exists (record removal only): absolute path, no coding agents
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
            report.stopped(e);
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

    /// Error when the coding agent folder of coding agent `id` is absent from this target; it names
    /// that folder, unless the target has no coding agent folder at all
    pub fn require_coding_agent(&self, id: &str) -> Result<()> {
        if self.has_coding_agent(id) {
            return Ok(());
        }
        if self.coding_agents.is_empty() {
            return Err(self.missing_folder_error());
        }
        bail!("no {} folder in {}", profile(id)?.folder, self.key);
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

    /// Location of `record` with links resolved, equal for two records that share their files
    /// through a linked folder; `None` when it does not exist
    pub fn resolved_location(&self, record: &Record) -> Option<PathBuf> {
        fs::canonicalize(self.location(record).ok()?).ok()
    }

    /// Change detection against the files of `record` at its pinned commit; its alias must be
    /// registered in `config`; inactive records get no flags and no source access
    pub fn inspect(&self, config: &Config, record: &Record) -> Result<FileState> {
        let url = &source(config, &record.alias)?.url;
        if !record.active {
            return Ok(FileState::default());
        }
        self.compare_files(record, url)
    }

    /// Files at the location of `record`, active or not, against those at its pinned commit;
    /// `url`: source of its alias
    pub fn compare_files(&self, record: &Record, url: &str) -> Result<FileState> {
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

    /// The checks of `off` for `record`, without a delete: changed-file conflict (unless
    /// `force`) and path safety
    pub fn check_off(&self, config: &Config, record: &Record, force: bool) -> Result<()> {
        self.check_unchanged(config, record, force)?;
        if let Some(folder) = self.coding_agent_folder(record)? {
            check_removal(&folder, &self.location(record)?)?;
        }
        Ok(())
    }

    /// Message of the changed-file conflict of `record`, for a command that has `--force`
    pub fn changed_conflict(&self, record: &Record) -> Result<String> {
        Ok(format!(
            "{}\n  --force discards the changes",
            self.changed_files(record)?
        ))
    }

    /// The changed-file conflict of `record`, without a way to override it
    pub fn changed_files(&self, record: &Record) -> Result<String> {
        Ok(format!(
            "changed file conflict: {} differs from commit {}",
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

fn profile(id: &str) -> Result<&'static Profile> {
    PROFILES
        .iter()
        .find(|profile| profile.id == id)
        .with_context(|| format!("unknown coding agent {id}"))
}

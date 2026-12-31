use std::borrow::Cow;
use std::fmt;
use std::fs;
use std::io::{self, ErrorKind, IsTerminal, Write};
use std::iter;
use std::mem;
use std::path::Path;
use std::process::ExitCode;

use anyhow::{Context, Result, bail};

use crate::agents::{PROFILES, matches_name_pattern};
use crate::git;
use crate::report::error_line;
use crate::scan;
use crate::state::{
    self, Asset, Config, Kind, Record, RepoEntry, Scan, Target, printable, redact, short,
};

const CADEP_VERSION: &str = env!("CARGO_PKG_VERSION");

pub fn add(alias: &str, url: &str, git_ref: Option<&str>) -> Result<ExitCode> {
    let path = state::config_path()?;
    let mut config = Config::load(&path)?;
    check_new_alias(&config, alias)?;
    let url = git::expand_shorthand(url)?;
    if let Some(other) = config
        .repos
        .iter()
        .find(|repo| git::same_url(&repo.url, &url))
    {
        bail!(
            "url {} is already registered as `{}`",
            redact(&url),
            other.alias
        );
    }
    let scan = fetch_scan(&url, git_ref)?;
    let message = added_message(alias, &scan);
    config.repos.push(RepoEntry {
        alias: alias.to_owned(),
        url,
        git_ref: git_ref.map(str::to_owned),
        commit: scan.commit,
    });
    config.save(&path)?;
    eprintln!("{message}");
    Ok(ExitCode::SUCCESS)
}

/// Message of a newly registered source: `added <alias> at <short commit>: skills=<n> <coding agent
/// id>=<n> invalid=<n>`
pub fn added_message(alias: &str, scan: &Scan) -> String {
    let invalid = scan
        .assets
        .iter()
        .filter(|asset| asset.invalid.is_some())
        .count();
    format!(
        "added {alias} at {}: {} invalid={invalid}",
        short(&scan.commit),
        valid_counts(&scan.assets)
    )
}

/// Row per alias: alias, url, ref, short commit, valid skill count and agent count per coding agent;
/// tab-separated, or aligned in columns on a terminal
pub fn list() -> Result<ExitCode> {
    let config = Config::load(&state::config_path()?)?;
    if config.repos.is_empty() {
        eprintln!("no sources registered");
        return Ok(ExitCode::SUCCESS);
    }
    let mut code = ExitCode::SUCCESS;
    let counts: Vec<String> = config
        .repos
        .iter()
        .map(|repo| match scan_for(&repo.url, &repo.commit) {
            Ok(scan) => valid_counts(&scan.assets),
            Err(e) => {
                eprintln!("{}", error_line(format!("{}: {e:#}", repo.alias)));
                code = ExitCode::FAILURE;
                String::new()
            }
        })
        .collect();
    let rows: Vec<_> = config
        .repos
        .iter()
        .zip(&counts)
        .map(|(repo, counts)| {
            // a folder source has no ref
            let default_ref = if git::is_dir_source(&repo.url) {
                "-"
            } else {
                "HEAD"
            };
            [
                repo.alias.as_str(),
                repo.url.as_str(),
                repo.git_ref.as_deref().unwrap_or(default_ref),
                short(&repo.commit),
                counts.as_str(),
            ]
        })
        .collect();
    if io::stdout().is_terminal() {
        for row in aligned(&rows, dialoguer::console::colors_enabled()) {
            print_row(format_args!("{row}"))?;
        }
    } else {
        for row in &rows {
            print_row(format_args!("{}", row.join("\t")))?;
        }
    }
    Ok(code)
}

/// Rows of `list` padded to columns; `skills=<n>` is padded too, so the agent counts line up.
/// `color` paints ref and commit as `git log` does: cyan and yellow
fn aligned(rows: &[[&str; 5]], color: bool) -> Vec<String> {
    let rows: Vec<_> = rows
        .iter()
        .map(|&[alias, url, git_ref, commit, counts]| {
            let (skills, agents) = counts.split_once(' ').unwrap_or((counts, ""));
            [alias, url, git_ref, commit, skills, agents]
        })
        .collect();
    let widths: [usize; 6] = std::array::from_fn(|i| {
        rows.iter()
            .map(|row| row[i].chars().count())
            .max()
            .unwrap_or(0)
    });
    rows.iter()
        .map(|row| {
            let line: String = row
                .iter()
                .zip(widths)
                .enumerate()
                .map(|(i, (cell, width))| {
                    // padded apart from the cell: escape codes must not count as width
                    let pad = width - cell.chars().count() + 1;
                    match i {
                        2 if color => format!("\x1b[36m{cell}\x1b[39m{:pad$}", ""),
                        3 if color => format!("\x1b[33m{cell}\x1b[39m{:pad$}", ""),
                        _ => format!("{cell}{:pad$}", ""),
                    }
                })
                .collect();
            line.trim_end().to_owned()
        })
        .collect()
}

/// Row per asset: kind, name, class of a skill or tags of an agent, path; invalid asset: kind, name,
/// `invalid`, path, reason
pub fn show(alias: &str) -> Result<ExitCode> {
    let config = Config::load(&state::config_path()?)?;
    let repo = &config.repos[alias_index(&config, alias)?];
    let scan = scan_for(&repo.url, &repo.commit)?;
    let rows: Vec<Vec<Cow<str>>> = scan
        .assets
        .iter()
        .map(|asset| {
            let support = match (&asset.invalid, asset.kind) {
                (Some(_), _) => Cow::Borrowed("invalid"),
                (None, Kind::Agent) => Cow::Owned(asset.tags.join(",")),
                (None, Kind::Skill) => Cow::Borrowed(scan::skill_class(asset)),
            };
            let mut row = vec![
                Cow::Owned(asset.kind.to_string()),
                printable(&asset.name),
                support,
                printable(&asset.path),
            ];
            row.extend(asset.invalid.as_deref().map(printable));
            row
        })
        .collect();
    let column_width = |column: usize| widest(rows.iter().map(|row| row[column].as_ref()));
    let layout = Layout::on_terminal(
        vec![
            KIND_WIDTH,
            column_width(1),
            column_width(2),
            column_width(3),
            0,
        ],
        0,
    );
    for row in &rows {
        let cells: Vec<&str> = row.iter().map(AsRef::as_ref).collect();
        print_asset_row(layout.as_ref(), &cells)?;
    }
    Ok(ExitCode::SUCCESS)
}

/// Row on a changed ref: alias, old and new ref, old and new short commit; else alias and
/// `unchanged`. The hint on stderr names the targets that `update` must move; none when the
/// commit is the same. A folder source has no ref: always an error
pub fn set_ref(alias: &str, git_ref: &str) -> Result<ExitCode> {
    let path = state::config_path()?;
    let mut config = Config::load(&path)?;
    let index = alias_index(&config, alias)?;
    let repo = &mut config.repos[index];
    if git::is_dir_source(&repo.url) {
        bail!(git::no_ref_error());
    }
    if repo.git_ref.as_deref().unwrap_or("HEAD") == git_ref {
        print_row(format_args!(
            "{alias}\tref {git_ref} unchanged: nothing done"
        ))?;
        return Ok(ExitCode::SUCCESS);
    }
    let new_ref = Some(git_ref).filter(|git_ref| *git_ref != "HEAD");
    let scan = fetch_scan(&repo.url, new_ref)?;
    let old_ref = mem::replace(&mut repo.git_ref, new_ref.map(str::to_owned));
    let old_commit = mem::replace(&mut repo.commit, scan.commit);
    config.save(&path)?;
    print_row(format_args!(
        "{alias}\t{} → {git_ref}\t{} → {}",
        old_ref.as_deref().unwrap_or("HEAD"),
        short(&old_commit),
        short(&config.repos[index].commit)
    ))?;
    let deployed_in = deployed_in(&config, alias);
    if old_commit != config.repos[index].commit && !deployed_in.is_empty() {
        eprintln!(
            "deployed in: {}\n  run {}",
            deployed_in.join(", "),
            state::sample("cadep update <target>")
        );
    }
    Ok(ExitCode::SUCCESS)
}

/// Renames the source `alias` in its entry and in the records and `picks` of all targets
pub fn rename(alias: &str, new_alias: &str) -> Result<ExitCode> {
    let path = state::config_path()?;
    let mut config = Config::load(&path)?;
    let index = alias_index(&config, alias)?;
    check_new_alias(&config, new_alias)?;
    config.repos[index].alias = new_alias.to_owned();
    for Target { records, picks, .. } in &mut config.targets {
        for record in records.iter_mut().filter(|record| record.alias == alias) {
            record.alias = new_alias.to_owned();
        }
        // `Config::save` drops the patterns of an alias with no records
        if let Some(patterns) = picks.remove(alias) {
            picks.insert(new_alias.to_owned(), patterns);
        }
    }
    config.save(&path)?;
    eprintln!("renamed {alias} → {new_alias}");
    Ok(ExitCode::SUCCESS)
}

pub fn remove(alias: &str) -> Result<ExitCode> {
    let path = state::config_path()?;
    let mut config = Config::load(&path)?;
    let index = alias_index(&config, alias)?;
    let deployed_in = deployed_in(&config, alias);
    if !deployed_in.is_empty() {
        bail!(
            "alias `{alias}` is deployed in:\n  {}\n  run {}",
            deployed_in.join("\n  "),
            state::sample(&format!("cadep repo remove {alias} --undeploy"))
        );
    }
    let repo = config.repos.remove(index);
    config.save(&path)?;
    if !cache_in_use(&config, &state::cache_key(&repo.url)) {
        remove_cache(&repo.url)?;
    }
    eprintln!("removed {alias}");
    Ok(ExitCode::SUCCESS)
}

/// Scan of `commit`: from the scan cache when it matches `commit` and this cadep version,
/// else discovered again and written to the scan cache; fetches `commit` when the source
/// cache lacks it
fn scan_for(url: &str, commit: &str) -> Result<Scan> {
    let cache = state::source_cache_path(url)?;
    git::ensure_cache(&cache)?;
    git::ensure_commit(&cache, url, commit)?;
    let scan_cache = state::scan_cache_path(url)?;
    if let Some(scan) = state::load_scan(&scan_cache)?
        && scan.commit == commit
        && scan.cadep_version == CADEP_VERSION
    {
        return Ok(scan);
    }
    let tree = git::list_tree(&cache, commit)?;
    let assets = scan::scan(&tree, |path| git::read_blob(&cache, commit, path))?;
    let scan = Scan {
        commit: commit.to_owned(),
        cadep_version: CADEP_VERSION.to_owned(),
        assets,
    };
    state::write_json(&scan_cache, &scan)?;
    Ok(scan)
}

/// Prints one data row on stdout; a closed pipe (`cadep repo show x | head`) is not an error: the
/// reader wants no more rows, so they are dropped
pub fn print_row(row: fmt::Arguments<'_>) -> Result<()> {
    match writeln!(io::stdout(), "{row}") {
        Err(e) if e.kind() != ErrorKind::BrokenPipe => Err(e).context("cannot write to stdout"),
        _ => Ok(()),
    }
}

/// Width of the kind column: `agent` and `skill`
pub const KIND_WIDTH: usize = 5;

/// Width in characters of the widest cell
pub fn widest<'a>(cells: impl IntoIterator<Item = &'a str>) -> usize {
    cells
        .into_iter()
        .map(|cell| cell.chars().count())
        .max()
        .unwrap_or(0)
}

/// Columns of the asset rows of one command on a terminal. The widths are known before the first
/// row, so rows can stream. The cell at `kind_at` is a kind and the next cell is the asset name;
/// both are colored
pub struct Layout {
    widths: Vec<usize>,
    kind_at: usize,
    color: bool,
}

impl Layout {
    /// `None` when stdout is not a terminal: the rows stay tab-separated
    pub fn on_terminal(widths: Vec<usize>, kind_at: usize) -> Option<Self> {
        io::stdout().is_terminal().then(|| Self {
            widths,
            kind_at,
            color: dialoguer::console::colors_enabled(),
        })
    }

    /// Line above a group of rows, in bold
    pub fn heading(&self, text: &str) -> String {
        if self.color {
            format!("\x1b[1m{text}\x1b[22m")
        } else {
            text.to_owned()
        }
    }

    /// Cells padded to the column widths; the kind is cyan (agent) or orange (skill), the name is
    /// gold, the `written` action is white on dark green
    fn row(&self, cells: &[&str]) -> String {
        let line: String = cells
            .iter()
            .zip(&self.widths)
            .enumerate()
            .map(|(i, (cell, width))| {
                // padded apart from the cell: escape codes must not count as width
                let pad = (width + 1).saturating_sub(cell.chars().count());
                let paint = match i {
                    _ if !self.color => "",
                    // explicit foreground and background: readable on dark and light themes
                    0 if *cell == "written" => "\x1b[48;2;31;92;46;38;2;255;255;255m",
                    i if i == self.kind_at && *cell == "agent" => "\x1b[36m",
                    i if i == self.kind_at && *cell == "skill" => "\x1b[38;2;255;140;0m",
                    i if i == self.kind_at + 1 => "\x1b[38;2;255;215;0m",
                    _ => "",
                };
                if paint.is_empty() {
                    format!("{cell}{:pad$}", "")
                } else {
                    format!("{paint}{cell}\x1b[39;49m{:pad$}", "")
                }
            })
            .collect();
        line.trim_end().to_owned()
    }
}

/// Prints one asset row: padded by `layout` on a terminal, else tab-separated
pub fn print_asset_row(layout: Option<&Layout>, cells: &[&str]) -> Result<()> {
    match layout {
        Some(layout) => print_row(format_args!("{}", layout.row(cells))),
        None => print_row(format_args!("{}", cells.join("\t"))),
    }
}

/// Layout of the rows of `print_change`; `name_width`: width of the widest name that can print
pub fn change_layout(name_width: usize) -> Option<Layout> {
    // the longest actions: `repinned`, `replaced`, `restored`
    const ACTION_WIDTH: usize = 8;
    let coding_agent_width = widest(PROFILES.iter().map(|profile| profile.id));
    Layout::on_terminal(
        vec![ACTION_WIDTH, coding_agent_width, KIND_WIDTH, name_width, 0],
        2,
    )
}

/// Row of a record that `deploy` or `update` changed:
/// `<action>\t<coding agent>\t<kind>\t<name>\t<alias>`
pub fn print_change(action: &str, record: &Record, layout: Option<&Layout>) -> Result<()> {
    print_asset_row(
        layout,
        &[
            action,
            &record.coding_agent,
            &record.kind.to_string(),
            &record.name,
            &record.alias,
        ],
    )
}

/// Fetches `git_ref` (remote HEAD when absent) and returns the scan of the fetched commit
pub fn fetch_scan(url: &str, git_ref: Option<&str>) -> Result<Scan> {
    let cache = state::source_cache_path(url)?;
    git::ensure_cache(&cache)?;
    let commit = git::fetch(&cache, url, git_ref)?;
    scan_for(url, &commit)
}

/// A new alias must match the name pattern and be free
fn check_new_alias(config: &Config, alias: &str) -> Result<()> {
    if !matches_name_pattern(alias) {
        bail!("invalid alias `{alias}`: does not match ^[a-z0-9]+(-[a-z0-9]+)*$");
    }
    if config.repos.iter().any(|repo| repo.alias == alias) {
        bail!("alias `{alias}` already exists");
    }
    Ok(())
}

/// Whether a registered source has the cache `key`: URLs that differ only in credentials share one
/// cache, which can be the only copy of pinned commits
fn cache_in_use(config: &Config, key: &str) -> bool {
    config
        .repos
        .iter()
        .any(|repo| state::cache_key(&repo.url) == key)
}

/// Deletes the source cache and the scan cache of `url`, when present
fn remove_cache(url: &str) -> Result<()> {
    let cache = state::source_cache_path(url)?;
    ignore_missing(fs::remove_dir_all(&cache), &cache)?;
    let scan_cache = state::scan_cache_path(url)?;
    ignore_missing(fs::remove_file(&scan_cache), &scan_cache)
}

pub fn alias_index(config: &Config, alias: &str) -> Result<usize> {
    config
        .repos
        .iter()
        .position(|repo| repo.alias == alias)
        .with_context(|| format!("unknown alias `{alias}`"))
}

/// Paths of the targets that hold records of `alias`
pub fn deployed_in<'a>(config: &'a Config, alias: &str) -> Vec<&'a str> {
    config
        .targets
        .iter()
        .filter(|target| target.records.iter().any(|record| record.alias == alias))
        .map(|target| target.path.as_str())
        .collect()
}

/// Valid skills, then valid agents per coding agent id; space-joined, e.g. `skills=40 claude-code=3`.
/// The tags cannot count the skills: a `shared` skill has more than one, a `mixed` or `unknown` skill
/// has none
fn valid_counts(assets: &[Asset]) -> String {
    let skills = assets
        .iter()
        .filter(|asset| asset.kind == Kind::Skill && asset.invalid.is_none())
        .count();
    let agents = PROFILES.iter().map(|profile| {
        let count = assets
            .iter()
            .filter(|asset| {
                asset.kind == Kind::Agent && asset.tags.iter().any(|tag| tag == profile.id)
            })
            .count();
        format!(" {}={count}", profile.id)
    });
    iter::once(format!("skills={skills}"))
        .chain(agents)
        .collect()
}

fn ignore_missing(result: io::Result<()>, path: &Path) -> Result<()> {
    match result {
        Err(e) if e.kind() != ErrorKind::NotFound => {
            Err(e).with_context(|| format!("cannot delete {}", path.display()))
        }
        _ => Ok(()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn aligned_pads_each_column_to_its_longest_value() {
        let rows = [
            ["a", "url", "-", "1234567", "skills=7 claude-code=2"],
            ["long", "u", "HEAD", "89abcde", "skills=40 claude-code=0"],
        ];
        assert_eq!(
            aligned(&rows, false),
            [
                "a    url -    1234567 skills=7  claude-code=2",
                "long u   HEAD 89abcde skills=40 claude-code=0",
            ]
        );
        assert_eq!(
            aligned(&rows, true)[0],
            "a    url \x1b[36m-\x1b[39m    \x1b[33m1234567\x1b[39m skills=7  claude-code=2"
        );
    }

    #[test]
    fn layout_pads_columns_and_colors_kind_and_name() {
        let mut layout = Layout {
            widths: vec![8, 5, 6, 0],
            kind_at: 1,
            color: false,
        };
        assert_eq!(
            layout.row(&["written", "skill", "ab", "src"]),
            "written  skill ab     src"
        );
        layout.color = true;
        assert_eq!(
            layout.row(&["written", "skill", "ab", "src"]),
            "\x1b[48;2;31;92;46;38;2;255;255;255mwritten\x1b[39;49m  \
             \x1b[38;2;255;140;0mskill\x1b[39;49m \x1b[38;2;255;215;0mab\x1b[39;49m     src"
        );
        assert_eq!(
            layout.row(&["removed", "agent", "abcdef"]),
            "removed  \x1b[36magent\x1b[39;49m \x1b[38;2;255;215;0mabcdef\x1b[39;49m"
        );
    }
}

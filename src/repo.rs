use std::borrow::Cow;
use std::fmt;
use std::fs;
use std::io::{self, ErrorKind, Write};
use std::iter;
use std::mem;
use std::path::Path;
use std::process::ExitCode;

use anyhow::{Context, Result, bail};

use crate::agents::{PROFILES, matches_name_pattern};
use crate::git;
use crate::scan;
use crate::state::{self, Asset, Config, Kind, RepoEntry, Scan, short};
use crate::target;

const CADEP_VERSION: &str = env!("CARGO_PKG_VERSION");

pub fn add(alias: &str, url: &str, git_ref: Option<&str>) -> Result<ExitCode> {
    if !matches_name_pattern(alias) {
        bail!("invalid alias `{alias}`: does not match ^[a-z0-9]+(-[a-z0-9]+)*$");
    }
    let path = state::config_path()?;
    let mut config = Config::load(&path)?;
    if config.repos.iter().any(|repo| repo.alias == alias) {
        bail!("alias `{alias}` already exists");
    }
    let url = git::expand_shorthand(url)?;
    if let Some(other) = config
        .repos
        .iter()
        .find(|repo| git::same_url(&repo.url, &url))
    {
        bail!("url {url} is already registered as `{}`", other.alias);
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

/// Row per alias: alias, url, ref, short commit, valid skill count and agent count per coding agent
pub fn list() -> Result<ExitCode> {
    let config = Config::load(&state::config_path()?)?;
    if config.repos.is_empty() {
        eprintln!("no sources registered");
        return Ok(ExitCode::SUCCESS);
    }
    let mut code = ExitCode::SUCCESS;
    for repo in &config.repos {
        let counts = match scan_for(&repo.url, &repo.commit) {
            Ok(scan) => valid_counts(&scan.assets),
            Err(e) => {
                eprintln!("{}", target::error_line(format!("{}: {e:#}", repo.alias)));
                code = ExitCode::FAILURE;
                String::new()
            }
        };
        // a folder source has no ref
        let default_ref = if git::is_dir_source(&repo.url) {
            "-"
        } else {
            "HEAD"
        };
        print_row(format_args!(
            "{}\t{}\t{}\t{}\t{counts}",
            repo.alias,
            repo.url,
            repo.git_ref.as_deref().unwrap_or(default_ref),
            short(&repo.commit)
        ))?;
    }
    Ok(code)
}

/// Row per asset: kind, name, tags, path; tags are empty for a skill, which does not depend on a
/// coding agent; invalid asset: kind, name, `invalid`, path, reason
pub fn show(alias: &str) -> Result<ExitCode> {
    let config = Config::load(&state::config_path()?)?;
    let repo = &config.repos[alias_index(&config, alias)?];
    for asset in scan_for(&repo.url, &repo.commit)?.assets {
        let kind = asset.kind;
        match asset.invalid {
            None => print_row(format_args!(
                "{kind}\t{}\t{}\t{}",
                printable(&asset.name),
                match kind {
                    Kind::Agent => asset.tags.join(","),
                    Kind::Skill => String::new(),
                },
                printable(&asset.path)
            ))?,
            Some(reason) => print_row(format_args!(
                "{kind}\t{}\tinvalid\t{}\t{}",
                printable(&asset.name),
                printable(&asset.path),
                printable(&reason)
            ))?,
        }
    }
    Ok(ExitCode::SUCCESS)
}

/// Row per alias: alias, old and new short commit, or alias and `up to date`
pub fn fetch(alias: Option<&str>) -> Result<ExitCode> {
    let path = state::config_path()?;
    let mut config = Config::load(&path)?;
    if let Some(alias) = alias {
        alias_index(&config, alias)?;
    }
    let mut code = ExitCode::SUCCESS;
    let selected = config
        .repos
        .iter_mut()
        .filter(|repo| alias.is_none_or(|alias| repo.alias == alias));
    for repo in selected {
        match fetch_scan(&repo.url, repo.git_ref.as_deref()) {
            Ok(scan) if scan.commit == repo.commit => {
                print_row(format_args!("{}\tup to date", repo.alias))?;
            }
            Ok(scan) => {
                print_row(format_args!(
                    "{}\t{}\t{}",
                    repo.alias,
                    short(&repo.commit),
                    short(&scan.commit)
                ))?;
                repo.commit = scan.commit;
            }
            Err(e) => {
                eprintln!("{}", target::error_line(format!("{}: {e:#}", repo.alias)));
                code = ExitCode::FAILURE;
            }
        }
    }
    config.save(&path)?;
    Ok(code)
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

pub fn remove(alias: &str) -> Result<ExitCode> {
    let path = state::config_path()?;
    let mut config = Config::load(&path)?;
    let index = alias_index(&config, alias)?;
    let deployed_in = deployed_in(&config, alias);
    if !deployed_in.is_empty() {
        bail!(
            "alias `{alias}` is deployed in: {}\n  undeploy it first",
            deployed_in.join(", ")
        );
    }
    let repo = config.repos.remove(index);
    config.save(&path)?;
    let cache = state::source_cache_path(&repo.url)?;
    ignore_missing(fs::remove_dir_all(&cache), &cache)?;
    let scan_cache = state::scan_cache_path(&repo.url)?;
    ignore_missing(fs::remove_file(&scan_cache), &scan_cache)?;
    eprintln!("removed {alias}");
    Ok(ExitCode::SUCCESS)
}

/// Scan of `commit`: from the scan cache when it matches `commit` and this cadep version,
/// else discovered again and written to the scan cache; fetches `commit` when the source
/// cache lacks it
pub fn scan_for(url: &str, commit: &str) -> Result<Scan> {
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

/// Fetches `git_ref` (remote HEAD when absent) and returns the scan of the fetched commit
pub fn fetch_scan(url: &str, git_ref: Option<&str>) -> Result<Scan> {
    let cache = state::source_cache_path(url)?;
    git::ensure_cache(&cache)?;
    let commit = git::fetch(&cache, url, git_ref)?;
    scan_for(url, &commit)
}

fn alias_index(config: &Config, alias: &str) -> Result<usize> {
    config
        .repos
        .iter()
        .position(|repo| repo.alias == alias)
        .with_context(|| format!("unknown alias `{alias}`"))
}

/// Paths of the targets that hold records of `alias`
fn deployed_in<'a>(config: &'a Config, alias: &str) -> Vec<&'a str> {
    config
        .targets
        .iter()
        .filter(|target| target.records.iter().any(|record| record.alias == alias))
        .map(|target| target.path.as_str())
        .collect()
}

/// Valid skills, then valid agents per coding agent id; space-joined, e.g. `skills=40 claude-code=3`.
/// Skills do not depend on a coding agent: the scan tags each valid skill with every id, so the
/// tags cannot count them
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

/// `text` with each control character shown as its `\u{..}` escape: text of a source must not
/// drive the terminal or forge rows
fn printable(text: &str) -> Cow<'_, str> {
    if !text.chars().any(char::is_control) {
        return Cow::Borrowed(text);
    }
    let mut escaped = String::with_capacity(text.len());
    for c in text.chars() {
        if c.is_control() {
            escaped.extend(c.escape_unicode());
        } else {
            escaped.push(c);
        }
    }
    Cow::Owned(escaped)
}

fn ignore_missing(result: io::Result<()>, path: &Path) -> Result<()> {
    match result {
        Err(e) if e.kind() != ErrorKind::NotFound => {
            Err(e).with_context(|| format!("cannot delete {}", path.display()))
        }
        _ => Ok(()),
    }
}

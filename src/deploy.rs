use std::path::Path;
use std::process::ExitCode;

use anyhow::{Context, Result, bail};

use crate::repo;
use crate::state::{self, Config, Record, RepoEntry, short};
use crate::target::{Report, TargetDir, source, subject};

pub fn deploy(alias: &str, target: &Path, force: bool) -> Result<ExitCode> {
    let target = TargetDir::resolve(target)?;
    Ok(target.run(|report| deploy_assets(alias, &target, force, report)))
}

fn deploy_assets(alias: &str, target: &TargetDir, force: bool, report: &mut Report) -> Result<()> {
    if target.coding_agents.is_empty() {
        return Err(target.missing_folder_error());
    }
    let config_path = state::config_path()?;
    let mut config = Config::load(&config_path)?;
    let RepoEntry { url, commit, .. } = source(&config, alias)?;
    let (url, commit) = (url.clone(), commit.clone());
    let scan = repo::scan_for(&url, &commit)?;
    for profile in &target.coding_agents {
        let mut tagged = scan
            .assets
            .iter()
            .filter(|asset| asset.tags.iter().any(|tag| tag == profile.id))
            .peekable();
        if tagged.peek().is_none() {
            eprintln!("nothing to deploy for {}", profile.id);
        }
        for asset in tagged {
            let record = Record {
                coding_agent: profile.id.to_owned(),
                kind: asset.kind,
                name: asset.name.clone(),
                alias: alias.to_owned(),
                path: asset.path.clone(),
                commit: commit.clone(),
                active: true,
            };
            match check_deploy(target, target.records(&config), &record, force) {
                Err(e) => report.error(&subject(&record), e),
                Ok(Deploy::Skip) => report.skipped(),
                Ok(Deploy::Write) => match target.materialize(&record, &url) {
                    Err(e) => report.error(&subject(&record), e),
                    Ok(()) => {
                        target.records_mut(&mut config).push(record);
                        config.save(&config_path)?;
                        report.written(profile.id);
                    }
                },
            }
        }
    }
    Ok(())
}

/// What `deploy` does with one asset
enum Deploy {
    Skip,
    Write,
}

/// Spec "deploy" rules for `record` (new record of one tagged asset) against the `records` of
/// the target; a conflict is an error
fn check_deploy(
    target: &TargetDir,
    records: &[Record],
    record: &Record,
    force: bool,
) -> Result<Deploy> {
    let existing = records.iter().find(|existing| {
        existing.coding_agent == record.coding_agent
            && existing.kind == record.kind
            && existing.name == record.name
    });
    match existing {
        Some(existing) if existing.alias == record.alias => Ok(Deploy::Skip),
        Some(existing) => bail!("{} already deployed from {}", record.name, existing.alias),
        None => {
            target.check_untracked(record, force)?;
            Ok(Deploy::Write)
        }
    }
}

pub fn undeploy(alias: &str, target: &Path, force: bool) -> Result<ExitCode> {
    let exists = target
        .try_exists()
        .with_context(|| format!("cannot resolve target {}", target.display()))?;
    let target = if exists {
        TargetDir::resolve(target)?
    } else {
        TargetDir::absent(target)?
    };
    Ok(target.run(|report| undeploy_records(alias, &target, force, report)))
}

fn undeploy_records(
    alias: &str,
    target: &TargetDir,
    force: bool,
    report: &mut Report,
) -> Result<()> {
    let config_path = state::config_path()?;
    let mut config = Config::load(&config_path)?;
    if !target
        .records(&config)
        .iter()
        .any(|record| record.alias == alias)
    {
        eprintln!("no assets deployed from {alias}");
        return Ok(());
    }
    let mut index = 0;
    while let Some(record) = target.records(&config).get(index) {
        if record.alias != alias {
            index += 1;
            continue;
        }
        // files exist only in a present coding agent folder; a target directory that no longer
        // exists has none, so its records go without file or source access
        let has_files = record.active && target.has_coding_agent(&record.coding_agent);
        let deleted = if has_files {
            target
                .check_unchanged(&config, record, force)
                .and_then(|()| target.dematerialize(record))
        } else {
            Ok(false)
        };
        let deleted = match deleted {
            Ok(deleted) => deleted,
            Err(e) => {
                report.error(&subject(record), e);
                index += 1;
                continue;
            }
        };
        let removed = target.records_mut(&mut config).remove(index);
        config.save(&config_path)?;
        if deleted {
            report.deleted(&removed.coding_agent);
        } else {
            report.updated();
        }
    }
    Ok(())
}

pub fn list(target: &Path) -> Result<ExitCode> {
    let target = TargetDir::resolve(target)?;
    Ok(target.run(|report| list_records(&target, report)))
}

fn list_records(target: &TargetDir, report: &mut Report) -> Result<()> {
    let config = Config::load(&state::config_path()?)?;
    let records = target.records(&config);
    if records.is_empty() {
        eprintln!("no assets deployed");
        return Ok(());
    }
    for record in records {
        let flags = match target.inspect(&config, record) {
            Ok(state) => state.flags(),
            Err(e) => {
                report.warning(&record.name, e);
                "unknown".to_owned()
            }
        };
        repo::print_row(format_args!(
            "{}\t{}\t{}\t{}\t{}\t{}\t{flags}",
            record.coding_agent,
            record.kind,
            record.name,
            record.alias,
            if record.active { "on" } else { "off" },
            short(&record.commit),
        ))?;
    }
    Ok(())
}

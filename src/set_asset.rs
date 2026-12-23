use std::collections::{BTreeMap, BTreeSet};
use std::io::IsTerminal;
use std::path::Path;
use std::process::ExitCode;

use anyhow::Result;
use dialoguer::console::Term;

use crate::Switch;
use crate::asset_files::FileState;
use crate::pattern::matches_pattern;
use crate::report::{Report, error_line};
use crate::state::{self, Config, Kind, Record};
use crate::target::{self, TargetDir};

/// Record index in the records of the target, and the state to set
type Action = (usize, Switch);

pub fn run(
    kind: Kind,
    target: &Path,
    state: Option<Switch>,
    patterns: &[String],
    force: bool,
) -> Result<ExitCode> {
    if state.is_none() && !(std::io::stdin().is_terminal() && std::io::stdout().is_terminal()) {
        eprintln!(
            "{}",
            error_line(format!(
                "interactive mode needs a terminal on stdin and stdout\n  script form: {}",
                state::sample("cadep set-asset <kind> <target> <on|off> '<pattern>'...")
            ))
        );
        return Ok(ExitCode::from(2));
    }
    let target = TargetDir::resolve(target)?;
    Ok(target.run(|report| set_states(kind, &target, state, patterns, force, report)))
}

/// Body of `run` after the header; `state`: `None` = interactive mode
fn set_states(
    kind: Kind,
    target: &TargetDir,
    state: Option<Switch>,
    patterns: &[String],
    force: bool,
    report: &mut Report,
) -> Result<()> {
    let config_path = state::config_path()?;
    let mut config = Config::load(&config_path)?;
    let records = target.records(&config);
    if !records.iter().any(|record| record.kind == kind) {
        eprintln!("no {kind} assets deployed");
        return Ok(());
    }
    let actions = match state {
        Some(switch) => script_plan(records, kind, switch, patterns, report),
        None => {
            let rows = rows(records, kind);
            match pick(target, &config, kind, &rows, report)? {
                Some(checks) => {
                    let rows: Vec<_> = rows.into_values().collect();
                    interactive_plan(&rows, &checks)
                }
                None => {
                    eprintln!("cancelled");
                    return Ok(());
                }
            }
        }
    };
    let writes_without_folder = actions.iter().any(|&(index, switch)| {
        let record = &records[index];
        matches!(switch, Switch::On)
            && !record.active
            && !target.has_coding_agent(&record.coding_agent)
    });
    if writes_without_folder {
        return Err(target.missing_folder_error());
    }
    for (index, switch) in actions {
        let record = &target.records(&config)[index];
        let subject = target::subject(record);
        let on = matches!(switch, Switch::On);
        if record.active == on {
            eprintln!("{subject}: already {}", if on { "on" } else { "off" });
            report.skipped();
            continue;
        }
        // true when files were deleted
        let deleted = if on {
            target
                .check_untracked(record, force)
                .and_then(|()| {
                    target.materialize(record, &target::source(&config, &record.alias)?.url)
                })
                .map(|()| false)
        } else {
            target
                .check_unchanged(&config, record, force)
                .and_then(|()| target.dematerialize(record))
        };
        let deleted = match deleted {
            Ok(deleted) => deleted,
            Err(e) => {
                report.error(&subject, e);
                continue;
            }
        };
        let record = &mut target.records_mut(&mut config)[index];
        record.active = on;
        if on {
            report.written(&record.coding_agent);
        } else if deleted {
            report.deleted(&record.coding_agent);
        } else {
            report.updated();
        }
        config.save(&config_path)?;
    }
    Ok(())
}

/// Script mode: each record of `kind` whose name matches a pattern; a pattern that matches no
/// record of `kind` is a counted error
fn script_plan(
    records: &[Record],
    kind: Kind,
    switch: Switch,
    patterns: &[String],
    report: &mut Report,
) -> Vec<Action> {
    let matches = |record: &Record, pattern: &str| {
        record.kind == kind && matches_pattern(pattern, &record.name)
    };
    for pattern in patterns {
        if !records.iter().any(|record| matches(record, pattern)) {
            report.error(pattern, format!("no {kind} asset matches"));
        }
    }
    records
        .iter()
        .enumerate()
        .filter(|(_, record)| patterns.iter().any(|pattern| matches(record, pattern)))
        .map(|(index, _)| (index, switch))
        .collect()
}

/// Records of `kind` grouped by name: (record index, active) per record
fn rows(records: &[Record], kind: Kind) -> BTreeMap<&str, Vec<(usize, bool)>> {
    let mut rows: BTreeMap<&str, Vec<(usize, bool)>> = BTreeMap::new();
    for (index, record) in records.iter().enumerate() {
        if record.kind == kind {
            rows.entry(&record.name)
                .or_default()
                .push((index, record.active));
        }
    }
    rows
}

/// Shows the multi-select list, one row per name; returns the check of each row, `None` when
/// the user cancels; a record that cannot be checked gets flag `unknown` and a warning
fn pick(
    target: &TargetDir,
    config: &Config,
    kind: Kind,
    rows: &BTreeMap<&str, Vec<(usize, bool)>>,
    report: &mut Report,
) -> Result<Option<Vec<bool>>> {
    let records = target.records(config);
    let mut labels = Vec::new();
    let mut initial = Vec::new();
    for (name, entries) in rows {
        let aliases: BTreeSet<&str> = entries
            .iter()
            .map(|&(index, _)| records[index].alias.as_str())
            .collect();
        let mut state = FileState::default();
        let mut unknown = false;
        for record in entries.iter().map(|&(index, _)| &records[index]) {
            match target.inspect(config, record) {
                Ok(found) => {
                    state.changed |= found.changed;
                    state.missing |= found.missing;
                }
                Err(e) => {
                    report.warning(name, e);
                    unknown = true;
                }
            }
        }
        let flags = if unknown {
            "unknown".to_owned()
        } else {
            state.flags()
        };
        let aliases: Vec<&str> = aliases.into_iter().collect();
        labels.push(format!("{name}  {}  {flags}", aliases.join(",")));
        initial.push(entries.iter().all(|&(_, active)| active));
    }
    let selected = dialoguer::MultiSelect::new()
        .with_prompt(format!(
            "{kind} assets (space: check, enter: confirm, esc: cancel)"
        ))
        .items(&labels)
        .defaults(&initial)
        .interact_on_opt(&Term::stdout())?;
    Ok(selected.map(|selected| {
        let mut checks = vec![false; labels.len()];
        for index in selected {
            checks[index] = true;
        }
        checks
    }))
}

/// Spec "Interactive mode" confirm: `rows` = (record index, active) of the records of each
/// name; `checks` = check of each row; a row whose check differs from its initial check (all
/// records active) sets that state on each of its records that has the other state
fn interactive_plan(rows: &[Vec<(usize, bool)>], checks: &[bool]) -> Vec<Action> {
    let mut actions = Vec::new();
    for (entries, &checked) in rows.iter().zip(checks) {
        if checked == entries.iter().all(|&(_, active)| active) {
            continue;
        }
        let switch = if checked { Switch::On } else { Switch::Off };
        actions.extend(
            entries
                .iter()
                .filter(|&&(_, active)| active != checked)
                .map(|&(index, _)| (index, switch)),
        );
    }
    actions
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Actions as (record index, on)
    fn plan(rows: &[Vec<(usize, bool)>], checks: &[bool]) -> Vec<(usize, bool)> {
        interactive_plan(rows, checks)
            .into_iter()
            .map(|(index, switch)| (index, matches!(switch, Switch::On)))
            .collect()
    }

    #[test]
    fn interactive_plan_acts_only_on_rows_whose_check_changed() {
        let rows = [
            vec![(0, true), (3, true)],
            vec![(1, false)],
            vec![(2, true), (4, false)],
        ];
        // initial checks: on, off, off (mixed row)
        assert_eq!(plan(&rows, &[true, false, false]), []);
        assert_eq!(plan(&rows, &[true, true, false]), [(1, true)]);
        assert_eq!(
            plan(&rows, &[false, false, false]),
            [(0, false), (3, false)]
        );
        assert_eq!(plan(&rows, &[true, false, true]), [(4, true)]);
        assert_eq!(
            plan(&rows, &[false, true, true]),
            [(0, false), (3, false), (1, true), (4, true)]
        );
    }
}

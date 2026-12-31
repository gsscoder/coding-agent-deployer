use std::collections::{BTreeMap, BTreeSet};
use std::io::IsTerminal;
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use anyhow::{Result, anyhow, bail};
use dialoguer::console::Term;

use crate::Switch;
use crate::asset_files::FileState;
use crate::pattern::matches_pattern;
use crate::report::{Report, error_line};
use crate::state::{self, Config, Kind, Record, quote};
use crate::target::{self, TargetDir};

/// Record index in the records of the target, and the state to set (true = on)
type Action = (usize, bool);

/// The records that one run can change
pub struct Selection<'a> {
    pub kind: Kind,
    /// Ids of the coding agents; empty = all
    pub agents: &'a [String],
}

impl Selection<'_> {
    fn includes(&self, record: &Record) -> bool {
        record.kind == self.kind
            && (self.agents.is_empty() || self.agents.contains(&record.coding_agent))
    }
}

pub fn run(
    selection: &Selection,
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
    Ok(target.run(|report| set_states(selection, &target, state, patterns, force, report)))
}

/// Body of `run` after the header; `state`: `None` = interactive mode
fn set_states(
    selection: &Selection,
    target: &TargetDir,
    state: Option<Switch>,
    patterns: &[String],
    force: bool,
    report: &mut Report,
) -> Result<()> {
    let config_path = state::config_path()?;
    let mut config = Config::load(&config_path)?;
    let records = target.records(&config);
    let kind = selection.kind;
    let deployed: BTreeSet<&str> = records
        .iter()
        .filter(|record| record.kind == kind)
        .map(|record| record.coding_agent.as_str())
        .collect();
    if deployed.is_empty() {
        eprintln!("no {kind} assets deployed");
        return Ok(());
    }
    for id in selection.agents {
        if !deployed.contains(id.as_str()) {
            bail!("no {kind} assets deployed for {id}");
        }
    }
    let actions = match state {
        Some(switch) => script_plan(records, selection, switch, patterns, report),
        None => {
            let id = single_agent(records, selection)?;
            let rows = rows(records, selection);
            let title = format!("{kind} assets of {id}");
            let Some(checks) = pick(target, &config, &title, &rows, report)? else {
                eprintln!("cancelled");
                return Ok(());
            };
            interactive_plan(&rows, &checks)
        }
    };
    // before any change of the config or the target
    for &(index, on) in &actions {
        let record = &records[index];
        if on && !record.active {
            target.require_coding_agent(&record.coding_agent)?;
        }
    }
    let mut refused = refused_offs(target, &config, &actions, force);
    for (index, on) in actions {
        let record = &target.records(&config)[index];
        let subject = target::subject(record);
        if record.active == on {
            eprintln!("{subject}: already {}", if on { "on" } else { "off" });
            report.skipped();
            continue;
        }
        let switched = match refused.remove(&index) {
            Some(e) => Err(e),
            None if on => turn_on(target, &config, record, force).map(|()| false),
            None => target.dematerialize(record),
        };
        let deleted = match switched {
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

/// Error of each `off` in `actions` that must not run, by record index: its own checks fail, or a
/// linked folder shares its files with an active record that stays on. All are found before the
/// first delete, because one delete removes the files of both records
fn refused_offs(
    target: &TargetDir,
    config: &Config,
    actions: &[Action],
    force: bool,
) -> BTreeMap<usize, anyhow::Error> {
    let records = target.records(config);
    let mut refused = BTreeMap::new();
    let mut passed = BTreeSet::new();
    for &(index, on) in actions {
        if on || !records[index].active {
            continue;
        }
        match target.check_off(config, &records[index], force) {
            Ok(()) => {
                passed.insert(index);
            }
            Err(e) => {
                refused.insert(index, e);
            }
        }
    }
    // no `force`: the files belong to a record that stays on
    let kept: BTreeMap<PathBuf, &Record> = records
        .iter()
        .enumerate()
        .filter(|(index, record)| record.active && !passed.contains(index))
        .filter_map(|(_, record)| Some((target.resolved_location(record)?, record)))
        .collect();
    for index in passed {
        let record = &records[index];
        if let Some(owner) = target
            .resolved_location(record)
            .and_then(|location| kept.get(&location))
        {
            let conflict = linked_folder_conflict(target, config, record, owner, force);
            refused.insert(index, anyhow!(conflict));
        }
    }
    refused
}

/// Error of `off` for `record`, whose files `owner` keeps; names the command that turns off both
/// only when that command can turn off `owner`
fn linked_folder_conflict(
    target: &TargetDir,
    config: &Config,
    record: &Record,
    owner: &Record,
    force: bool,
) -> String {
    let mut message = format!(
        "linked folder conflict: {} has the same files and stays on",
        target::subject(owner)
    );
    if owner.name == record.name && target.check_off(config, owner, force).is_ok() {
        let command = format!(
            "cadep set-asset {} {} off {}{}",
            record.kind,
            quote(&target.key),
            quote(&record.name),
            if force { " --force" } else { "" }
        );
        message.push_str(&format!(
            "\n  without --agent, both go off: {}",
            state::sample(&command)
        ));
    }
    message
}

/// Writes the files of `record`; without `force`, files at its location are an untracked file
/// conflict, unless an active record wrote them through a linked folder
fn turn_on(target: &TargetDir, config: &Config, record: &Record, force: bool) -> Result<()> {
    if !force && !holds_linked_copy(target, config, record)? {
        target.check_untracked(record, force)?;
    }
    target.materialize(record, &target::source(config, &record.alias)?.url)
}

/// True when an active record shares the location of inactive `record` through a linked folder,
/// and the files there are those that `record` writes
fn holds_linked_copy(target: &TargetDir, config: &Config, record: &Record) -> Result<bool> {
    let location = target.resolved_location(record);
    let shared = location.is_some()
        && target
            .records(config)
            .iter()
            .any(|other| other.active && target.resolved_location(other) == location);
    let url = &target::source(config, &record.alias)?.url;
    Ok(shared && target.compare_files(record, url)? == FileState::default())
}

/// Script mode: each selected record whose name matches a pattern; a pattern that matches no
/// selected record is a counted error
fn script_plan(
    records: &[Record],
    selection: &Selection,
    switch: Switch,
    patterns: &[String],
    report: &mut Report,
) -> Vec<Action> {
    let on = matches!(switch, Switch::On);
    let matches = |record: &Record, pattern: &str| {
        selection.includes(record) && matches_pattern(pattern, &record.name)
    };
    for pattern in patterns {
        if !records.iter().any(|record| matches(record, pattern)) {
            report.error(pattern, format!("no {} asset matches", selection.kind));
        }
    }
    records
        .iter()
        .enumerate()
        .filter(|(_, record)| patterns.iter().any(|pattern| matches(record, pattern)))
        .map(|(index, _)| (index, on))
        .collect()
}

/// The only coding agent of the selected records; more than one is an error, because the
/// interactive list shows one coding agent
fn single_agent<'r>(records: &'r [Record], selection: &Selection) -> Result<&'r str> {
    let ids: BTreeSet<&str> = records
        .iter()
        .filter(|record| selection.includes(record))
        .map(|record| record.coding_agent.as_str())
        .collect();
    let ids: Vec<&str> = ids.into_iter().collect();
    if let [id] = ids[..] {
        return Ok(id);
    }
    bail!(
        "{} assets are deployed for {}\n  select one with {}",
        selection.kind,
        ids.join(", "),
        state::sample("--agent <id>")
    );
}

/// Selected records, sorted by name: (record index, active)
fn rows(records: &[Record], selection: &Selection) -> Vec<(usize, bool)> {
    let mut rows: Vec<(usize, bool)> = records
        .iter()
        .enumerate()
        .filter(|(_, record)| selection.includes(record))
        .map(|(index, record)| (index, record.active))
        .collect();
    rows.sort_by_key(|&(index, _)| records[index].name.as_str());
    rows
}

/// Shows the multi-select list under `title`, one row per record; returns the check of each row,
/// `None` when the user cancels; a record that cannot be checked gets flag `unknown` and a warning
fn pick(
    target: &TargetDir,
    config: &Config,
    title: &str,
    rows: &[(usize, bool)],
    report: &mut Report,
) -> Result<Option<Vec<bool>>> {
    let records = target.records(config);
    let mut labels = Vec::new();
    for &(index, _) in rows {
        let record = &records[index];
        let flags = match target.inspect(config, record) {
            Ok(state) => state.flags(),
            Err(e) => {
                report.warning(&record.name, e);
                "unknown".to_owned()
            }
        };
        labels.push(format!("{}  {}  {flags}", record.name, record.alias));
    }
    let initial: Vec<bool> = rows.iter().map(|&(_, active)| active).collect();
    let selected = dialoguer::MultiSelect::new()
        .with_prompt(format!(
            "{title} (space: check, enter: confirm, esc: cancel)"
        ))
        .items(&labels)
        .defaults(&initial)
        .interact_on_opt(&list_term())?;
    Ok(selected.map(|selected| (0..rows.len()).map(|row| selected.contains(&row)).collect()))
}

/// Stdout for the list, buffered to redraw with few writes; unbuffered on a Windows console
/// without ANSI support, because it moves the cursor with API calls that skip the buffer
fn list_term() -> Term {
    // the color check enables ANSI support; a `Term` reads that state when it is created
    Term::stdout().features().colors_supported();
    let buffered = Term::buffered_stdout();
    if cfg!(windows) && !buffered.features().is_msys_tty() {
        return Term::stdout();
    }
    buffered
}

/// Spec "Interactive mode" confirm: `rows` = (record index, active); `checks` = check of each
/// row; a record whose check differs from its state gets the state of the check
fn interactive_plan(rows: &[(usize, bool)], checks: &[bool]) -> Vec<Action> {
    rows.iter()
        .zip(checks)
        .filter(|&(&(_, active), &checked)| active != checked)
        .map(|(&(index, _), &checked)| (index, checked))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn record(coding_agent: &str, kind: Kind, name: &str) -> Record {
        Record {
            coding_agent: coding_agent.to_owned(),
            kind,
            name: name.to_owned(),
            alias: "source".to_owned(),
            path: name.to_owned(),
            commit: "3f2a9c1".to_owned(),
            active: true,
            mismatch: false,
        }
    }

    /// Result of `single_agent` for the skills of `agents`, with the error as text
    fn single_skill_agent(records: &[Record], agents: &[&str]) -> Result<String, String> {
        let agents: Vec<String> = agents.iter().map(|id| (*id).to_owned()).collect();
        let selection = Selection {
            kind: Kind::Skill,
            agents: &agents,
        };
        single_agent(records, &selection)
            .map(str::to_owned)
            .map_err(|e| e.to_string())
    }

    #[test]
    fn single_agent_is_the_only_coding_agent_of_the_kind() {
        // the coding agent of another kind does not count
        let records = [
            record("grok-build", Kind::Skill, "bar"),
            record("claude-code", Kind::Agent, "foo"),
            record("grok-build", Kind::Skill, "foo"),
        ];
        assert_eq!(
            single_skill_agent(&records, &[]),
            Ok("grok-build".to_owned())
        );
    }

    #[test]
    fn single_agent_fails_for_two_coding_agents_unless_one_is_selected() {
        let records = [
            record("grok-build", Kind::Skill, "foo"),
            record("claude-code", Kind::Skill, "bar"),
        ];
        let ambiguous = Err(format!(
            "skill assets are deployed for claude-code, grok-build\n  select one with {}",
            state::sample("--agent <id>")
        ));
        assert_eq!(single_skill_agent(&records, &[]), ambiguous);
        assert_eq!(
            single_skill_agent(&records, &["grok-build", "claude-code"]),
            ambiguous
        );
        for id in ["claude-code", "grok-build"] {
            assert_eq!(single_skill_agent(&records, &[id]), Ok(id.to_owned()));
        }
    }

    #[test]
    fn rows_are_the_selected_records_sorted_by_name() {
        let mut records = [
            record("grok-build", Kind::Skill, "foo"),
            record("claude-code", Kind::Skill, "bar"),
            record("grok-build", Kind::Agent, "baz"),
            record("grok-build", Kind::Skill, "bar"),
        ];
        records[3].active = false;
        let agents = ["grok-build".to_owned()];
        let selection = Selection {
            kind: Kind::Skill,
            agents: &agents,
        };
        assert_eq!(rows(&records, &selection), [(3, false), (0, true)]);
    }

    #[test]
    fn interactive_plan_acts_only_on_rows_whose_check_changed() {
        let rows = [(2, true), (0, false), (1, true)];
        assert_eq!(interactive_plan(&rows, &[true, false, true]), []);
        assert_eq!(interactive_plan(&rows, &[true, true, true]), [(0, true)]);
        assert_eq!(interactive_plan(&rows, &[false, false, true]), [(2, false)]);
        assert_eq!(
            interactive_plan(&rows, &[false, true, false]),
            [(2, false), (0, true), (1, false)]
        );
    }
}

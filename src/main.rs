mod agents;
mod asset_files;
mod deploy;
mod git;
mod pattern;
mod repo;
mod report;
mod scan;
mod set_asset;
mod state;
mod target;
mod update;

use std::path::PathBuf;
use std::process::ExitCode;

use anyhow::Result;
use clap::builder::PossibleValuesParser;
use clap::{Parser, Subcommand};

use report::error_line;
use state::Kind;

/// Deploys coding agent assets (agents, skills) from git sources or local folders into target repositories
#[derive(Parser)]
#[command(name = "cadep", bin_name = "cadep", version)]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Manage registered sources
    #[command(subcommand)]
    Repo(RepoCommand),
    /// Deploy assets of a source (alias, URL, owner/repo, or path) into a target: all, or those
    /// that match the patterns (quote the patterns; an optional `<kind>:` prefix, agent or skill,
    /// limits a pattern to that kind; an optional `<folder>/` part, as in `implement/*`, limits it
    /// to assets in that folder, `implement/**` includes nested folders); a source that is not
    /// registered is registered
    Deploy {
        source: String,
        target: PathBuf,
        #[arg(value_parser = parse_pattern)]
        patterns: Vec<String>,
        /// Deploy to this coding agent only, also a skill with fields that it does not accept (can
        /// occur more than once)
        #[arg(long = "agent", value_name = "ID", value_parser = agent_id_parser())]
        agents: Vec<String>,
        /// Override changed-file and untracked-file conflicts
        #[arg(long)]
        force: bool,
        /// Take over the assets with the same name deployed from another source
        #[arg(long)]
        replace: bool,
    },
    /// Remove all assets of a source from a target
    Undeploy {
        alias: String,
        target: PathBuf,
        /// Override changed-file and untracked-file conflicts
        #[arg(long)]
        force: bool,
    },
    /// List the assets deployed in a target
    Show { target: PathBuf },
    /// Turn assets of one kind on or off (interactive without <on|off>; quote the patterns)
    SetAsset {
        kind: Kind,
        target: PathBuf,
        #[arg(requires = "patterns")]
        state: Option<Switch>,
        patterns: Vec<String>,
        /// Change only the assets of this coding agent (can occur more than once); interactive mode
        /// needs it when more than one coding agent has assets of the kind
        #[arg(long = "agent", value_name = "ID", value_parser = agent_id_parser())]
        agents: Vec<String>,
        /// Override changed-file and untracked-file conflicts
        #[arg(long)]
        force: bool,
    },
    /// Fetch the sources of a target and move its records to the fetched commits
    Update {
        target: PathBuf,
        /// Override changed-file and untracked-file conflicts
        #[arg(long)]
        force: bool,
        /// Accept new skill versions with fields that their coding agent does not accept
        #[arg(long)]
        allow_mismatch: bool,
    },
}

#[derive(Subcommand)]
enum RepoCommand {
    /// Register a source under an alias
    Add {
        alias: String,
        url: String,
        #[arg(long = "ref")]
        git_ref: Option<String>,
    },
    /// List the registered sources
    List,
    /// List the assets of a source
    Show { alias: String },
    /// Change the ref of a source and fetch it; targets change only with `update`
    SetRef {
        alias: String,
        #[arg(value_name = "REF", allow_hyphen_values = true, value_parser = parse_ref)]
        git_ref: String,
    },
    /// Change the alias of a source; its deployed assets stay
    Rename { alias: String, new_alias: String },
    /// Unregister a source
    Remove {
        alias: String,
        /// First remove the assets of the source from all targets
        #[arg(long)]
        undeploy: bool,
        /// Delete changed files, and files that cannot be checked for changes
        #[arg(long, requires = "undeploy")]
        force: bool,
    },
}

#[derive(Clone, Copy, clap::ValueEnum)]
pub enum Switch {
    On,
    Off,
}

/// Accepts the ids of the supported coding agents
fn agent_id_parser() -> PossibleValuesParser {
    PossibleValuesParser::new(agents::PROFILES.iter().map(|profile| profile.id))
}

fn parse_ref(git_ref: &str) -> Result<String, String> {
    if git_ref.is_empty() {
        return Err("ref must not be empty".to_owned());
    }
    if git_ref.starts_with('-') {
        return Err(format!(
            "invalid ref '{git_ref}': a ref must not start with '-'"
        ));
    }
    Ok(git_ref.to_owned())
}

fn parse_pattern(pattern: &str) -> Result<String, String> {
    if let Some((prefix, _)) = pattern.split_once(':')
        && <Kind as clap::ValueEnum>::from_str(prefix, true).is_err()
    {
        return Err(format!(
            "invalid pattern '{pattern}': unknown kind '{prefix}'\n  use agent or skill"
        ));
    }
    Ok(pattern.to_owned())
}

fn main() -> ExitCode {
    // clap prints "cadep x.y.z" and has no version template, so the flag is handled here
    if matches!(std::env::args().nth(1).as_deref(), Some("--version" | "-V")) {
        println!("v{}", env!("CARGO_PKG_VERSION"));
        return ExitCode::SUCCESS;
    }
    match run(Cli::parse().command) {
        Ok(code) => code,
        Err(e) => {
            eprintln!("{}", error_line(format!("{e:#}")));
            ExitCode::FAILURE
        }
    }
}

fn run(command: Command) -> Result<ExitCode> {
    // every command reads or writes the config or the source cache: held until it returns
    let _lock = state::lock()?;
    match command {
        Command::Repo(RepoCommand::Add {
            alias,
            url,
            git_ref,
        }) => repo::add(&alias, &url, git_ref.as_deref()),
        Command::Repo(RepoCommand::List) => repo::list(),
        Command::Repo(RepoCommand::Show { alias }) => repo::show(&alias),
        Command::Repo(RepoCommand::SetRef { alias, git_ref }) => repo::set_ref(&alias, &git_ref),
        Command::Repo(RepoCommand::Rename { alias, new_alias }) => repo::rename(&alias, &new_alias),
        Command::Repo(RepoCommand::Remove {
            alias,
            undeploy,
            force,
        }) => {
            if undeploy {
                deploy::remove_source(&alias, force)
            } else {
                repo::remove(&alias)
            }
        }
        Command::Deploy {
            source,
            target,
            patterns,
            agents,
            force,
            replace,
        } => {
            let options = deploy::Options {
                agents,
                force,
                replace,
            };
            deploy::deploy(&source, &target, &patterns, &options)
        }
        Command::Undeploy {
            alias,
            target,
            force,
        } => deploy::undeploy(&alias, &target, force),
        Command::Show { target } => deploy::show(&target),
        Command::SetAsset {
            kind,
            target,
            state,
            patterns,
            agents,
            force,
        } => {
            let selection = set_asset::Selection {
                kind,
                agents: &agents,
            };
            set_asset::run(&selection, &target, state, &patterns, force)
        }
        Command::Update {
            target,
            force,
            allow_mismatch,
        } => update::run(&target, force, allow_mismatch),
    }
}

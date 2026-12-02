mod agents;
mod deploy;
mod git;
mod repo;
mod scan;
mod set_asset;
mod state;
mod target;
mod update;

use std::path::PathBuf;
use std::process::ExitCode;

use anyhow::Result;
use clap::{Parser, Subcommand};

use state::Kind;

/// Deploys coding agent assets (agents, skills) from git sources into target repositories
#[derive(Parser)]
#[command(name = "cadep", version)]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Manage registered sources
    #[command(subcommand)]
    Repo(RepoCommand),
    /// Deploy all assets of a source into a target
    Deploy {
        alias: String,
        target: PathBuf,
        /// Override changed-file and untracked-file conflicts
        #[arg(long)]
        force: bool,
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
    List { target: PathBuf },
    /// Turn assets of one kind on or off (interactive without <on|off>; quote the patterns)
    SetAsset {
        kind: Kind,
        target: PathBuf,
        #[arg(requires = "patterns")]
        state: Option<Switch>,
        patterns: Vec<String>,
        /// Override changed-file and untracked-file conflicts
        #[arg(long)]
        force: bool,
    },
    /// Move the records of a target to the fetched commit of their source
    Update {
        target: PathBuf,
        /// Override changed-file and untracked-file conflicts
        #[arg(long)]
        force: bool,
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
    /// Fetch one source, or all sources
    Fetch { alias: Option<String> },
    /// Unregister a source
    Remove { alias: String },
}

#[derive(Clone, Copy, clap::ValueEnum)]
pub enum Switch {
    On,
    Off,
}

fn main() -> ExitCode {
    match run(Cli::parse().command) {
        Ok(code) => code,
        Err(e) => {
            eprintln!("error: {e:#}");
            ExitCode::FAILURE
        }
    }
}

fn run(command: Command) -> Result<ExitCode> {
    match command {
        Command::Repo(RepoCommand::Add {
            alias,
            url,
            git_ref,
        }) => repo::add(&alias, &url, git_ref.as_deref()),
        Command::Repo(RepoCommand::List) => repo::list(),
        Command::Repo(RepoCommand::Show { alias }) => repo::show(&alias),
        Command::Repo(RepoCommand::Fetch { alias }) => repo::fetch(alias.as_deref()),
        Command::Repo(RepoCommand::Remove { alias }) => repo::remove(&alias),
        Command::Deploy {
            alias,
            target,
            force,
        } => deploy::deploy(&alias, &target, force),
        Command::Undeploy {
            alias,
            target,
            force,
        } => deploy::undeploy(&alias, &target, force),
        Command::List { target } => deploy::list(&target),
        Command::SetAsset {
            kind,
            target,
            state,
            patterns,
            force,
        } => set_asset::run(kind, &target, state, &patterns, force),
        Command::Update { target, force } => update::run(&target, force),
    }
}

// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 Óscar García Amor <ogarcia@connectical.com>

use anyhow::Result;
use clap::{Parser, Subcommand};
use meshview_core::app::{self, Role};
use meshview_core::config::{self, Config};
use std::path::{Path, PathBuf};
use tracing::info;
use tracing_subscriber::EnvFilter;

/// Real-time monitoring and diagnostics for MeshCore mesh networks.
#[derive(Debug, Parser)]
#[command(version, about)]
struct Cli {
    /// The configuration file. Named here or in MESHVIEW_CORE_CONFIG it has to
    /// exist; otherwise ./config.toml or /etc/meshview-core/config.toml is read,
    /// the first that is there.
    #[arg(long, short, env = "MESHVIEW_CORE_CONFIG", global = true)]
    config: Option<PathBuf>,

    #[command(subcommand)]
    command: Option<Command>,
}

#[derive(Debug, Subcommand)]
enum Command {
    /// Ingest from MQTT and serve the web, in one process (the default).
    Run,
    /// Only ingest from MQTT into the database. The one process that writes.
    Ingest,
    /// Only serve the web, reading a database an ingester writes.
    Serve,
    /// Bring the database's schema up to date, and exit.
    Migrate,
    /// Copy the database to a file, consistently, even while it is in use. For a
    /// scheduler to run; the file must not exist yet.
    Backup {
        /// Where the copy goes.
        output: PathBuf,
    },
}

#[tokio::main]
async fn main() -> Result<()> {
    tracing_subscriber::fmt()
        .with_env_filter(EnvFilter::try_from_default_env().unwrap_or_else(|_| "info".into()))
        .init();

    let cli = Cli::parse();
    let command = cli.command.unwrap_or(Command::Run);

    // The commit, when it was built from a Git checkout, as the pages show it.
    let build = meshview_core::web::api::version::current();
    let revision = match build.git_revision_short {
        "unknown" => String::new(),
        revision => format!(" ({revision})"),
    };
    info!(
        "{} {}{revision} — free software under the AGPL, version 3 or later",
        env!("CARGO_PKG_NAME"),
        build.version,
    );

    let config = match &cli.config {
        Some(path) => Config::load(path, true)?,
        None => {
            let searched = config::SEARCHED.map(Path::new);
            let found = config::first_existing(&searched);
            Config::load(found.unwrap_or(searched[0]), false)?
        }
    };
    match config.source() {
        Some(path) => info!("configuration read from {}", path.display()),
        None => info!("no configuration file; using the defaults and the environment"),
    }
    let from_environment: Vec<&str> = config.environment_variables().collect();
    if !from_environment.is_empty() {
        info!(
            "settings from the environment: {}",
            from_environment.join(", ")
        );
    }

    match command {
        Command::Run => app::run(Role::Run, config).await,
        Command::Ingest => app::run(Role::Ingest, config).await,
        Command::Serve => app::run(Role::Serve, config).await,
        Command::Migrate => app::run(Role::Migrate, config).await,
        Command::Backup { output } => app::backup(&config, &output).await,
    }
}

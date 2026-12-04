//! Program entry point: parse a command, create shared services, and dispatch it.

mod cli;
mod commands;
mod core;
mod data;
mod game;
mod mods;
mod term;

use clap::Parser;
use cli::{Cli, Commands};
use core::config::{Paths, Result};
use std::sync::Arc;

#[tokio::main]
async fn main() {
    let cli = Cli::parse();
    // Everything the backend reports goes to the terminal.
    let sink: Arc<dyn core::report::Sink> = Arc::new(term::Terminal::default());
    if let Err(error) = core::report::scope(sink, run(cli)).await {
        eprintln!("Error: {error}");
        std::process::exit(1);
    }
}

async fn run(cli: Cli) -> Result<()> {
    let paths = Paths::new();
    if let Err(error) = data::migrate_mcui(&paths) {
        eprintln!("[!] {error}");
    }
    let client = core::http::build_http_client()?;
    match cli.command {
        Commands::Run(args) => commands::run::run(args, &client, &paths).await,
        Commands::Profile(action) => commands::profile::handle(action, &client, &paths).await,
        Commands::Mods(action) => commands::mods::handle(action, &paths),
        Commands::Account(action) => commands::account::handle(action, &client, &paths).await,
        Commands::Version(action) => commands::version::handle(action, &client, &paths).await,
        Commands::Verify { target } => core::verify::verify(&target, &client, &paths).await,
        Commands::Settings { memory, java } => {
            commands::settings::handle(&paths, memory.as_deref(), java.as_deref())
        }
        Commands::Server { version, output } => {
            commands::version::server(&client, &paths, &version, output).await
        }
    }
}

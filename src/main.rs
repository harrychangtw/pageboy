//! Pageboy: a browser harness that hands an agent a short menu instead of a page.

mod act;
mod browser;
mod config;
mod download;
mod host;
mod link;
mod locator;
mod mcp;
#[cfg(test)]
mod measure;
mod menu;
mod model;
mod motion;
mod paths;
mod pictures;
mod pointer;
mod proxy;
mod remote;
mod search;
mod session;
mod setup;
#[cfg(test)]
mod sizes;
mod snapshot;
mod tools;
mod upload;

use anyhow::Result;
use clap::{Parser, Subcommand};
use std::path::PathBuf;

#[derive(Parser)]
#[command(version, about = "A browser harness that hands an agent a short menu instead of a whole page")]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Serve the browser tools to an agent, over MCP on stdin and stdout
    Mcp {
        /// Use the browser of a computer that is connected with `pageboy connect`, instead of one here
        #[arg(long)]
        remote: bool,
    },
    /// Let an agent on a server use the browser on this computer, over SSH, until you disconnect
    Connect {
        /// The server, as you would give it to ssh. Its host key must be known already
        server: String,
        /// Where pageboy is on the server, if it isn't on the PATH there
        #[arg(long, default_value = "pageboy")]
        program: String,
    },
    /// The server's end of `pageboy connect`, which starts it
    #[command(hide = true)]
    RemoteListen,
    /// Let your browsers start this program for the extension
    Install {
        /// Only for the browser that keeps its data in this folder
        #[arg(long)]
        profile: Option<PathBuf>,
    },
    /// Check that every part is connected and working
    Doctor,
}

#[tokio::main]
async fn main() -> Result<()> {
    // Chrome can't pass a subcommand. It passes the extension's address instead.
    if std::env::args().nth(1).is_some_and(|a| a.starts_with("chrome-extension://")) {
        let result = host::run().await;
        if let Err(e) = &result {
            eprintln!("pageboy: {e:#}"); // Chrome keeps this in its own log
        }
        // Returning would wait for a read on stdin that may never end, and the
        // extension only reconnects once this process is gone.
        std::process::exit(result.is_err().into());
    }
    match Cli::parse().command {
        Command::Mcp { remote: false } => {
            let tools = tools::Tools::new(config::Config::load()?)?;
            mcp::run(mcp::Backend::Local(Box::new(tools.into()))).await
        }
        Command::Mcp { remote: true } => mcp::run(mcp::Backend::Remote(proxy::Proxy::default())).await,
        Command::Connect { server, program } => remote::connect(&server, &program).await,
        Command::RemoteListen => proxy::listen().await,
        Command::Install { profile } => setup::install(profile.as_deref()),
        Command::Doctor => setup::doctor().await,
    }
}

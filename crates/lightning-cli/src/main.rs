//! `lightning` command-line tools.
//!
//! Today it ships `lightning dev`: a small polling watcher that rebuilds and
//! restarts a bot whenever the project changes.

mod dev;

use clap::{Parser, Subcommand};

#[derive(Parser)]
#[command(
    name = "lightning",
    version,
    about = "Development tools for Lightning Discord bots",
    propagate_version = true
)]
struct Cli {
    #[command(subcommand)]
    command: Commands,
}

#[derive(Subcommand)]
enum Commands {
    /// Run the bot and restart it when files change.
    Dev(dev::DevArgs),
}

fn main() -> anyhow::Result<()> {
    match Cli::parse().command {
        Commands::Dev(args) => dev::run(args),
    }
}

#[cfg(test)]
mod tests {
    use clap::Parser;

    use super::{Cli, Commands};

    #[test]
    fn parses_dev_arguments_and_passthrough() {
        let cli = Cli::try_parse_from([
            "lightning",
            "dev",
            "--bin",
            "bot",
            "--features",
            "a,b",
            "--",
            "--port",
            "8080",
        ])
        .expect("valid arguments");

        let Commands::Dev(args) = cli.command;
        assert_eq!(args.bin.as_deref(), Some("bot"));
        assert_eq!(args.features, vec!["a".to_owned(), "b".to_owned()]);
        assert_eq!(args.args, vec!["--port".to_owned(), "8080".to_owned()]);
    }

    #[test]
    fn requires_a_dev_subcommand() {
        assert!(Cli::try_parse_from(["lightning"]).is_err());
    }
}

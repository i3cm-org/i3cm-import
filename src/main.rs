use std::path::PathBuf;
use std::process::ExitCode;

use clap::{Args, Parser, Subcommand};
use i3cm_import::scan::{ApplyOpts, Command, Env, run};

/// Import tools for i3cm.
#[derive(Parser)]
#[command(name = "i3cm-import", version, about)]
struct Cli {
    #[command(subcommand)]
    what: What,
}

#[derive(Subcommand)]
enum What {
    /// Scanned files into a scan source.
    #[command(subcommand)]
    Scan(ScanCmd),
}

#[derive(Args)]
struct ConfigArg {
    /// The configuration file (import.yaml).
    #[arg(long, value_name = "FILE")]
    config: PathBuf,
}

#[derive(Subcommand)]
enum ScanCmd {
    /// Check configuration, paths, kernel, upload path, module and scan source; writes nothing.
    Check(ConfigArg),
    /// Walk the source, compare with the target, write a report; writes nothing to the target.
    Simulate(ConfigArg),
    /// Upload and import new files, take over existing texts.
    Apply {
        #[command(flatten)]
        config: ConfigArg,
        /// Run although the report lists skipped files.
        #[arg(long)]
        accept_skips: bool,
        /// Try rejected entries again.
        #[arg(long)]
        retry_rejected: bool,
        /// Upload at most N files in this run.
        #[arg(long, value_name = "N")]
        max_files: Option<u64>,
        /// Upload at most N bytes in this run.
        #[arg(long, value_name = "N")]
        max_bytes: Option<u64>,
    },
}

fn main() -> ExitCode {
    let cli = Cli::parse();
    let home = std::env::var_os("HOME").map(PathBuf::from).unwrap_or_else(|| PathBuf::from("/"));
    let env = Env::system(home);
    let What::Scan(cmd) = cli.what;
    let (cmd, config) = match cmd {
        ScanCmd::Check(c) => (Command::Check, c.config),
        ScanCmd::Simulate(c) => (Command::Simulate, c.config),
        ScanCmd::Apply {
            config,
            accept_skips,
            retry_rejected,
            max_files,
            max_bytes,
        } => (
            Command::Apply(ApplyOpts {
                accept_skips,
                retry_rejected,
                max_files,
                max_bytes,
            }),
            config.config,
        ),
    };
    ExitCode::from(run(&env, &cmd, &config) as u8)
}

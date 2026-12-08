use std::path::PathBuf;
use std::process::ExitCode;

use clap::{Args, Parser, Subcommand};
use i3cm_import::common::Env;
use i3cm_import::{mail, scan};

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
    /// Mails from mirror trees into mailboxes.
    #[command(subcommand)]
    Mail(MailCmd),
}

#[derive(Args)]
struct ConfigArg {
    /// The configuration file (import.yaml).
    #[arg(long, value_name = "FILE")]
    config: PathBuf,
}

#[derive(Args)]
struct Rehash {
    /// Ignore the hash cache of the state and read every file again.
    #[arg(long)]
    rehash: bool,
}

#[derive(Subcommand)]
enum ScanCmd {
    /// Check configuration, paths, kernel, upload path, module and scan source; writes nothing.
    Check(ConfigArg),
    /// Walk the source, compare with the target, write a report; writes nothing to the target.
    Simulate {
        #[command(flatten)]
        config: ConfigArg,
        #[command(flatten)]
        rehash: Rehash,
    },
    /// Upload and import new files, take over existing texts.
    Apply {
        #[command(flatten)]
        config: ConfigArg,
        #[command(flatten)]
        rehash: Rehash,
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

#[derive(Subcommand)]
enum MailCmd {
    /// Check configuration, paths, mapping, kernel, upload path, module and mailboxes; writes nothing.
    Check {
        #[command(flatten)]
        config: ConfigArg,
        /// Dry run of freezing the mails of the tenant (mail:freezeStock with dryRun): prints numbers
        /// only, changes nothing; needs --max-freeze and, in the tenant, the right to freeze.
        #[arg(long)]
        freeze_preview: bool,
        /// With --freeze-preview: at most N mails of the tenant are checked in this run.
        #[arg(long, value_name = "N")]
        max_freeze: Option<u64>,
    },
    /// Walk the mirrors, compare with the target, write the count report and the mapping table.
    Simulate {
        #[command(flatten)]
        config: ConfigArg,
        #[command(flatten)]
        rehash: Rehash,
        /// Key table with the duplicate key of each original (five tab-separated fields).
        #[arg(long, value_name = "FILE")]
        keys: Option<PathBuf>,
        /// Label of the key table for the report (for example the version of the producing tool).
        #[arg(long, value_name = "TEXT", requires = "keys")]
        keys_label: Option<String>,
        /// Walk only this account (the first directory level below a mirror), in every mirror.
        #[arg(long, value_name = "ACCOUNT")]
        only: Option<String>,
    },
    /// Upload and import new mails (needs an approved mapping).
    Apply {
        #[command(flatten)]
        config: ConfigArg,
        #[command(flatten)]
        rehash: Rehash,
        /// Key table, as for simulate.
        #[arg(long, value_name = "FILE")]
        keys: Option<PathBuf>,
        /// Upload predicted duplicates too and leave the decision to the kernel.
        #[arg(long)]
        upload_all: bool,
        /// Run although the report lists skipped mails.
        #[arg(long)]
        accept_skips: bool,
        /// Try rejected mails again.
        #[arg(long)]
        retry_rejected: bool,
        /// Upload at most N mails in this run.
        #[arg(long, value_name = "N")]
        max_mails: Option<u64>,
        /// Upload at most N bytes in this run.
        #[arg(long, value_name = "N")]
        max_bytes: Option<u64>,
        /// Walk and import only this account (the first directory level below a mirror), in every
        /// mirror; needs a simulate report made with the same --only.
        #[arg(long, value_name = "ACCOUNT")]
        only: Option<String>,
        /// Import no mail; only carry archive PDFs over to mails imported earlier.
        #[arg(long, conflicts_with = "upload_all")]
        archive_only: bool,
        /// With --archive-only: freeze the mails of the tenant with mail:freezeStock (kernel 0.12),
        /// so that archive PDFs can be carried over to them. Needs --max-freeze and
        /// approval.freeze_stock in the configuration.
        #[arg(long, long_help = FREEZE_STOCK_HELP)]
        freeze_stock: bool,
        /// With --freeze-stock (required there): at most N mails of the tenant are checked by
        /// freezeStock in this run; --max-mails still counts the archive PDFs carried over.
        #[arg(long, value_name = "N")]
        max_freeze: Option<u64>,
        /// Work only on the mails and archive PDFs of a pending list (mail-pending-*.jsonl of a
        /// simulate); rejected ones among them are tried again.
        #[arg(long, value_name = "FILE", conflicts_with = "freeze_stock")]
        pending: Option<PathBuf>,
    },
    /// Texts already made for mail attachments, attached to the attachment documents.
    #[command(subcommand)]
    Texts(TextsCmd),
}

/// The long help of `--freeze-stock`: what the operation does, in the words of the documentation.
const FREEZE_STOCK_HELP: &str = concat!(
    "With --archive-only: freeze the mails of the tenant with mail:freezeStock (kernel 0.12), so that archive PDFs can be ",
    "carried over to them. Needs --max-freeze <N> greater than 0 in every run and approval.freeze_stock.by and .date in ",
    "the configuration (the approval of the mapping does not cover it). ",
    i3cm_import::freeze_effects!()
);

#[derive(Args)]
struct TextsCommon {
    #[command(flatten)]
    config: ConfigArg,
    #[command(flatten)]
    rehash: Rehash,
    /// Key table, as for mail simulate: finds mails that another importer brought into the target.
    #[arg(long, value_name = "FILE")]
    keys: Option<PathBuf>,
    /// Only this account (the first directory level below a mirror), in every mirror.
    #[arg(long, value_name = "ACCOUNT")]
    only: Option<String>,
}

#[derive(Subcommand)]
enum TextsCmd {
    /// Pair attachment files with attachment documents and count; writes nothing to the target.
    Simulate(TextsCommon),
    /// Send the texts to the attachment documents that have none (needs a fresh simulate report).
    Apply {
        #[command(flatten)]
        common: TextsCommon,
        /// Send rejected texts again.
        #[arg(long)]
        retry_rejected: bool,
        /// Send at most N texts in this run (the first run needs a bound).
        #[arg(long, value_name = "N")]
        max_docs: Option<u64>,
        /// Send at most N bytes of Markdown in this run.
        #[arg(long, value_name = "N")]
        max_bytes: Option<u64>,
        /// Work only on the attachments of the mails of a pending list (mail-texts-pending-*.jsonl
        /// of a texts simulate); rejected texts among them are sent again.
        #[arg(long, value_name = "FILE")]
        pending: Option<PathBuf>,
    },
}

fn main() -> ExitCode {
    let cli = Cli::parse();
    let home = std::env::var_os("HOME").map(PathBuf::from).unwrap_or_else(|| PathBuf::from("/"));
    let mut env = Env::system(home);
    let code = match cli.what {
        What::Scan(cmd) => {
            let (cmd, config) = match cmd {
                ScanCmd::Check(c) => (scan::Command::Check, c.config),
                ScanCmd::Simulate { config, rehash } => {
                    env.rehash = rehash.rehash;
                    (scan::Command::Simulate, config.config)
                }
                ScanCmd::Apply {
                    config,
                    rehash,
                    accept_skips,
                    retry_rejected,
                    max_files,
                    max_bytes,
                } => {
                    env.rehash = rehash.rehash;
                    (
                        scan::Command::Apply(scan::ApplyOpts {
                            accept_skips,
                            retry_rejected,
                            max_files,
                            max_bytes,
                        }),
                        config.config,
                    )
                }
            };
            scan::run(&env, &cmd, &config)
        }
        What::Mail(cmd) => {
            let (cmd, config) = match cmd {
                MailCmd::Check {
                    config,
                    freeze_preview,
                    max_freeze,
                } => (mail::Command::CheckWith(mail::CheckOpts { freeze_preview, max_freeze }), config.config),
                MailCmd::Texts(TextsCmd::Simulate(c)) => {
                    env.rehash = c.rehash.rehash;
                    (
                        mail::Command::TextsSimulate(mail::TextsOpts {
                            keys: c.keys,
                            only: c.only,
                            ..Default::default()
                        }),
                        c.config.config,
                    )
                }
                MailCmd::Texts(TextsCmd::Apply {
                    common: c,
                    retry_rejected,
                    max_docs,
                    max_bytes,
                    pending,
                }) => {
                    env.rehash = c.rehash.rehash;
                    (
                        mail::Command::TextsApply(mail::TextsOpts {
                            keys: c.keys,
                            only: c.only,
                            retry_rejected,
                            max_docs,
                            max_bytes,
                            pending,
                        }),
                        c.config.config,
                    )
                }
                MailCmd::Simulate {
                    config,
                    rehash,
                    keys,
                    keys_label,
                    only,
                } => {
                    env.rehash = rehash.rehash;
                    (mail::Command::Simulate(mail::SimulateOpts { keys, keys_label, only }), config.config)
                }
                MailCmd::Apply {
                    config,
                    rehash,
                    keys,
                    upload_all,
                    accept_skips,
                    retry_rejected,
                    max_mails,
                    max_bytes,
                    only,
                    archive_only,
                    freeze_stock,
                    max_freeze,
                    pending,
                } => {
                    env.rehash = rehash.rehash;
                    (
                        mail::Command::Apply(mail::ApplyOpts {
                            keys,
                            upload_all,
                            accept_skips,
                            retry_rejected,
                            max_mails,
                            max_bytes,
                            archive_only,
                            only,
                            freeze_stock,
                            max_freeze,
                            pending,
                        }),
                        config.config,
                    )
                }
            };
            mail::run(&env, &cmd, &config)
        }
    };
    ExitCode::from(code as u8)
}

#[cfg(test)]
mod tests {
    use super::*;
    use clap::CommandFactory;

    /// The help of `--freeze-stock` names every effect of the operation.
    #[test]
    fn freeze_stock_help_names_the_effects() {
        let mut cmd = Cli::command();
        let apply = cmd.find_subcommand_mut("mail").unwrap().find_subcommand_mut("apply").unwrap();
        let help = apply.render_long_help().to_string();
        let flat: String = help.split_whitespace().collect::<Vec<_>>().join(" ");
        for effect in [
            "all mails of the tenant",
            "cannot be undone",
            "received and sent mails",
            "IMAP drone",
            "deletes deposits (mail:Deposit) in the state preview and confirmed",
            "sets deposits in the state queued to failed",
            "sets waitsFor",
            "mail-work/tnef",
            "tnefStatus of waiting attachments to skipped",
            "opens an archive task for every frozen mail without an archive PDF",
            "Junk, Trash and Drafts are left out",
            "--max-freeze",
            "approval.freeze_stock",
        ] {
            assert!(flat.contains(effect), "help lacks: {effect}");
        }
        assert!(flat.contains(&i3cm_import::mail::freeze::EFFECTS.split_whitespace().collect::<Vec<_>>().join(" ")));
    }
}

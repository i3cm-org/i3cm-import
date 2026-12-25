//! The program's own error codes: each with a fixed, data-free explanation and remedy.
//!
//! `docs/agent-guide.md` lists every code of [`CODES`]; a test keeps both in step.

use std::fmt;

/// What `mail:freezeStock` does beyond freezing the tool's own mails: the text of the help of
/// `--freeze-stock`, of the operator documentation and of `archive.freeze_not_approved`.
#[macro_export]
macro_rules! freeze_effects {
    () => {
        "freezeStock acts on all mails of the tenant that the account can read, and cannot be undone: \
         it freezes received and sent mails, also those of the IMAP drone and of other imports, with their attachments, embedded mails and deposits; \
         it deletes deposits (mail:Deposit) in the state preview and confirmed and sets deposits in the state queued to failed; \
         on received mails with a TNEF attachment waiting it sets waitsFor and moves the attachments to the work room mail-work/tnef \
         (these mails freeze only after the TNEF worker reported), and on sent mails it sets tnefStatus of waiting attachments to skipped; \
         it opens an archive task for every frozen mail without an archive PDF; \
         mails in Junk, Trash and Drafts are left out."
    };
}

/// How a code ends a run.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Severity {
    /// Exit code 2: configuration, overlap, precondition or check failed; nothing was written.
    Exit2,
    /// Exit code 3: the run stopped; the state is valid.
    Exit3,
    /// Reported, the run goes on.
    Warning,
    /// Recorded in the `errors` list of a report (blocks `apply` through `apply.report_errors`).
    ReportError,
}

impl Severity {
    pub fn exit_code(self) -> i32 {
        match self {
            // a report error never ends a command by itself (it is written to the report and
            // blocks `apply` through `apply.report_errors`); 2 applies only should one ever be
            // raised as a failure
            Severity::Exit2 | Severity::ReportError => 2,
            Severity::Exit3 => 3,
            Severity::Warning => 0,
        }
    }
}

/// One entry of the table.
#[derive(Debug)]
pub struct Code {
    pub id: &'static str,
    pub severity: Severity,
    pub explanation: &'static str,
    pub remedy: &'static str,
}

use Severity::*;

/// Every own code. Explanations name no data; the only placeholders are a key path or a line number,
/// which the log adds after the text.
pub const CODES: &[Code] = &[
    Code {
        id: "config.invalid",
        severity: Exit2,
        explanation: "The configuration violates the schema (the key path is named).",
        remedy: "Correct the named key.",
    },
    Code {
        id: "config.overlap",
        severity: Exit2,
        explanation: "An output path (state_dir, report_dir) and a source path overlap.",
        remedy: "Choose state_dir and report_dir outside every source and text directory.",
    },
    Code {
        id: "config.token_mode",
        severity: Exit2,
        explanation: "The token file is readable or writable by group or others.",
        remedy: "Set the mode of the token file to 600.",
    },
    Code {
        id: "config.token_missing",
        severity: Exit2,
        explanation: "The token file does not exist, cannot be read or is empty.",
        remedy: "Create the token file (one line) or correct target.token_file.",
    },
    Code {
        id: "config.ca_unusable",
        severity: Exit2,
        explanation: "The file named by target.ca_file cannot be read or holds no usable PEM certificate.",
        remedy: "Point target.ca_file to the PEM file of the root certificate that signed the server's certificate.",
    },
    Code {
        id: "config.map_ambiguous",
        severity: Exit2,
        explanation: "Two equally specific map lines match the same folder.",
        remedy: "Make one of the lines more specific.",
    },
    Code {
        id: "config.map_unused",
        severity: Warning,
        explanation: "A map line matches no folder.",
        remedy: "Check the line.",
    },
    Code {
        id: "source.unreadable",
        severity: Exit2,
        explanation: "A source or text directory cannot be read.",
        remedy: "Check the path and the permissions of the account running the tool.",
    },
    Code {
        id: "target.unreachable",
        severity: Exit2,
        explanation: "The server does not answer.",
        remedy: "Check target.server and the network.",
    },
    Code {
        id: "target.kernel_too_old",
        severity: Exit2,
        explanation: "The kernel is older than 0.11.0.",
        remedy: "Upgrade the target kernel.",
    },
    Code {
        id: "target.wrong_tenant",
        severity: Exit2,
        explanation: "The token belongs to another tenant than target.tenant.",
        remedy: "Correct the token or target.tenant.",
    },
    Code {
        id: "target.module_missing",
        severity: Exit2,
        explanation: "A required module is not active or lacks a required operation.",
        remedy: "Have the module activated in the tenant.",
    },
    Code {
        id: "target.source_not_readable",
        severity: Exit2,
        explanation: "The object at target.source cannot be read by this account, or takes no documents of dms:import: it is neither an inbound channel (dms:Channel) nor, with dms before 0.6, a scan source (dms:ScanSource).",
        remedy: "Have the account entered as a reader of the channel or scan source; check target.source.",
    },
    Code {
        id: "target.channel_closed",
        severity: Exit2,
        explanation: "The inbound channel is paused or retired and takes no documents.",
        remedy: "Have a paused channel activated again in the target and repeat the command; for a retired channel set target.source to the channel that replaces it.",
    },
    Code {
        id: "import.maybe_stored",
        severity: Warning,
        explanation: "An earlier import of this file ended without an answer, and a document with the same content now lies in another room: it may be the imported one, moved since. The file is not sent, the entry is rejected.",
        remedy: "Look for the document in the target. If the file is missing there, send it with --retry-rejected.",
    },
    Code {
        id: "texts.document_gone",
        severity: Warning,
        explanation: "A dms:render request succeeded with the mark document_gone: the document was deleted, or (from dms 0.7 on) lies where this account cannot read it. No text was stored.",
        remedy: "Check whether the document still exists and the account may read it, then send the text with --retry-rejected.",
    },
    Code {
        id: "texts.ambiguous_document",
        severity: Warning,
        explanation: "An earlier import of this file ended without an answer, and several documents in the source room have its content. Which one this tool created cannot be told, so no text is sent.",
        remedy: "Look at the documents in the target. Delete the surplus ones or add the text by hand; when one is left, --retry-rejected sends the text to it.",
    },
    Code {
        id: "target.source_room_unknown",
        severity: Exit2,
        explanation: "The room of the channel or scan source cannot be determined unambiguously.",
        remedy: "Set target.source_room.",
    },
    Code {
        id: "target.mailbox_not_readable",
        severity: Exit2,
        explanation: "A mailbox cannot be read by this account or is not a mailbox.",
        remedy: "Have the account entered as a reader of the mailbox.",
    },
    Code {
        id: "upload.unsupported_kernel",
        severity: Exit3,
        explanation: "The kernel offers no upload path this version of the tool knows.",
        remedy: "Upgrade the tool to a version that supports the kernel's upload path.",
    },
    Code {
        id: "upload.param_unknown",
        severity: Exit3,
        explanation: "The kernel uses upload tickets, but target.ticket_param is not set and the module does not settle the parameter name (scans: dms from 0.5.0 on; mails: always needs target.ticket_param).",
        remedy: "Ask the module maintainers for the parameter name and set target.ticket_param.",
    },
    Code {
        id: "upload.bad_address",
        severity: Exit3,
        explanation: "The upload address named by the kernel is not http or https, not on the host of target.server, or not an upload path of a tenant.",
        remedy: "Make the kernel's public address use the host of target.server, or set target.server to the host the kernel names.",
    },
    Code {
        id: "config.ticket_param_old_module",
        severity: Warning,
        explanation: "target.ticket_param is set, but the dms module names a version before 0.5.0, which does not take pickup tickets.",
        remedy: "Check the dms version in the tenant; imports will likely be rejected until it is upgraded.",
    },
    Code {
        id: "state.locked",
        severity: Exit2,
        explanation: "Another run holds the state.",
        remedy: "Wait for the other run to end.",
    },
    Code {
        id: "state.io",
        severity: Exit3,
        explanation: "The state or a report could not be read or written.",
        remedy: "Check free space and the permissions of state_dir and report_dir.",
    },
    Code {
        id: "state.mismatch",
        severity: Exit2,
        explanation: "The state belongs to another kind, tenant or target.",
        remedy: "Use a separate state_dir per target.",
    },
    Code {
        id: "apply.no_report",
        severity: Exit2,
        explanation: "There is no simulate report for this configuration.",
        remedy: "Run simulate again.",
    },
    Code {
        id: "apply.report_stale",
        severity: Exit2,
        explanation: "The latest simulate report is older than limits.report_max_age_h.",
        remedy: "Run simulate again.",
    },
    Code {
        id: "apply.report_errors",
        severity: Exit2,
        explanation: "The latest simulate report (or this run's snapshot) contains errors.",
        remedy: "Resolve the errors, then run simulate again.",
    },
    Code {
        id: "apply.skips",
        severity: Exit2,
        explanation: "The simulate report contains skipped files.",
        remedy: "Review the skipped files, then pass --accept-skips.",
    },
    Code {
        id: "apply.drift",
        severity: Exit2,
        explanation: "The source changed more than limits.drift_percent allows since the report.",
        remedy: "Run simulate again.",
    },
    Code {
        id: "apply.open_uploads",
        severity: Exit3,
        explanation: "Too many open uploads of the account (own count or refusal by the kernel).",
        remedy: "Wait for the kernel's upload expiry (default 24 h) or use a kernel that can delete uploads or release tickets (0.12.7 and later).",
    },
    Code {
        id: "apply.text_race",
        severity: Exit3,
        explanation: "Five times in a row a freshly created document already had a text.",
        remedy: "Coordinate with the operator of the rendering drones, then start again.",
    },
    Code {
        id: "apply.rejected_in_a_row",
        severity: Exit3,
        explanation: "Ten entries (or three access denials) in a row were rejected.",
        remedy: "Clear up the cause from the first error_id in the log.",
    },
    Code {
        id: "apply.first_run_unbounded",
        severity: Exit2,
        explanation: "First mail run into a mailbox without a limit.",
        remedy: "Start with a small --max-mails.",
    },
    Code {
        id: "keys.invalid",
        severity: Exit2,
        explanation: "A line of the key table is malformed (the line number is named), or the table is larger than 2 GiB.",
        remedy: "Generate the key table again.",
    },
    Code {
        id: "mail.mapping_not_approved",
        severity: Exit2,
        explanation: "The folder mapping is not approved.",
        remedy: "Set approval after the owner's decision.",
    },
    Code {
        id: "mail.mapping_changed",
        severity: Exit2,
        explanation: "The folder mapping differs from the approved one.",
        remedy: "Have the changed mapping approved and set approval.map_sha256.",
    },
    Code {
        id: "snapshot.no_room",
        severity: ReportError,
        explanation: "A document of the target snapshot has no room.",
        remedy: "Report it to the kernel maintainers; the classification cannot be trusted.",
    },
    Code {
        id: "source.dir_unreadable",
        severity: ReportError,
        explanation: "A directory below a source root cannot be read.",
        remedy: "Check the permissions of the account running the tool.",
    },
    Code {
        id: "response.malformed",
        severity: Exit3,
        explanation: "A successful kernel answer had an unexpected form (not JSON, a missing field, or cut off).",
        remedy: "Check that the server runs a supported kernel version; report the log line to the kernel maintainers.",
    },
    Code {
        id: "snapshot.malformed",
        severity: ReportError,
        explanation: "A list or batch answer of the target snapshot had an unexpected form or paged inconsistently; the snapshot is incomplete.",
        remedy: "Repeat simulate; if it stays, report it to the kernel maintainers.",
    },
    Code {
        id: "snapshot.no_hash",
        severity: ReportError,
        explanation: "A document in the room of the channel or scan source has no content hash (neither content.sha256 nor the attribute contentHash).",
        remedy: "Have the document clarified in the target; without the hash duplicates cannot be ruled out.",
    },
    Code {
        id: "apply.open_in_a_row",
        severity: Exit3,
        explanation: "Five texts in a row were left open (still in progress or an idempotency conflict).",
        remedy: "Wait for the kernel to finish the pending requests, then start again; check the first error_id in the log.",
    },
    Code {
        id: "apply.locked_in_a_row",
        severity: Exit3,
        explanation: "Five documents in a row stayed locked by another account after the retries.",
        remedy: "Coordinate with the operator of the rendering drones, then start again.",
    },
    Code {
        id: "texts.render_contract_unknown",
        severity: Exit2,
        explanation: "Texts are configured, but the dms module names no version, or one whose dms:render contract this tool does not know (known: releases 0.4.x to 0.7.x and their release candidates x.y.z-rc.N, and the alpha and beta versions of 0.7; other pre-releases such as 0.6.0-alpha.1 are refused, their contract may differ).",
        remedy: "Check the dms version with check. Import without texts: remove texts.sources and run simulate again; a later run with text sources attaches the texts to the documents this tool created. Or use a tool version that knows the contract.",
    },
    Code {
        id: "config.kind_folder_mismatch",
        severity: Exit2,
        explanation: "The target folder of an imported folder does not fit the kind of its map line: kind trash, junk or drafts needs the folder Trash, Junk or Drafts, kind normal none of them (the module freezes mails by the folder name). A warning in check and simulate; mail apply on the ticket path stops.",
        remedy: "In a map line without * in the folder part, set folder; otherwise add an own, more specific line for the folder with folder and kind. A new line changes map_sha256 and needs a new approval.",
    },
    Code {
        id: "apply.no_date_limit",
        severity: Exit3,
        explanation: "The number of mails rejected with mail.no_date in this run reached limits.max_no_date.",
        remedy: "Clear up why the mails have no date lines (for example drafts, or a module version that drops every date); adjust limits.max_no_date.",
    },
    Code {
        id: "skipped.original_too_large",
        severity: Warning,
        explanation: "The original of a mail is larger than limits.max_original_bytes and limits.max_large_original_bytes: the mail is not imported. It is listed under not_imported.mails_too_large and the run ends with exit code 1. Only below mail module 0.14: from 0.14 on, on the ticket path, the module takes originals of any size and no mail is left out for its size.",
        remedy: "Set limits.max_large_original_bytes so that the mail goes as a large mail (original, stripped copy and large parts), or upgrade the mail module to 0.14; run simulate again, then apply with --pending.",
    },
    Code {
        id: "skipped.archive_pdf_too_large",
        severity: Warning,
        explanation: "An archive PDF is larger than 16 MiB: it is not carried over. It is listed under not_imported.archive_pdfs_too_large and the run ends with exit code 1. Only below mail module 0.15: from 0.15 on, on the ticket path, archive PDFs of any size are carried over.",
        remedy: "Keep the file; have the archive PDF made by the target's archive worker, or carry it over once the target takes files of this size (mail module 0.15).",
    },
    Code {
        id: "skipped.text_too_large",
        severity: Warning,
        explanation: "A text response file is larger than texts.attachments.max_response_bytes: the text is not taken. It is listed under not_imported.texts_too_large and the run ends with exit code 1.",
        remedy: "Raise texts.attachments.max_response_bytes (at most 16 MiB), or leave the text to the target's text drones.",
    },
    Code {
        id: "archive.task_unreadable",
        severity: Warning,
        explanation: "Three times in a row the archive task of a frozen mail (from mail 0.16 on: the archive PDFs of a mail) could not be read: the archive step ends for this run (the run goes on and ends with exit code 1).",
        remedy: "Have mail:archiverRead assigned to the account on the room mail (from mail 0.16 on: mail:importer in the room of the mailbox), then run --archive-only again.",
    },
    Code {
        id: "archive.worker_race",
        severity: Warning,
        explanation: "Five times in a row an archive PDF was already stored when this tool sent its own: an archive worker runs on the tenant. The archive step ends for this run (the run goes on and ends with exit code 1).",
        remedy: "Have the archive worker on the tenant stopped, then run --archive-only again.",
    },
    Code {
        id: "archive.freeze_unsupported",
        severity: Exit2,
        explanation: "--freeze-stock needs --archive-only, the ticket path (kernel 0.12) and a mail module with the operation freezeStock; the preview needs freezeStock with dryRun. From mail 0.16 on (context mail-0.16) the module freezes its mails itself, last, and both switches are refused.",
        remedy: "Use --freeze-stock only with --archive-only against a mail module before 0.16 that offers freezeStock; from 0.16 on leave the switch out.",
    },
    Code {
        id: "archive.freeze_unbounded",
        severity: Exit2,
        explanation: "--freeze-stock and --freeze-preview need --max-freeze greater than 0 in every run.",
        remedy: "Give --max-freeze greater than 0.",
    },
    Code {
        id: "archive.freeze_not_approved",
        severity: Exit2,
        explanation: concat!(
            "approval.freeze_stock.by or .date is empty: the approval of the mapping does not cover freezing the holding. ",
            crate::freeze_effects!()
        ),
        remedy: "After the owner of the mails decided that this account freezes the holding, set approval.freeze_stock.by and .date.",
    },
    Code {
        id: "archive.freeze_denied",
        severity: Exit2,
        explanation: "freezeStock answered rights.denied to the preview: the account lacks the right to freeze the mails of the tenant.",
        remedy: "Have mail:mailboxAdmin assigned to the account for a limited time, run the preview, then have it withdrawn.",
    },
    Code {
        id: "archive.dry_run_unconfirmed",
        severity: Exit3,
        explanation: "An answer of the freezeStock preview did not confirm dryRun: true; it counts as a real run. The context names how many mails may have been frozen at most.",
        remedy: "Repeat nothing; clear up the version of the mail module with its operator and report it.",
    },
    Code {
        id: "texts.frozen_not_derivable",
        severity: Exit3,
        explanation: "dms:render answered object.frozen three times in a row: the text cannot be written to frozen documents (it is not declared derived in the target, or the account lacks derive).",
        remedy: "Have a profile with derive on the room of the documents assigned to the account, and check the dms version; the texts stay open and the next run sends them again.",
    },
];

/// The table entry of an own code.
pub fn lookup(id: &str) -> Option<&'static Code> {
    CODES.iter().find(|c| c.id == id)
}

/// A failure that ends a command: an own code (or a kernel `error_id` for "everything stops"),
/// with the exit code and at most a key path or line number as context. Never data.
#[derive(Clone, PartialEq, Eq)]
pub struct Fail {
    pub code: String,
    pub exit: i32,
    /// Key path of the configuration, line number, or the names of overlapping keys.
    pub context: Option<String>,
    pub http: Option<u16>,
}

impl Fail {
    /// A failure with an own code; the exit code comes from the table.
    pub fn new(code: &str) -> Self {
        let exit = lookup(code).map(|c| c.severity.exit_code()).unwrap_or(3);
        Fail {
            code: code.to_string(),
            exit,
            context: None,
            http: None,
        }
    }
    /// A stop caused by the kernel (exit code 3), e.g. "everything stops" or exhausted retries.
    pub fn halt(code: &str, http: Option<u16>) -> Self {
        Fail {
            code: code.to_string(),
            exit: 3,
            context: None,
            http,
        }
    }
    pub fn at(mut self, context: impl Into<String>) -> Self {
        self.context = Some(context.into());
        self
    }
}

impl fmt::Debug for Fail {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Fail({}, exit {}", self.code, self.exit)?;
        if let Some(c) = &self.context {
            write!(f, ", {c}")?;
        }
        if let Some(h) = self.http {
            write!(f, ", http {h}")?;
        }
        write!(f, ")")
    }
}

impl fmt::Display for Fail {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        fmt::Debug::fmt(self, f)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn codes_unique_and_complete() {
        let mut ids: Vec<_> = CODES.iter().map(|c| c.id).collect();
        ids.sort();
        let n = ids.len();
        ids.dedup();
        assert_eq!(n, ids.len());
        for c in CODES {
            assert!(!c.explanation.is_empty() && !c.remedy.is_empty(), "{}", c.id);
        }
    }
}

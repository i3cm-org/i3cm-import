//! The form of a `dms:render` request, chosen by the `dms` version the kernel names.
//!
//! `dms` 0.4.x takes `md` and `mdplain`; `dms` 0.5.x and 0.6.x refuse `mdplain`, derives it itself and
//! requires the `contentHash` of the document as read. Any other version is not guessed.

use serde_json::{Map, Value, json};

use crate::api::version_triple;
use crate::common::KernelFound;

/// The request form of `dms:render`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Form {
    /// `dms` 0.4.x: `md` and `mdplain`, no `contentHash`.
    V04,
    /// `dms` 0.5.x and 0.6.x: `md` and `contentHash`, no `mdplain`.
    V05,
}

impl Form {
    pub fn label(self) -> &'static str {
        match self {
            Form::V04 => "dms-0.4",
            Form::V05 => "dms-0.5",
        }
    }
}

/// The form for the `dms` version the kernel names. A kernel 0.11 that names no module versions
/// carries `dms` 0.4.x; otherwise only 0.4.x, 0.5.x and 0.6.x are known.
pub(crate) fn form_of(found: &KernelFound) -> Option<Form> {
    let named = found.modules.iter().find(|m| m.name == "dms" && m.active).and_then(|m| m.version.clone());
    // a plain release `x.y.z` (optionally with a leading `v`) or a release candidate `x.y.z-rc.N` of
    // it, which carries the contract of its release; other pre-releases and builds with a suffix are
    // not guessed
    let digits = |p: &str| !p.is_empty() && p.chars().all(|c| c.is_ascii_digit());
    let release = |v: &str| -> Option<String> {
        let core = v.strip_prefix('v').unwrap_or(v);
        let (core, pre) = match core.split_once('-') {
            Some((c, p)) => (c, Some(p)),
            None => (core, None),
        };
        if let Some(p) = pre
            && !p.strip_prefix("rc.").is_some_and(digits)
        {
            return None;
        }
        let parts: Vec<&str> = core.split('.').collect();
        (parts.len() == 3 && parts.iter().all(|p| digits(p))).then(|| core.to_string())
    };
    let named = match named {
        Some(v) => Some(release(&v)?),
        None => None,
    };
    match named.as_deref().and_then(version_triple) {
        Some((0, 4, _)) => Some(Form::V04),
        Some((0, 5 | 6, _)) => Some(Form::V05),
        Some(_) => None,
        None if named.is_none() && matches!(found.kernel.triple(), Some((0, 11, _))) => Some(Form::V04),
        None => None,
    }
}

/// What a render request carries besides the form.
pub(crate) struct Text<'a> {
    pub id: &'a str,
    pub stage: &'a str,
    pub tool: &'a str,
    pub tool_version: Option<&'a str>,
    pub md: &'a str,
    pub note: &'a str,
    /// SHA-256 (hex) of the document's content as read.
    pub content_sha256: &'a str,
}

/// The body of `dms:render` with `outcome: ok` in the given form.
pub(crate) fn body(form: Form, t: &Text<'_>) -> Value {
    let mut m = Map::new();
    m.insert("id".into(), json!(t.id));
    m.insert("stage".into(), json!(t.stage));
    m.insert("outcome".into(), json!("ok"));
    m.insert("tool".into(), json!(t.tool));
    if let Some(v) = t.tool_version {
        m.insert("toolVersion".into(), json!(v));
    }
    m.insert("chars".into(), json!(t.md.chars().count()));
    m.insert("md".into(), json!(t.md));
    m.insert("note".into(), json!(t.note));
    match form {
        Form::V04 => {
            m.insert("mdplain".into(), json!(i3cm_text::to_mdplain(t.md)));
        }
        Form::V05 => {
            m.insert("contentHash".into(), json!(format!("sha256:{}", t.content_sha256)));
        }
    }
    Value::Object(m)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::api::{KernelVersion, ModuleInfo};

    fn found(kernel: &str, dms: Option<&str>) -> KernelFound {
        KernelFound {
            kernel: KernelVersion {
                version: kernel.into(),
                revision: String::new(),
            },
            tickets: false,
            delete: false,
            modules: vec![ModuleInfo {
                name: "dms".into(),
                active: true,
                operations: vec!["render".into()],
                version: dms.map(str::to_string),
            }],
        }
    }

    #[test]
    fn form_by_version() {
        assert_eq!(form_of(&found("0.11.0", None)), Some(Form::V04));
        assert_eq!(form_of(&found("0.12.0", None)), None);
        assert_eq!(form_of(&found("0.12.0", Some("0.4.3"))), Some(Form::V04));
        assert_eq!(form_of(&found("0.12.0", Some("0.5.0"))), Some(Form::V05));
        assert_eq!(form_of(&found("0.12.0", Some("0.6.0"))), Some(Form::V05));
        assert_eq!(form_of(&found("0.12.0", Some("0.7.0"))), None);
        assert_eq!(form_of(&found("0.12.0", Some("0.6.0-alpha.5"))), None);
        assert_eq!(form_of(&found("0.12.0", Some("x"))), None);
        assert_eq!(form_of(&found("0.12.0", Some("0.5.0-rc1"))), None);
        assert_eq!(form_of(&found("0.12.0", Some("0.5.0-rc.1"))), Some(Form::V05));
        assert_eq!(form_of(&found("0.12.0", Some("v0.5.0-rc.12"))), Some(Form::V05));
        assert_eq!(form_of(&found("0.12.0", Some("0.5.0-alpha.1"))), None);
        assert_eq!(form_of(&found("0.12.0", Some("0.5.0-rc."))), None);
        assert_eq!(form_of(&found("0.12.0", Some("0.5.0-rc.1-dirty"))), None);
        assert_eq!(form_of(&found("0.12.0", Some("0.6.0-rc.1"))), Some(Form::V05));
        assert_eq!(form_of(&found("0.12.0", Some("0.5.1-dirty"))), None);
        assert_eq!(form_of(&found("0.12.0", Some("v0.5.2"))), Some(Form::V05));
    }

    #[test]
    fn bodies() {
        let t = Text {
            id: "d",
            stage: "docling",
            tool: "t",
            tool_version: None,
            md: "# A\n\nb",
            note: "imported",
            content_sha256: "ab",
        };
        let a = body(Form::V04, &t);
        assert!(a.get("mdplain").is_some() && a.get("contentHash").is_none() && a.get("toolVersion").is_none());
        let b = body(Form::V05, &t);
        assert!(b.get("mdplain").is_none());
        assert_eq!(b["contentHash"], "sha256:ab");
        assert_eq!(b["chars"], 6);
    }
}

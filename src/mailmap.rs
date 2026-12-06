//! The folder → mailbox mapping: which line of `map` applies to a folder, and what follows from
//! it (mapped, skipped, excluded by `include`, or not mapped).

use crate::config::{Include, MapLine};
use crate::errors::Fail;

/// What the mapping says about a folder.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum FolderState {
    /// Imported through the line with this index.
    Mapped(usize),
    /// A `skip` line.
    Skip(usize),
    /// A line whose kind (`trash`, `junk`, `drafts`) is not switched on in `include`.
    Excluded(usize),
    /// No line matches.
    Unmapped,
}

impl FolderState {
    pub fn label(&self) -> &'static str {
        match self {
            FolderState::Mapped(_) => "mapped",
            FolderState::Skip(_) => "skip",
            FolderState::Excluded(_) => "excluded",
            FolderState::Unmapped => "unmapped",
        }
    }
    pub fn line(&self) -> Option<usize> {
        match self {
            FolderState::Mapped(i) | FolderState::Skip(i) | FolderState::Excluded(i) => Some(*i),
            FolderState::Unmapped => None,
        }
    }
}

/// The line that applies to `<mirror>/<account>/<folder>`: the matching line with the fewest `*`;
/// two equally specific matching lines are `config.map_ambiguous` (the context names both lines).
pub fn resolve<'a>(map: &'a [MapLine], mirror: &str, account: &str, folder: &str) -> Result<Option<&'a MapLine>, Fail> {
    let mut best: Option<&MapLine> = None;
    let mut tie: Option<&MapLine> = None;
    for l in map.iter().filter(|l| l.matches(mirror, account, folder)) {
        match best {
            None => best = Some(l),
            Some(b) if l.stars() < b.stars() => {
                best = Some(l);
                tie = None;
            }
            Some(b) if l.stars() == b.stars() && tie.is_none() => tie = Some(l),
            _ => {}
        }
    }
    if let (Some(b), Some(t)) = (best, tie)
        && t.stars() == b.stars()
    {
        return Err(Fail::new("config.map_ambiguous").at(format!("map[{}] / map[{}]", b.index, t.index)));
    }
    Ok(best)
}

/// The state of a folder under the mapping and the folder switches.
pub fn state_of(line: Option<&MapLine>, include: &Include) -> FolderState {
    match line {
        None => FolderState::Unmapped,
        Some(l) if l.skip.is_some() => FolderState::Skip(l.index),
        Some(l) if !include.allows(&l.kind) => FolderState::Excluded(l.index),
        Some(l) => FolderState::Mapped(l.index),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn line(i: usize, src: &str) -> MapLine {
        let p: Vec<&str> = src.split('/').collect();
        MapLine {
            index: i,
            parts: [p[0].into(), p[1].into(), p[2].into()],
            mailbox: Some("00000000-0000-4000-8000-0000000000a1".into()),
            folder: None,
            kind: "normal".into(),
            skip: None,
        }
    }

    #[test]
    fn fewest_stars_win() {
        let map = vec![line(0, "*/alice/*"), line(1, "current/alice/INBOX"), line(2, "*/*/*")];
        assert_eq!(resolve(&map, "current", "alice", "INBOX").unwrap().unwrap().index, 1);
        assert_eq!(resolve(&map, "current", "alice", "Sent").unwrap().unwrap().index, 0);
        assert_eq!(resolve(&map, "older", "bob", "x").unwrap().unwrap().index, 2);
        let amb = vec![line(0, "*/alice/INBOX"), line(1, "current/*/INBOX")];
        let f = resolve(&amb, "current", "alice", "INBOX").unwrap_err();
        assert_eq!(f.code, "config.map_ambiguous");
        assert_eq!(resolve(&amb, "older", "alice", "INBOX").unwrap().unwrap().index, 0);
        assert!(resolve(&amb, "older", "bob", "Sent").unwrap().is_none());
    }
}

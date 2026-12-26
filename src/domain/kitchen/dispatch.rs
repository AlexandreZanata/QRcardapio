//! Pure dispatch view ordering, readiness checks, and hand-off payload parsing.

use std::cmp::Ordering;
use std::collections::HashSet;

use crate::domain::commerce::state_machine::PreparationState;

/// Sort key for dispatch cards: all-ready first, then promised time (nulls last),
/// then creation time ascending, then card id ascending.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DispatchSortKey<'a> {
    pub all_ready: bool,
    pub promised_at: Option<&'a str>,
    pub created_at: &'a str,
    pub card_id: &'a str,
}

pub fn compare_dispatch_cards(a: &DispatchSortKey<'_>, b: &DispatchSortKey<'_>) -> Ordering {
    b.all_ready
        .cmp(&a.all_ready)
        .then_with(|| match (a.promised_at, b.promised_at) {
            (Some(pa), Some(pb)) => pa.cmp(pb),
            (Some(_), None) => Ordering::Less,
            (None, Some(_)) => Ordering::Greater,
            (None, None) => Ordering::Equal,
        })
        .then_with(|| a.created_at.cmp(b.created_at))
        .then_with(|| a.card_id.cmp(b.card_id))
}

/// Returns true when every item across the order is `ready` or already final
/// (`handed_off` / `cancelled`) AND at least one item is currently `ready`.
pub fn can_handoff_all(item_states: &[PreparationState]) -> bool {
    let mut has_ready = false;
    for state in item_states {
        match state {
            PreparationState::Ready => has_ready = true,
            PreparationState::HandedOff | PreparationState::Cancelled => {}
            PreparationState::Queued | PreparationState::InProgress => return false,
        }
    }
    has_ready
}

/// Encodes `item_id:version` pairs for a plain HTML hand-off form.
pub fn encode_item_versions<'a>(pairs: impl IntoIterator<Item = (&'a str, i64)>) -> String {
    pairs
        .into_iter()
        .map(|(id, version)| format!("{id}:{version}"))
        .collect::<Vec<_>>()
        .join(",")
}

/// Parses `item_id:version,item_id:version` into unique `(id, version)` pairs.
pub fn parse_item_versions(raw: &str) -> Result<Vec<(String, i64)>, &'static str> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err("kitchen.error.state_conflict");
    }
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    for entry in trimmed.split(',') {
        let Some((id, ver_raw)) = entry.trim().split_once(':') else {
            return Err("kitchen.error.state_conflict");
        };
        let id = id.trim();
        let version: i64 = ver_raw
            .trim()
            .parse()
            .map_err(|_| "kitchen.error.state_conflict")?;
        if id.is_empty() || version < 1 || !seen.insert(id.to_owned()) {
            return Err("kitchen.error.state_conflict");
        }
        out.push((id.to_owned(), version));
    }
    if out.is_empty() || out.len() > 200 {
        return Err("kitchen.error.state_conflict");
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sorts_all_ready_first_then_promised_then_created() {
        let mut cards = [
            DispatchSortKey {
                all_ready: false,
                promised_at: Some("2026-12-26T12:05:00Z"),
                created_at: "2026-12-26T11:50:00Z",
                card_id: "c1",
            },
            DispatchSortKey {
                all_ready: true,
                promised_at: None,
                created_at: "2026-12-26T12:00:00Z",
                card_id: "c2",
            },
            DispatchSortKey {
                all_ready: true,
                promised_at: Some("2026-12-26T12:10:00Z"),
                created_at: "2026-12-26T11:59:00Z",
                card_id: "c3",
            },
            DispatchSortKey {
                all_ready: true,
                promised_at: None,
                created_at: "2026-12-26T11:55:00Z",
                card_id: "c4",
            },
        ];
        cards.sort_by(compare_dispatch_cards);
        let ids: Vec<_> = cards.iter().map(|c| c.card_id).collect();
        assert_eq!(ids, vec!["c3", "c4", "c2", "c1"]);
    }

    #[test]
    fn can_handoff_all_requires_all_ready_or_final_and_at_least_one_ready() {
        use PreparationState::*;
        assert!(!can_handoff_all(&[]));
        assert!(!can_handoff_all(&[HandedOff, Cancelled]));
        assert!(!can_handoff_all(&[Ready, Queued]));
        assert!(!can_handoff_all(&[Ready, InProgress]));
        assert!(can_handoff_all(&[Ready]));
        assert!(can_handoff_all(&[Ready, HandedOff, Cancelled]));
    }

    #[test]
    fn parses_and_rejects_bad_item_versions() {
        let encoded = encode_item_versions([("a", 2), ("b", 5)]);
        assert_eq!(encoded, "a:2,b:5");
        assert_eq!(
            parse_item_versions(&encoded).unwrap(),
            vec![("a".into(), 2), ("b".into(), 5)]
        );
        assert!(parse_item_versions("").is_err());
        assert!(parse_item_versions("a:0").is_err());
        assert!(parse_item_versions("a:1,a:2").is_err());
        assert!(parse_item_versions("bad").is_err());
    }
}

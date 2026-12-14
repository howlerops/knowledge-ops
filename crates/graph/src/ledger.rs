//! What the ledger shows of a commit message (spec 0218).
//!
//! Commit messages are kept for good: no store rewrites commit metadata, and an erasure only
//! rewrites node text. So a message must never carry a person's name. Adding a person writes
//! `add person <person id>`; messages written before that carry the display name
//! (`add person <name>`), and every reader that shows messages to people
//! (`GET /v1/ledger`, `GET /v1/audit`) passes them through [`ledger_message`], which drops it.

use std::borrow::Cow;
use std::str::FromStr;

use ko_kernel::PersonId;

const ADD_PERSON: &str = "add person";

/// The message as the ledger shows it. `add person <id>` is kept; an `add person` message
/// with anything else after it (a display name, written before spec 0218) shows as
/// `add person`, for every person, erased or not: which names belong to erased people cannot
/// be told from the message, and a name in the ledger is never needed. Every other message is
/// returned as it is.
pub fn ledger_message(message: &str) -> Cow<'_, str> {
    let Some(rest) = message.strip_prefix(ADD_PERSON) else {
        return Cow::Borrowed(message);
    };
    if rest.is_empty() {
        return Cow::Borrowed(message);
    }
    let Some(tail) = rest.strip_prefix(' ') else {
        // "add personal ...": not this message.
        return Cow::Borrowed(message);
    };
    if PersonId::from_str(tail).is_ok() {
        return Cow::Borrowed(message);
    }
    Cow::Borrowed(ADD_PERSON)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_id_is_kept_and_a_name_is_dropped() {
        let id = PersonId::new();
        let with_id = format!("add person {id}");
        assert_eq!(ledger_message(&with_id), with_id.as_str());
        assert_eq!(ledger_message("add person Grace Hopper"), "add person");
        assert_eq!(ledger_message("add person grace.hopper"), "add person");
        assert_eq!(ledger_message("add person "), "add person");
        assert_eq!(ledger_message("add person"), "add person");
    }

    #[test]
    fn other_messages_are_left_alone() {
        for m in [
            "erase source 1;",
            "audit: export",
            "add personal note",
            "claim",
            "",
        ] {
            assert_eq!(ledger_message(m), m);
        }
    }
}

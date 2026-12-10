//! The dev-access flag: who has it is the operator's decision, read once at start.
//!
//! `KO_DEV_ACCESS` is a comma-separated list of `tenant-slug:email` entries. Nothing in the
//! running product (an API, a tenant admin, a SCIM group, a role) can add to it.

use std::collections::BTreeSet;

use ko_auth::normalize_email;

/// An entry of `KO_DEV_ACCESS` that is not `tenant-slug:email`. Names the entry's place in the
/// list (counting from 1), never its text: the value is a person's email address.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("KO_DEV_ACCESS entry {position} is not tenant-slug:email")]
pub struct DevAccessError {
    pub position: usize,
}

/// The people (by tenant slug and normalised email) who have dev access.
#[derive(Clone, Default, PartialEq, Eq)]
pub struct DevAccess {
    entries: BTreeSet<(String, String)>,
}

impl std::fmt::Debug for DevAccess {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        // Addresses are personal data: only the count is shown.
        write!(f, "DevAccess({} entries)", self.entries.len())
    }
}

impl DevAccess {
    /// Nobody.
    pub fn none() -> Self {
        Self::default()
    }

    /// Reads the value of `KO_DEV_ACCESS`. A blank value is nobody; any other empty or
    /// malformed entry (including one left by a stray comma) is an error.
    pub fn parse(raw: &str) -> Result<Self, DevAccessError> {
        let mut entries = BTreeSet::new();
        if raw.trim().is_empty() {
            return Ok(Self { entries });
        }
        for (i, entry) in raw.split(',').enumerate() {
            let position = i + 1;
            let (slug, email) = entry
                .trim()
                .split_once(':')
                .ok_or(DevAccessError { position })?;
            let slug = slug.trim();
            let email = normalize_email(email);
            if !valid_slug(slug) || !valid_email(&email) {
                return Err(DevAccessError { position });
            }
            entries.insert((slug.to_owned(), email));
        }
        Ok(Self { entries })
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// Whether `email` (as stored for a person) in the tenant with `slug` is listed. The match
    /// is on both: the same address listed for another tenant grants nothing here.
    pub fn allows(&self, slug: &str, email: &str) -> bool {
        self.entries
            .contains(&(slug.to_owned(), normalize_email(email)))
    }
}

/// The tenant registry's rule: `^[a-z0-9][a-z0-9-]{1,62}$`.
fn valid_slug(slug: &str) -> bool {
    (2..=63).contains(&slug.len())
        && slug.bytes().enumerate().all(|(i, c)| {
            let alnum = c.is_ascii_lowercase() || c.is_ascii_digit();
            if i == 0 { alnum } else { alnum || c == b'-' }
        })
}

/// One `@`, something on each side, no whitespace or control characters.
fn valid_email(email: &str) -> bool {
    match email.split_once('@') {
        Some((local, domain)) => {
            !local.is_empty()
                && !domain.is_empty()
                && !domain.contains('@')
                && !email.chars().any(|c| c.is_whitespace() || c.is_control())
        }
        None => false,
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;

    #[test]
    fn blank_is_nobody() {
        assert!(DevAccess::parse("").unwrap().is_empty());
        assert!(DevAccess::parse("  \t ").unwrap().is_empty());
        assert!(DevAccess::none().is_empty());
    }

    #[test]
    fn emails_are_normalised_and_tenants_are_distinct() {
        let a = DevAccess::parse("acme:Ada@Example.com , globex:bo@example.com").unwrap();
        assert!(a.allows("acme", " ada@example.COM"));
        assert!(!a.allows("globex", "ada@example.com"));
        assert!(a.allows("globex", "bo@example.com"));
        assert!(!a.allows("acme", "bo@example.com"));
    }

    #[test]
    fn a_bad_entry_is_named_by_position_not_value() {
        for (raw, position) in [
            ("acme:a@x.io,oops", 2),
            ("acme:a@x.io,,globex:b@x.io", 2),
            ("acme:a@x.io,", 2),
            ("Acme:a@x.io", 1),
            ("acme:not-an-email", 1),
            ("acme:@x.io", 1),
            ("acme:a@", 1),
            ("acme:a b@x.io", 1),
            ("x:a@x.io", 1),
        ] {
            let e = DevAccess::parse(raw).unwrap_err();
            assert_eq!(e.position, position, "{raw}");
            assert!(!e.to_string().contains("x.io"), "{e}");
        }
    }

    #[test]
    fn debug_shows_no_address() {
        let a = DevAccess::parse("acme:ada@example.com").unwrap();
        assert!(!format!("{a:?}").contains("ada"));
    }
}

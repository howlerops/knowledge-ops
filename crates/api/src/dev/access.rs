//! The operator's lists, read once at start: `KO_DEV_ACCESS` (engineers, spec 0097) and
//! `KO_DEV_OPERATORS` (who edits the in-app access list, spec 0223).
//!
//! Each is a comma-separated list of `tenant-slug:email` entries. Nothing in the running
//! product (an API, a tenant admin, a SCIM group, a role) can add to either. The in-app list
//! (`dev_access`, spec 0223) is a third source that only operators edit.

use ko_auth::normalize_email;

/// An entry of a list that is not `tenant-slug:email`. Names the variable and the entry's place
/// in the list (counting from 1), never its text: the value is a person's email address.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("{variable} entry {position} is not tenant-slug:email")]
pub struct DevAccessError {
    pub position: usize,
    pub variable: &'static str,
}

/// People by tenant slug and normalised email, in the order listed (first of each pair kept).
#[derive(Clone, Default, PartialEq, Eq)]
pub struct DevAccess {
    entries: Vec<(String, String)>,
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
        Self::parse_named(raw, "KO_DEV_ACCESS")
    }

    /// [`Self::parse`] for the list in `variable` (`KO_DEV_OPERATORS`), which errors name.
    pub fn parse_named(raw: &str, variable: &'static str) -> Result<Self, DevAccessError> {
        let mut entries: Vec<(String, String)> = Vec::new();
        if raw.trim().is_empty() {
            return Ok(Self { entries });
        }
        for (i, entry) in raw.split(',').enumerate() {
            let position = i + 1;
            let (slug, email) = entry
                .trim()
                .split_once(':')
                .ok_or(DevAccessError { position, variable })?;
            let slug = slug.trim();
            let email = normalize_email(email);
            if !valid_slug(slug) || !valid_email(&email) {
                return Err(DevAccessError { position, variable });
            }
            let pair = (slug.to_owned(), email);
            if !entries.contains(&pair) {
                entries.push(pair);
            }
        }
        Ok(Self { entries })
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// Whether `email` (as stored for a person) in the tenant with `slug` is listed. The match
    /// is on both: the same address listed for another tenant grants nothing here.
    pub fn allows(&self, slug: &str, email: &str) -> bool {
        let email = normalize_email(email);
        self.entries.iter().any(|(s, e)| s == slug && *e == email)
    }

    /// Whoever is listed as `from` in the tenant with `slug` is also listed as `to`: the person's
    /// address was changed (spec 0237) and the operator's list still has the old one.
    #[must_use]
    pub fn with_moved(mut self, slug: &str, from: &str, to: &str) -> Self {
        let pair = (slug.to_owned(), normalize_email(to));
        if self.allows(slug, from) && !self.entries.contains(&pair) {
            self.entries.push(pair);
        }
        self
    }

    /// The entries in the order listed: (tenant slug, normalised email).
    pub fn entries(&self) -> impl Iterator<Item = (&str, &str)> {
        self.entries.iter().map(|(s, e)| (s.as_str(), e.as_str()))
    }
}

/// The tenant registry's rule: `^[a-z0-9][a-z0-9-]{1,62}$`.
pub(crate) fn valid_slug(slug: &str) -> bool {
    (2..=63).contains(&slug.len())
        && slug.bytes().enumerate().all(|(i, c)| {
            let alnum = c.is_ascii_lowercase() || c.is_ascii_digit();
            if i == 0 { alnum } else { alnum || c == b'-' }
        })
}

/// One `@`, something on each side, no whitespace or control characters.
pub(crate) fn valid_email(email: &str) -> bool {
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
    fn who_is_listed_stays_listed_under_a_changed_address() {
        let a = DevAccess::parse("acme:ada@example.com,globex:bo@example.com").unwrap();
        let moved = a
            .clone()
            .with_moved("acme", "ADA@example.com", "Ada+Old@example.com");
        assert!(moved.allows("acme", "ada+old@example.com"));
        assert!(!moved.allows("globex", "ada+old@example.com"));
        assert_eq!(
            moved
                .clone()
                .with_moved("acme", "ada@example.com", "ada+old@example.com"),
            moved
        );
        assert_eq!(
            a.clone()
                .with_moved("acme", "bo@example.com", "x@example.com"),
            a
        );
    }

    #[test]
    fn the_operator_list_names_its_own_variable() {
        let e = DevAccess::parse_named("acme:a@x.io,bad", "KO_DEV_OPERATORS").unwrap_err();
        assert_eq!(
            e.to_string(),
            "KO_DEV_OPERATORS entry 2 is not tenant-slug:email"
        );
        let list = DevAccess::parse("beta:x@y.io,acme:x@y.io,beta:X@y.io").unwrap();
        assert_eq!(
            list.entries().collect::<Vec<_>>(),
            vec![("beta", "x@y.io"), ("acme", "x@y.io")]
        );
    }

    #[test]
    fn debug_shows_no_address() {
        let a = DevAccess::parse("acme:ada@example.com").unwrap();
        assert!(!format!("{a:?}").contains("ada"));
    }
}

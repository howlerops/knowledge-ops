//! Sensitivity labels and label sets.

use std::collections::BTreeSet;

use serde::{Deserialize, Serialize};

use crate::error::KernelError;

/// A sensitivity label: 1 to 64 characters from `[a-z0-9_:-]`, starting with a letter.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(try_from = "String")]
pub struct Label(String);

impl Label {
    pub fn new(label: &str) -> Result<Label, KernelError> {
        let mut chars = label.chars();
        let first_ok = chars.next().is_some_and(|c| c.is_ascii_lowercase());
        let rest_ok = label
            .chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || matches!(c, '_' | ':' | '-'));
        if first_ok && rest_ok && label.len() <= 64 {
            Ok(Label(label.to_owned()))
        } else {
            Err(KernelError::InvalidLabel(label.to_owned()))
        }
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl TryFrom<String> for Label {
    type Error = KernelError;
    fn try_from(value: String) -> Result<Self, Self::Error> {
        Label::new(&value)
    }
}

/// An ordered set of labels, serialised as a sorted array of strings.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(transparent)]
pub struct LabelSet(BTreeSet<Label>);

impl LabelSet {
    pub fn empty() -> Self {
        Self::default()
    }

    pub fn from_labels(labels: impl IntoIterator<Item = Label>) -> Self {
        Self(labels.into_iter().collect())
    }

    pub fn insert(&mut self, label: Label) {
        self.0.insert(label);
    }

    pub fn contains(&self, label: &Label) -> bool {
        self.0.contains(label)
    }

    pub fn union(&self, other: &LabelSet) -> LabelSet {
        LabelSet(self.0.union(&other.0).cloned().collect())
    }

    pub fn is_subset(&self, other: &LabelSet) -> bool {
        self.0.is_subset(&other.0)
    }

    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    pub fn iter(&self) -> impl Iterator<Item = &Label> {
        self.0.iter()
    }

    /// Stable key for a label set: labels sorted, joined with ','. Empty set -> "".
    pub fn key(&self) -> String {
        self.0
            .iter()
            .map(Label::as_str)
            .collect::<Vec<_>>()
            .join(",")
    }
}

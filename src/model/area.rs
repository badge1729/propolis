//! Only a slash surrounded by spaces introduces a subdivision. Names
//! like "Z/nZ" remain a single mathematical topic.
use serde::{Deserialize, Deserializer, Serialize};

pub(crate) const SEPARATOR: &str = " / ";

pub(crate) fn normalize(label: &str) -> String {
    label.split_whitespace().collect::<Vec<_>>().join(" ")
}

pub(crate) fn key(label: &str) -> String {
    normalize(label).to_lowercase()
}

/// Fold a filter once for all rows and investigations in a query. Preserve
/// the original spelling in continuation requests.
#[derive(Debug, Clone, Serialize)]
#[serde(transparent)]
pub(crate) struct Filter {
    label: String,
    #[serde(skip)]
    key: String,
}

pub(crate) fn filter<'de, D: Deserializer<'de>>(input: D) -> Result<Option<Filter>, D::Error> {
    let label = Option::<String>::deserialize(input)?;
    Ok(label.filter(|s| !s.trim().is_empty()).map(|label| Filter {
        key: key(&label),
        label,
    }))
}

impl Filter {
    pub(crate) fn contains(&self, label: &str) -> bool {
        label == self.label
            || key(label)
                .strip_prefix(&self.key)
                .is_some_and(|rest| rest.is_empty() || rest.starts_with(SEPARATOR))
    }

    pub(crate) fn depth(&self) -> usize {
        self.key.split(SEPARATOR).count()
    }
}

/// A parent context lists its immediate children. Its direct members
/// remain evidence, without a redundant link to the same area.
pub(crate) fn branch(label: &str, depth: usize) -> Option<String> {
    if label.is_empty() {
        return None;
    }
    let label = normalize(label);
    let mut parts = label.split(SEPARATOR);
    let next = parts.nth(depth)?;
    if next.is_empty() {
        return None;
    }
    Some(
        label
            .split(SEPARATOR)
            .take(depth + 1)
            .collect::<Vec<_>>()
            .join(SEPARATOR),
    )
}

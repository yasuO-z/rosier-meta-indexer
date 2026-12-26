//! User-defined custom tags and AND/OR matching helpers.

/// A tag stored in the `tag` table.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Tag {
    pub id: i64,
    pub name: String,
}

/// How multiple selected tags combine when filtering the library grid.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum TagMode {
    #[default]
    And,
    Or,
}

impl TagMode {
    pub fn toggle(self) -> Self {
        match self {
            Self::And => Self::Or,
            Self::Or => Self::And,
        }
    }

    #[allow(dead_code, reason = "used by Phase 5 saved query serialization")]
    pub fn key(self) -> &'static str {
        match self {
            Self::And => "and",
            Self::Or => "or",
        }
    }

    #[allow(dead_code, reason = "used by Phase 5 saved query deserialization")]
    pub fn from_key(k: &str) -> Option<Self> {
        match k {
            "and" => Some(Self::And),
            "or" => Some(Self::Or),
            _ => None,
        }
    }
}

/// Trims leading/trailing whitespace and collapses internal whitespace into
/// single ASCII spaces. Returns `None` when nothing remains.
pub fn normalize(raw: &str) -> Option<String> {
    let mut out = String::new();
    for word in raw.split_whitespace() {
        if !out.is_empty() {
            out.push(' ');
        }
        out.push_str(word);
    }
    (!out.is_empty()).then_some(out)
}

/// Case-insensitive tag name equality matching SQLite's `COLLATE NOCASE` intent.
pub fn same_name(a: &str, b: &str) -> bool {
    a.to_lowercase() == b.to_lowercase()
}

/// Returns whether an item carrying `item_tags` matches `selected` under `mode`.
pub fn matches(item_tags: Option<&[i64]>, selected: &[i64], mode: TagMode) -> bool {
    if selected.is_empty() {
        return true;
    }
    let Some(tags) = item_tags else {
        return false;
    };
    match mode {
        TagMode::And => selected.iter().all(|id| tags.contains(id)),
        TagMode::Or => selected.iter().any(|id| tags.contains(id)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalize_and_same_name_trim_and_collapse_whitespace() {
        assert_eq!(normalize("   "), None);
        assert_eq!(normalize("\t\n"), None);
        assert_eq!(normalize("  red\t\tfox  "), Some("red fox".into()));
        assert_eq!(normalize("風景　冬"), Some("風景 冬".into()));
        assert!(same_name("Fox", "fox"));
        assert!(!same_name("Fox", "Wolf"));
    }

    #[test]
    fn tag_mode_round_trips_and_toggles() {
        assert_eq!(TagMode::And.toggle(), TagMode::Or);
        assert_eq!(TagMode::Or.toggle(), TagMode::And);
        assert_eq!(TagMode::from_key(TagMode::And.key()), Some(TagMode::And));
        assert_eq!(TagMode::from_key(TagMode::Or.key()), Some(TagMode::Or));
        assert_eq!(TagMode::from_key("xor"), None);
    }

    #[test]
    fn matches_handles_empty_and_or_and_untagged() {
        assert!(matches(None, &[], TagMode::And));
        assert!(matches(None, &[], TagMode::Or));
        assert!(!matches(None, &[1], TagMode::And));
        assert!(!matches(None, &[1], TagMode::Or));

        assert!(matches(Some(&[1, 2]), &[1], TagMode::And));
        assert!(matches(Some(&[1, 2]), &[1, 2], TagMode::And));
        assert!(!matches(Some(&[1, 2]), &[1, 3], TagMode::And));
        assert!(matches(Some(&[1, 2]), &[1, 3], TagMode::Or));
        assert!(!matches(Some(&[1, 2]), &[3, 4], TagMode::Or));
    }
}

//! NSFW classification states and keyword matching for auto-tagging.
//!
//! States follow a 3-value model in SQLite (`nsfw.state`):
//! - `-1`: manual SFW override (prevents auto-tagging from re-flagging)
//! - `1`: manual NSFW mark
//! - `2`: keyword auto-detected NSFW mark

/// Default comma-separated keywords matched against generation prompts.
pub const DEFAULT_TAGS: &str = "nsfw, nude, naked, explicit";

/// Stored NSFW classification for a library item.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NsfwState {
    ManualSfw,
    ManualNsfw,
    AutoNsfw,
}

impl NsfwState {
    pub fn to_db(self) -> i64 {
        match self {
            Self::ManualSfw => -1,
            Self::ManualNsfw => 1,
            Self::AutoNsfw => 2,
        }
    }

    pub fn from_db(v: i64) -> Option<Self> {
        match v {
            -1 => Some(Self::ManualSfw),
            1 => Some(Self::ManualNsfw),
            2 => Some(Self::AutoNsfw),
            _ => None,
        }
    }

    pub fn is_nsfw(self) -> bool {
        matches!(self, Self::ManualNsfw | Self::AutoNsfw)
    }

    pub fn is_manual(self) -> bool {
        matches!(self, Self::ManualNsfw | Self::ManualSfw)
    }

    /// Flips an item's state manually. Any NSFW state (manual or auto) becomes
    /// `ManualSfw` so auto-tagging will not re-flag it.
    pub fn toggle(current: Option<Self>) -> Self {
        if current.is_some_and(Self::is_nsfw) { Self::ManualSfw } else { Self::ManualNsfw }
    }
}

/// Keyword matcher against both raw and folded (`query::fold`) prompts.
#[derive(Clone, Debug, Default)]
pub struct Matcher {
    raw: Vec<String>,
    folded: Vec<String>,
}

impl Matcher {
    pub fn new(tags: &str) -> Self {
        let mut raw = Vec::new();
        let mut folded = Vec::new();
        for part in tags.split([',', ';', '\n', '\r', '、']) {
            let trimmed = part.trim();
            if trimmed.is_empty() {
                continue;
            }
            let lower = trimmed.to_lowercase();
            if !raw.contains(&lower) {
                raw.push(lower);
            }
            let fold = crate::query::fold(trimmed);
            if !fold.is_empty() && !folded.contains(&fold) {
                folded.push(fold);
            }
        }
        Self { raw, folded }
    }

    pub fn is_empty(&self) -> bool {
        self.raw.is_empty()
    }

    pub fn matches_prompt(&self, prompt: &str) -> bool {
        if self.raw.is_empty() || prompt.is_empty() {
            return false;
        }
        let lower = prompt.to_lowercase();
        self.raw.iter().any(|t| lower.contains(t))
    }

    pub fn matches_folded(&self, folded_prompt: &str) -> bool {
        if self.folded.is_empty() || folded_prompt.is_empty() {
            return false;
        }
        self.folded.iter().any(|t| folded_prompt.contains(t))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nsfw_state_db_round_trip_and_toggle() {
        for state in [NsfwState::ManualSfw, NsfwState::ManualNsfw, NsfwState::AutoNsfw] {
            assert_eq!(NsfwState::from_db(state.to_db()), Some(state));
        }
        assert_eq!(NsfwState::from_db(0), None);
        assert_eq!(NsfwState::from_db(3), None);

        assert!(!NsfwState::ManualSfw.is_nsfw());
        assert!(NsfwState::ManualSfw.is_manual());
        assert!(NsfwState::ManualNsfw.is_nsfw());
        assert!(NsfwState::ManualNsfw.is_manual());
        assert!(NsfwState::AutoNsfw.is_nsfw());
        assert!(!NsfwState::AutoNsfw.is_manual());

        assert_eq!(NsfwState::toggle(None), NsfwState::ManualNsfw);
        assert_eq!(NsfwState::toggle(Some(NsfwState::ManualSfw)), NsfwState::ManualNsfw);
        assert_eq!(NsfwState::toggle(Some(NsfwState::ManualNsfw)), NsfwState::ManualSfw);
        assert_eq!(NsfwState::toggle(Some(NsfwState::AutoNsfw)), NsfwState::ManualSfw);
    }

    #[test]
    fn matcher_handles_delimiters_case_unicode_and_folded() {
        let m = Matcher::new("  NSFW, nude; ヌード、\nexplicit  , nsfw ");
        assert!(!m.is_empty());
        assert!(m.matches_prompt("masterpiece, NsFw, portrait"));
        assert!(m.matches_prompt("ヌード art"));
        assert!(!m.matches_prompt("red fox in snow"));
        assert!(!m.matches_prompt(""));

        let folded_en = crate::query::fold("1girl, Explicit content");
        assert!(m.matches_folded(&folded_en));
        let folded_jp = crate::query::fold("ぬーどイラスト");
        assert!(m.matches_folded(&folded_jp));
        assert!(!m.matches_folded(&crate::query::fold("landscape")));
        assert!(!m.matches_folded(""));

        let empty = Matcher::new(" , ; \n ");
        assert!(empty.is_empty());
        assert!(!empty.matches_prompt("nsfw"));
        assert!(!empty.matches_folded("nsfw"));
    }
}

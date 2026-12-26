//! Prompt aggregation, token filtering, and bounded Levenshtein similarity.
//!
//! Lives in the `parts` layer (zero `gpui`, `db`, or `library` imports).

use std::cmp::Reverse;
use std::collections::{HashMap, HashSet};

/// Upper bound of the similarity distance slider in the Prompts view.
pub const MAX_DISTANCE: usize = 150;

/// Maximum number of distinct prompts compared pairwise when clustering with
/// an empty search string, keeping large libraries responsive.
const CLUSTER_LIMIT: usize = 1_500;

/// Which stored prompt corpus to aggregate.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum PromptSource {
    #[default]
    Positive,
    Negative,
    ComfyNode,
}

/// One distinct prompt text and the number of distinct items using it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PromptStat {
    pub text: String,
    pub count: usize,
}

/// Result of aggregating and filtering a prompt corpus.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct PromptSummary {
    pub rows: Vec<PromptStat>,
    pub unique: usize,
    pub total_uses: usize,
}

/// Bounded Levenshtein edit distance over Unicode scalar values (`char`).
///
/// Uses `O(min(m, n))` memory and returns `None` as soon as the distance is
/// guaranteed to exceed `max_dist`.
pub fn edit_distance(a: &str, b: &str, max_dist: usize) -> Option<usize> {
    if a == b {
        return Some(0);
    }
    let a: Vec<char> = a.chars().collect();
    let b: Vec<char> = b.chars().collect();
    let (short, long) = if a.len() <= b.len() { (&a[..], &b[..]) } else { (&b[..], &a[..]) };
    let (m, n) = (short.len(), long.len());
    if n - m > max_dist {
        return None;
    }
    if m == 0 {
        return (n <= max_dist).then_some(n);
    }
    let mut prev: Vec<usize> = (0..=m).collect();
    let mut curr: Vec<usize> = vec![0; m + 1];
    for (j, &lc) in long.iter().enumerate() {
        curr[0] = j + 1;
        let mut row_min = curr[0];
        for (i, &sc) in short.iter().enumerate() {
            let cost = usize::from(sc != lc);
            let val = (prev[i + 1] + 1).min(curr[i] + 1).min(prev[i] + cost);
            curr[i + 1] = val;
            if val < row_min {
                row_min = val;
            }
        }
        if row_min > max_dist {
            return None;
        }
        std::mem::swap(&mut prev, &mut curr);
    }
    (prev[m] <= max_dist).then_some(prev[m])
}

/// Aggregates `(item_id, text)` entries into sorted usage statistics, applying
/// token filtering or Levenshtein similarity matching/clustering.
pub fn aggregate(corpus: &[(i64, String)], query: &str, full_text: bool, distance: usize) -> PromptSummary {
    let mut seen_pairs: HashSet<(i64, &str)> = HashSet::new();
    let mut counts: HashMap<&str, usize> = HashMap::new();
    for (item_id, raw) in corpus {
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            continue;
        }
        if seen_pairs.insert((*item_id, trimmed)) {
            *counts.entry(trimmed).or_insert(0) += 1;
        }
    }

    let mut rows: Vec<PromptStat> =
        counts.into_iter().map(|(text, count)| PromptStat { text: text.to_string(), count }).collect();
    sort_stats(&mut rows);

    let trimmed_q = query.trim();
    let distance = distance.min(MAX_DISTANCE);

    if !trimmed_q.is_empty() {
        if !full_text {
            let tokens: Vec<String> =
                trimmed_q.split(',').map(str::trim).filter(|t| !t.is_empty()).map(str::to_lowercase).collect();
            if !tokens.is_empty() {
                rows.retain(|r| {
                    let lower = r.text.to_lowercase();
                    tokens.iter().all(|tok| lower.contains(tok))
                });
            }
        } else {
            let q_lower = trimmed_q.to_lowercase();
            if distance == 0 {
                rows.retain(|r| r.text.to_lowercase() == q_lower);
            } else {
                rows.retain(|r| edit_distance(&q_lower, &r.text.to_lowercase(), distance).is_some());
            }
        }
    } else if full_text && distance > 0 && rows.len() > 1 {
        let limit = rows.len().min(CLUSTER_LIMIT);
        let mut reps: Vec<(String, PromptStat)> = Vec::new();
        for stat in rows.drain(..limit) {
            let lower = stat.text.to_lowercase();
            if let Some((_, rep)) = reps.iter_mut().find(|(rl, _)| edit_distance(rl, &lower, distance).is_some()) {
                rep.count += stat.count;
            } else {
                reps.push((lower, stat));
            }
        }
        let tail = std::mem::take(&mut rows);
        rows = reps.into_iter().map(|(_, stat)| stat).collect();
        rows.extend(tail);
        sort_stats(&mut rows);
    }

    let unique = rows.len();
    let total_uses = rows.iter().map(|r| r.count).sum();
    PromptSummary { rows, unique, total_uses }
}

fn sort_stats(rows: &mut [PromptStat]) {
    rows.sort_by(|a, b| {
        Reverse(a.count)
            .cmp(&Reverse(b.count))
            .then_with(|| a.text.to_lowercase().cmp(&b.text.to_lowercase()))
            .then_with(|| a.text.cmp(&b.text))
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn edit_distance_handles_ascii_unicode_and_bounds() {
        assert_eq!(edit_distance("kitten", "sitting", 3), Some(3));
        assert_eq!(edit_distance("kitten", "sitting", 2), None);
        assert_eq!(edit_distance("同じ", "同じ", 0), Some(0));
        assert_eq!(edit_distance("赤い狐", "青い狐", 1), Some(1));
        assert_eq!(edit_distance("赤い狐", "青い狐", 0), None);
        assert_eq!(edit_distance("abc", "abcdefg", 3), None);
        assert_eq!(edit_distance("abc", "abcdefg", 4), Some(4));
    }

    #[test]
    fn deduplicates_item_prompt_pairs_and_sorts_by_usage() {
        let corpus = vec![
            (1, "  masterpiece, fox  ".into()),
            (1, "masterpiece, fox".into()),
            (2, "masterpiece, fox".into()),
            (3, "cyberpunk city".into()),
            (4, "   ".into()),
        ];
        let summary = aggregate(&corpus, "", false, 0);
        assert_eq!(summary.unique, 2);
        assert_eq!(summary.total_uses, 3);
        assert_eq!(summary.rows[0], PromptStat { text: "masterpiece, fox".into(), count: 2 });
        assert_eq!(summary.rows[1], PromptStat { text: "cyberpunk city".into(), count: 1 });
    }

    #[test]
    fn token_filtering_and_full_text_exact_and_similarity() {
        let corpus = vec![
            (1, "1girl, solo, red fox, snow".into()),
            (2, "1girl, solo, red fox, rain".into()),
            (3, "1girl, solo, blue wolf, snow".into()),
        ];
        let tokens = aggregate(&corpus, "fox, snow", false, 0);
        assert_eq!(tokens.unique, 1);
        assert_eq!(tokens.rows[0].text, "1girl, solo, red fox, snow");

        let exact = aggregate(&corpus, "1GIRL, solo, red fox, snow", true, 0);
        assert_eq!(exact.unique, 1);
        assert_eq!(exact.rows[0].text, "1girl, solo, red fox, snow");

        let similar = aggregate(&corpus, "1girl, solo, red fox, snow", true, 4);
        assert_eq!(similar.unique, 2);
        assert_eq!(similar.total_uses, 2);
    }

    #[test]
    fn empty_query_full_text_clusters_near_duplicates() {
        let corpus = vec![
            (1, "red fox in snow".into()),
            (2, "red fox in snow".into()),
            (3, "red fox in show".into()),
            (4, "completely different cyberpunk skyline".into()),
        ];
        let clustered = aggregate(&corpus, "", true, 2);
        assert_eq!(clustered.unique, 2);
        assert_eq!(clustered.total_uses, 4);
        assert_eq!(clustered.rows[0], PromptStat { text: "red fox in snow".into(), count: 3 });
        assert_eq!(clustered.rows[1], PromptStat { text: "completely different cyberpunk skyline".into(), count: 1 });
    }
}

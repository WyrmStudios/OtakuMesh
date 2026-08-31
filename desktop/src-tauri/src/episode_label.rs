//! Pure logic for parsing a provider's own on-page episode label (e.g. the
//! text of whatever element the extension actually clicked) back into a
//! plain episode number — used by `/resolution-feedback`'s `matched_episode`
//! outcome to compute `episode_offset` (see `provider_resolution_cache` in
//! db.rs). Mirrors the "Episode N" / "Ep N" / "E05" conventions already
//! parsed elsewhere in this project (content.ts's episode matching,
//! `library.rs`'s `episode_number_matches`) but as a standalone extractor
//! rather than a match-against-known-number check, since here the number
//! itself is what's unknown. No DB access, same convention as
//! `url_template.rs`.

/// Extracts an episode number from on-page text like `"Episode 13"`,
/// `"Ep 13"`, `"E13"`, or a bare `"13"`. A labeled form ("Episode"/"Ep"/"E"
/// immediately followed by digits, with or without a separating space) is
/// preferred over a bare number, since a bare number is far more ambiguous
/// (a rating, a duration, a pagination control) — mirrors the same
/// preference already applied client-side in content.ts's
/// `collectEpisodeMatchCandidates`. Returns `None` when no number can be
/// found at all.
pub fn parse_episode_label(label: &str) -> Option<u32> {
    let lower = label.to_lowercase();
    let bytes = lower.as_bytes();

    for marker in ["episode", "ep", "e"] {
        let mut search_start = 0;
        while let Some(rel_idx) = lower[search_start..].find(marker) {
            let idx = search_start + rel_idx;
            let after = idx + marker.len();
            let mut digit_start = after;
            while digit_start < bytes.len() && bytes[digit_start] == b' ' {
                digit_start += 1;
            }
            let digit_end = lower[digit_start..]
                .find(|c: char| !c.is_ascii_digit())
                .map(|rel| digit_start + rel)
                .unwrap_or(lower.len());
            if digit_end > digit_start {
                if let Ok(n) = lower[digit_start..digit_end].parse::<u32>() {
                    return Some(n);
                }
            }
            search_start = idx + 1;
        }
    }

    // No labeled form found — fall back to the first run of digits anywhere.
    let mut digit_start = None;
    for (i, c) in lower.char_indices() {
        if c.is_ascii_digit() {
            if digit_start.is_none() {
                digit_start = Some(i);
            }
        } else if let Some(start) = digit_start {
            if let Ok(n) = lower[start..i].parse::<u32>() {
                return Some(n);
            }
            digit_start = None;
        }
    }
    if let Some(start) = digit_start {
        if let Ok(n) = lower[start..].parse::<u32>() {
            return Some(n);
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn labeled_forms() {
        assert_eq!(parse_episode_label("Episode 13"), Some(13));
        assert_eq!(parse_episode_label("Ep 13"), Some(13));
        assert_eq!(parse_episode_label("E13"), Some(13));
        assert_eq!(parse_episode_label("Ep13"), Some(13));
    }

    #[test]
    fn bare_number_fallback() {
        assert_eq!(parse_episode_label("13"), Some(13));
        assert_eq!(parse_episode_label("  13  "), Some(13));
    }

    #[test]
    fn labeled_form_preferred_over_incidental_bare_number_elsewhere() {
        // Not a realistic label on its own, but confirms the labeled-form
        // scan runs before falling back to the first bare digit run.
        assert_eq!(parse_episode_label("Episode 13 (24 min)"), Some(13));
    }

    #[test]
    fn no_number_is_none() {
        assert_eq!(parse_episode_label("Watch Now"), None);
        assert_eq!(parse_episode_label(""), None);
    }

    #[test]
    fn zero_padded_number() {
        assert_eq!(parse_episode_label("E05"), Some(5));
    }
}

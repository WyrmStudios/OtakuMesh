//! Pure logic for the "URL Auto Learner" webpage play mode — derives a
//! direct episode URL from previously-watched episode URLs for the same
//! title/origin, rather than any search/click automation. See "Website Play
//! Method" in CLAUDE.md for the full design rationale.
//!
//! No DB access here by design — `lib.rs` gathers `(episode, url,
//! detected_at)` samples via `db::watch_event_urls_for_title` (across every
//! known title alias) and passes them in.

use crate::pairing::site_origin;

#[derive(Debug, Clone, PartialEq)]
enum Token {
    Text(String),
    Num(String),
}

impl Token {
    fn as_str(&self) -> &str {
        match self {
            Token::Text(s) => s,
            Token::Num(s) => s,
        }
    }
}

fn tokenize(url: &str) -> Vec<Token> {
    let mut tokens = Vec::new();
    let mut buf = String::new();
    let mut in_digit = false;
    for c in url.chars() {
        let is_digit = c.is_ascii_digit();
        if buf.is_empty() {
            in_digit = is_digit;
            buf.push(c);
        } else if is_digit == in_digit {
            buf.push(c);
        } else {
            tokens.push(if in_digit {
                Token::Num(std::mem::take(&mut buf))
            } else {
                Token::Text(std::mem::take(&mut buf))
            });
            in_digit = is_digit;
            buf.push(c);
        }
    }
    if !buf.is_empty() {
        tokens.push(if in_digit { Token::Num(buf) } else { Token::Text(buf) });
    }
    tokens
}

/// Derives a URL template from watch history and applies it to
/// `target_episode`. `samples` is `(episode, url, detected_at)` — typically
/// merged across every known title alias for one anime, in any order (this
/// function sorts by `detected_at` itself to pick the base pair).
///
/// Returns `None` whenever the derivation isn't confidently safe: not
/// enough same-origin history, a site that doesn't encode the episode
/// number in the URL, or any sample that doesn't match the derived
/// template. Never guesses — a wrong template would open a dead or
/// unrelated-episode link.
pub fn derive_and_apply(
    samples: &[(u32, String, i64)],
    desired_origin: &str,
    target_episode: u32,
) -> Option<String> {
    let mut same_origin: Vec<&(u32, String, i64)> = samples
        .iter()
        .filter(|(_, url, _)| site_origin(url).as_deref() == Some(desired_origin))
        .collect();

    // A URL for exactly this episode is already known (a prior manual seed
    // via `provide_episode_url`, or a real watch event) — reuse it directly
    // rather than trying to derive a template. Without this, asking the user
    // for episode 14's URL once and then testing "Play Next Episode" again
    // before progress actually advances (still targeting episode 14) would
    // ask again: a single sample can't satisfy the >=2-distinct-episode
    // template derivation below, even though the exact URL is already known.
    if let Some((_, url, _)) = same_origin
        .iter()
        .filter(|(ep, _, _)| *ep == target_episode)
        .max_by_key(|(_, _, detected_at)| *detected_at)
    {
        return Some(url.clone());
    }

    let mut distinct_episodes: Vec<u32> = same_origin.iter().map(|(ep, _, _)| *ep).collect();
    distinct_episodes.sort_unstable();
    distinct_episodes.dedup();
    if distinct_episodes.len() < 2 {
        return None;
    }

    // Base pair = the two most-recently-detected distinct-episode samples —
    // biases toward the site's current URL scheme over stale history.
    same_origin.sort_by(|a, b| b.2.cmp(&a.2));
    let mut base: Vec<&(u32, String, i64)> = Vec::new();
    for sample in &same_origin {
        if base.iter().any(|b| b.0 == sample.0) {
            continue;
        }
        base.push(sample);
        if base.len() == 2 {
            break;
        }
    }
    if base.len() < 2 {
        return None;
    }
    let (ep_a, url_a, _) = base[0];
    let (ep_b, url_b, _) = base[1];

    let tokens_a = tokenize(url_a);
    let tokens_b = tokenize(url_b);
    if tokens_a.len() != tokens_b.len() {
        return None;
    }

    let mut placeholders: Vec<usize> = Vec::new();
    for i in 0..tokens_a.len() {
        if tokens_a[i] == tokens_b[i] {
            continue;
        }
        match (&tokens_a[i], &tokens_b[i]) {
            (Token::Num(na), Token::Num(nb)) => {
                let na_val: u32 = na.parse().ok()?;
                let nb_val: u32 = nb.parse().ok()?;
                if na_val == *ep_a && nb_val == *ep_b {
                    placeholders.push(i);
                } else {
                    return None;
                }
            }
            _ => return None,
        }
    }
    if placeholders.is_empty() {
        return None;
    }

    let mut widths: Vec<usize> = placeholders
        .iter()
        .map(|&i| tokens_a[i].as_str().len().max(tokens_b[i].as_str().len()))
        .collect();

    // Verify the derived template against every other same-origin sample
    // (including a/b themselves, harmlessly redundant) — any mismatch
    // anywhere aborts the whole derivation.
    for (ep_x, url_x, _) in &same_origin {
        let tokens_x = tokenize(url_x);
        if tokens_x.len() != tokens_a.len() {
            return None;
        }
        for (i, token_x) in tokens_x.iter().enumerate() {
            if let Some(idx) = placeholders.iter().position(|&p| p == i) {
                match token_x {
                    Token::Num(n) => {
                        let val: u32 = n.parse().ok()?;
                        if val != *ep_x {
                            return None;
                        }
                        widths[idx] = widths[idx].max(n.len());
                    }
                    Token::Text(_) => return None,
                }
            } else if *token_x != tokens_a[i] {
                return None;
            }
        }
    }

    let target_digits = target_episode.to_string().len();
    let mut result = String::new();
    for (i, token) in tokens_a.iter().enumerate() {
        if let Some(idx) = placeholders.iter().position(|&p| p == i) {
            let width = widths[idx].max(target_digits);
            result.push_str(&format!("{target_episode:0width$}"));
        } else {
            result.push_str(token.as_str());
        }
    }

    if site_origin(&result).as_deref() != Some(desired_origin) {
        return None;
    }
    if reqwest::Url::parse(&result).is_err() {
        return None;
    }
    Some(result)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn samples(pairs: &[(u32, &str, i64)]) -> Vec<(u32, String, i64)> {
        pairs.iter().map(|(e, u, t)| (*e, u.to_string(), *t)).collect()
    }

    #[test]
    fn aniwaves_style_positive() {
        let s = samples(&[
            (1, "https://aniwaves.ru/watch/2-5-jigen-no-ririsa-81431/ep-1", 1000),
            (2, "https://aniwaves.ru/watch/2-5-jigen-no-ririsa-81431/ep-2", 2000),
        ]);
        let out = derive_and_apply(&s, "https://aniwaves.ru", 3).unwrap();
        assert_eq!(out, "https://aniwaves.ru/watch/2-5-jigen-no-ririsa-81431/ep-3");
    }

    #[test]
    fn miruro_style_positive() {
        let s = samples(&[
            (1, "https://miruro.ro/2-5-dimensional-seduction-episode-1/", 1000),
            (2, "https://miruro.ro/2-5-dimensional-seduction-episode-2/", 2000),
        ]);
        let out = derive_and_apply(&s, "https://miruro.ro", 3).unwrap();
        assert_eq!(out, "https://miruro.ro/2-5-dimensional-seduction-episode-3/");
    }

    #[test]
    fn enma_style_positive() {
        let s = samples(&[
            (1, "https://www.enma.lol/watch/2-5-dimensional-seduction-158559?ep=1", 1000),
            (2, "https://www.enma.lol/watch/2-5-dimensional-seduction-158559?ep=2", 2000),
        ]);
        let out = derive_and_apply(&s, "https://www.enma.lol", 3).unwrap();
        assert_eq!(out, "https://www.enma.lol/watch/2-5-dimensional-seduction-158559?ep=3");
    }

    #[test]
    fn single_sample_is_none() {
        let s = samples(&[(1, "https://example.com/ep-1", 1000)]);
        assert!(derive_and_apply(&s, "https://example.com", 2).is_none());
    }

    #[test]
    fn exact_episode_match_reuses_known_url_even_with_one_sample() {
        // The exact episode being requested was already manually seeded
        // (or watched) once — reopening it shouldn't require a second
        // sample to derive a template from.
        let s = samples(&[(14, "https://example.com/watch/show-1?ep=14", 1000)]);
        let out = derive_and_apply(&s, "https://example.com", 14).unwrap();
        assert_eq!(out, "https://example.com/watch/show-1?ep=14");
    }

    #[test]
    fn exact_episode_match_picks_most_recent_when_duplicated() {
        let s = samples(&[
            (14, "https://example.com/watch/show-1?ep=14", 1000),
            (14, "https://example.com/watch/show-1-v2?ep=14", 2000),
        ]);
        let out = derive_and_apply(&s, "https://example.com", 14).unwrap();
        assert_eq!(out, "https://example.com/watch/show-1-v2?ep=14");
    }

    #[test]
    fn unrelated_varying_token_is_none() {
        // The trailing token differs but isn't the episode number on either sample.
        let s = samples(&[
            (1, "https://example.com/ep-1?t=abc", 1000),
            (2, "https://example.com/ep-2?t=xyz", 2000),
        ]);
        assert!(derive_and_apply(&s, "https://example.com", 3).is_none());
    }

    #[test]
    fn byte_identical_urls_is_none() {
        let s = samples(&[
            (1, "https://example.com/show", 1000),
            (2, "https://example.com/show", 2000),
        ]);
        assert!(derive_and_apply(&s, "https://example.com", 3).is_none());
    }

    #[test]
    fn token_count_mismatch_is_none() {
        let s = samples(&[
            (1, "https://example.com/ep-1", 1000),
            (2, "https://example.com/ep-2/extra", 2000),
        ]);
        assert!(derive_and_apply(&s, "https://example.com", 3).is_none());
    }

    #[test]
    fn third_sample_breaking_verification_is_none() {
        let s = samples(&[
            (1, "https://example.com/ep-1", 3000),
            (2, "https://example.com/ep-2", 2000),
            (3, "https://example.com/season2-ep-3", 1000),
        ]);
        assert!(derive_and_apply(&s, "https://example.com", 4).is_none());
    }

    #[test]
    fn zero_padded_width_preserved() {
        let s = samples(&[
            (1, "https://example.com/ep-01", 1000),
            (2, "https://example.com/ep-02", 2000),
        ]);
        let out = derive_and_apply(&s, "https://example.com", 3).unwrap();
        assert_eq!(out, "https://example.com/ep-03");
    }

    #[test]
    fn padding_overflow_never_truncates() {
        let s = samples(&[
            (1, "https://example.com/ep-01", 1000),
            (2, "https://example.com/ep-02", 2000),
        ]);
        let out = derive_and_apply(&s, "https://example.com", 123).unwrap();
        assert_eq!(out, "https://example.com/ep-123");
    }

    #[test]
    fn multi_placeholder_substitution() {
        let s = samples(&[
            (1, "https://example.com/s/1/ep/1", 1000),
            (2, "https://example.com/s/2/ep/2", 2000),
        ]);
        let out = derive_and_apply(&s, "https://example.com", 3).unwrap();
        assert_eq!(out, "https://example.com/s/3/ep/3");
    }

    #[test]
    fn mixed_origin_only_one_qualifies() {
        let s = samples(&[
            (1, "https://example.com/ep-1", 1000),
            (1, "https://other.com/ep-1", 1500),
            (2, "https://example.com/ep-2", 2000),
        ]);
        let out = derive_and_apply(&s, "https://example.com", 3).unwrap();
        assert_eq!(out, "https://example.com/ep-3");
        assert!(derive_and_apply(&s, "https://other.com", 3).is_none());
    }
}

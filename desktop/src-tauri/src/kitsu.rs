use crate::db::KitsuMediaListRow;
use crate::http::{send_limited, KITSU_LIMITER, HTTP};
use serde::Deserialize;
use std::collections::HashMap;

const KITSU_TOKEN_ENDPOINT: &str = "https://kitsu.io/api/oauth/token";
const KITSU_API_BASE: &str = "https://kitsu.io/api/edge";

pub struct TokenResponse {
    pub access_token: String,
    pub refresh_token: String,
    pub expires_in: i64,
}

#[derive(Deserialize)]
struct RawTokenResponse {
    access_token: String,
    refresh_token: String,
    expires_in: i64,
}

#[derive(Deserialize)]
struct KitsuErrorEntry {
    title: Option<String>,
    detail: Option<String>,
}

#[derive(Deserialize)]
struct KitsuErrorBody {
    errors: Option<Vec<KitsuErrorEntry>>,
    error_description: Option<String>,
    error: Option<String>,
}

async fn parse_error(response: reqwest::Response) -> String {
    let status = response.status();
    match response.json::<KitsuErrorBody>().await {
        Ok(body) => {
            if let Some(desc) = body.error_description {
                return desc;
            }
            if let Some(errs) = body.errors {
                if let Some(first) = errs.into_iter().next() {
                    return first
                        .detail
                        .or(first.title)
                        .unwrap_or_else(|| status.to_string());
                }
            }
            body.error.unwrap_or_else(|| format!("Kitsu request failed with status {status}"))
        }
        Err(_) => format!("Kitsu request failed with status {status}"),
    }
}

/// Kitsu has no self-service developer portal for registering third-party
/// OAuth apps — its docs say client_id/client_secret can be omitted for the
/// password grant, so authentication is just the user's own username and
/// password, exchanged directly for a token (never stored).
pub async fn login(username: &str, password: &str) -> Result<TokenResponse, String> {
    let params = [
        ("grant_type", "password"),
        ("username", username),
        ("password", password),
    ];

    let response = send_limited(&KITSU_LIMITER, HTTP.post(KITSU_TOKEN_ENDPOINT).form(&params)).await?;

    if !response.status().is_success() {
        return Err(parse_error(response).await);
    }

    let parsed: RawTokenResponse = response
        .json()
        .await
        .map_err(|e| format!("failed to parse response: {e}"))?;

    Ok(TokenResponse {
        access_token: parsed.access_token,
        refresh_token: parsed.refresh_token,
        expires_in: parsed.expires_in,
    })
}

pub async fn refresh_access_token(refresh_token: &str) -> Result<TokenResponse, String> {
    let params = [("grant_type", "refresh_token"), ("refresh_token", refresh_token)];

    let response = send_limited(&KITSU_LIMITER, HTTP.post(KITSU_TOKEN_ENDPOINT).form(&params)).await?;

    if !response.status().is_success() {
        return Err(parse_error(response).await);
    }

    let parsed: RawTokenResponse = response
        .json()
        .await
        .map_err(|e| format!("failed to parse response: {e}"))?;

    Ok(TokenResponse {
        access_token: parsed.access_token,
        refresh_token: parsed.refresh_token,
        expires_in: parsed.expires_in,
    })
}

#[derive(Deserialize)]
struct RawUserAttributes {
    name: String,
}

#[derive(Deserialize)]
struct RawUserResource {
    id: String,
    attributes: RawUserAttributes,
}

#[derive(Deserialize)]
struct RawUsersResponse {
    data: Vec<RawUserResource>,
}

/// Fetches the authenticated user via `filter[self]=true`, the standard
/// Kitsu JSON:API idiom for "whoever this token belongs to".
pub async fn fetch_viewer(access_token: &str) -> Result<(String, String), String> {
    let response = send_limited(
        &KITSU_LIMITER,
        HTTP.get(format!("{KITSU_API_BASE}/users?filter[self]=true"))
            .bearer_auth(access_token)
            .header("Accept", "application/vnd.api+json"),
    )
    .await?;

    if !response.status().is_success() {
        return Err(parse_error(response).await);
    }

    let parsed: RawUsersResponse = response
        .json()
        .await
        .map_err(|e| format!("failed to parse response: {e}"))?;

    let user = parsed
        .data
        .into_iter()
        .next()
        .ok_or_else(|| "Kitsu did not return a user".to_string())?;

    Ok((user.id, user.attributes.name))
}

#[derive(Deserialize)]
struct RawPosterImage {
    original: Option<String>,
    medium: Option<String>,
}

#[derive(Deserialize)]
struct RawAnimeAttributes {
    #[serde(rename = "canonicalTitle")]
    canonical_title: Option<String>,
    #[serde(rename = "posterImage")]
    poster_image: Option<RawPosterImage>,
    #[serde(rename = "episodeCount")]
    episode_count: Option<i64>,
    subtype: Option<String>,
    #[serde(rename = "startDate")]
    start_date: Option<String>,
    /// ISO-8601 UTC timestamp of the next episode's air date, or `None` once
    /// nothing further is scheduled (finished, or no broadcast data). Kitsu's
    /// only "is a new episode out yet" signal — unlike AniList's
    /// `nextAiringEpisode.episode`, it gives no episode *number*, just a
    /// date, so it's only used as a fallback for titles AniList doesn't have
    /// at all (see `notify_new_available_episodes` in lib.rs).
    #[serde(rename = "nextRelease")]
    next_release: Option<String>,
}

#[derive(Deserialize)]
struct RawIncludedResource {
    id: String,
    #[serde(rename = "type")]
    resource_type: String,
    attributes: RawAnimeAttributes,
}

#[derive(Deserialize)]
struct RawRelationshipData {
    id: String,
}

#[derive(Deserialize)]
struct RawRelationship {
    data: Option<RawRelationshipData>,
}

#[derive(Deserialize)]
struct RawLibraryEntryRelationships {
    anime: Option<RawRelationship>,
}

#[derive(Deserialize)]
struct RawLibraryEntryAttributes {
    status: Option<String>,
    progress: Option<i64>,
    #[serde(rename = "ratingTwenty")]
    rating_twenty: Option<i64>,
}

#[derive(Deserialize)]
struct RawLibraryEntry {
    id: String,
    attributes: RawLibraryEntryAttributes,
    relationships: RawLibraryEntryRelationships,
}

#[derive(Deserialize)]
struct RawLinks {
    next: Option<String>,
}

#[derive(Deserialize)]
struct RawLibraryEntriesResponse {
    data: Vec<RawLibraryEntry>,
    #[serde(default)]
    included: Vec<RawIncludedResource>,
    links: Option<RawLinks>,
}

/// Fetches the authenticated user's full anime library (all statuses) from
/// Kitsu, sideloading the related anime resource for title/cover/episode
/// data, and following `links.next` until exhausted.
pub async fn fetch_library_entries(access_token: &str, user_id: &str) -> Result<Vec<KitsuMediaListRow>, String> {
    let mut url = format!(
        "{KITSU_API_BASE}/library-entries?filter[user_id]={user_id}&filter[kind]=anime&include=anime&page[limit]=500"
    );
    let mut rows = Vec::new();

    loop {
        let response = send_limited(
            &KITSU_LIMITER,
            HTTP.get(&url).bearer_auth(access_token).header("Accept", "application/vnd.api+json"),
        )
        .await?;

        if !response.status().is_success() {
            return Err(parse_error(response).await);
        }

        let parsed: RawLibraryEntriesResponse = response
            .json()
            .await
            .map_err(|e| format!("failed to parse response: {e}"))?;

        let anime_by_id: HashMap<String, &RawIncludedResource> = parsed
            .included
            .iter()
            .filter(|r| r.resource_type == "anime")
            .map(|r| (r.id.clone(), r))
            .collect();

        for entry in &parsed.data {
            let Some(anime_id) = entry.relationships.anime.as_ref().and_then(|r| r.data.as_ref()).map(|d| &d.id)
            else {
                continue;
            };
            let Some(anime) = anime_by_id.get(anime_id) else {
                continue;
            };
            let Ok(kitsu_id) = anime_id.parse::<i64>() else {
                continue;
            };
            let Ok(entry_id) = entry.id.parse::<i64>() else {
                continue;
            };

            rows.push(KitsuMediaListRow {
                kitsu_id,
                entry_id,
                title: anime
                    .attributes
                    .canonical_title
                    .clone()
                    .unwrap_or_else(|| "Untitled".to_string()),
                cover_image: anime
                    .attributes
                    .poster_image
                    .as_ref()
                    .and_then(|p| p.original.clone().or_else(|| p.medium.clone())),
                episodes: anime.attributes.episode_count,
                format: anime.attributes.subtype.clone(),
                season_year: anime
                    .attributes
                    .start_date
                    .as_ref()
                    .and_then(|d| d.get(0..4))
                    .and_then(|y| y.parse::<i64>().ok()),
                score: entry.attributes.rating_twenty.map(|r| r as f64 / 2.0),
                progress: entry.attributes.progress.unwrap_or(0),
                status: entry.attributes.status.clone().unwrap_or_else(|| "planned".to_string()),
                next_release: anime.attributes.next_release.clone(),
            });
        }

        match parsed.links.and_then(|l| l.next) {
            Some(next) => url = next,
            None => break,
        }
    }

    Ok(rows)
}

/// Maps our internal status vocab to Kitsu's list-status vocab.
/// `ignored`/`pending` are internal-only.
pub fn to_kitsu_status(status: &str) -> Option<&'static str> {
    match status {
        "watching" => Some("current"),
        "completed" => Some("completed"),
        "on_hold" => Some("on_hold"),
        "dropped" => Some("dropped"),
        "plan_to_watch" => Some("planned"),
        _ => None,
    }
}

/// Builds the shared `attributes` object for both `update_list_status` and
/// `create_library_entry` — every field here is optional (`None` = don't
/// touch it on update, or omit it on create).
#[allow(clippy::too_many_arguments)]
fn build_attributes(
    status: &str,
    progress: Option<i64>,
    reconsuming: Option<bool>,
    rating_twenty: Option<i64>,
    notes: Option<&str>,
    reconsume_count: Option<i64>,
    started_at: Option<&str>,
    completed_at: Option<&str>,
) -> serde_json::Value {
    let mut attributes = serde_json::json!({ "status": status });
    if let Some(progress) = progress {
        attributes["progress"] = serde_json::json!(progress);
    }
    if let Some(reconsuming) = reconsuming {
        attributes["reconsuming"] = serde_json::json!(reconsuming);
    }
    if let Some(rating_twenty) = rating_twenty {
        attributes["ratingTwenty"] = serde_json::json!(rating_twenty);
    }
    if let Some(notes) = notes {
        attributes["notes"] = serde_json::json!(notes);
    }
    if let Some(reconsume_count) = reconsume_count {
        attributes["reconsumeCount"] = serde_json::json!(reconsume_count);
    }
    if let Some(started_at) = started_at {
        attributes["startedAt"] = serde_json::json!(format!("{started_at}T00:00:00.000Z"));
    }
    if let Some(completed_at) = completed_at {
        attributes["finishedAt"] = serde_json::json!(format!("{completed_at}T00:00:00.000Z"));
    }
    attributes
}

/// Updates an existing library entry via PATCH. Only ever called against an
/// entry id we already have from a prior sync (see
/// `Db::find_kitsu_entry_by_title`) — creating a brand new entry (e.g. from
/// Search, for a title Kitsu has never tracked for this user) goes through
/// `create_library_entry` instead.
#[allow(clippy::too_many_arguments)]
pub async fn update_list_status(
    access_token: &str,
    entry_id: i64,
    status: &str,
    progress: Option<i64>,
    reconsuming: Option<bool>,
    rating_twenty: Option<i64>,
    notes: Option<&str>,
    reconsume_count: Option<i64>,
    started_at: Option<&str>,
    completed_at: Option<&str>,
) -> Result<(), String> {
    let attributes = build_attributes(
        status,
        progress,
        reconsuming,
        rating_twenty,
        notes,
        reconsume_count,
        started_at,
        completed_at,
    );
    let body = serde_json::json!({
        "data": {
            "id": entry_id.to_string(),
            "type": "libraryEntries",
            "attributes": attributes,
        }
    });

    let response = send_limited(
        &KITSU_LIMITER,
        HTTP.patch(format!("{KITSU_API_BASE}/library-entries/{entry_id}"))
            .bearer_auth(access_token)
            .header("Content-Type", "application/vnd.api+json")
            .header("Accept", "application/vnd.api+json")
            .json(&body),
    )
    .await?;

    if !response.status().is_success() {
        return Err(parse_error(response).await);
    }

    Ok(())
}

/// Creates a brand new library entry via POST — used when adding a title
/// from Search that this Kitsu account has never tracked before (no
/// existing entry id to PATCH). Relationships link it to the user and the
/// anime resource per Kitsu's JSON:API conventions.
#[allow(clippy::too_many_arguments)]
pub async fn create_library_entry(
    access_token: &str,
    user_id: &str,
    kitsu_media_id: i64,
    status: &str,
    progress: Option<i64>,
    reconsuming: Option<bool>,
    rating_twenty: Option<i64>,
    notes: Option<&str>,
    reconsume_count: Option<i64>,
    started_at: Option<&str>,
    completed_at: Option<&str>,
) -> Result<(), String> {
    let mut attributes = build_attributes(
        status,
        progress,
        reconsuming,
        rating_twenty,
        notes,
        reconsume_count,
        started_at,
        completed_at,
    );
    // progress defaults to 0 on create (PATCH can omit it to mean "leave
    // unchanged", but a brand new entry has no prior value to leave alone).
    if progress.is_none() {
        attributes["progress"] = serde_json::json!(0);
    }

    let body = serde_json::json!({
        "data": {
            "type": "libraryEntries",
            "attributes": attributes,
            "relationships": {
                "user": { "data": { "id": user_id, "type": "users" } },
                "anime": { "data": { "id": kitsu_media_id.to_string(), "type": "anime" } },
            },
        }
    });

    let response = send_limited(
        &KITSU_LIMITER,
        HTTP.post(format!("{KITSU_API_BASE}/library-entries"))
            .bearer_auth(access_token)
            .header("Content-Type", "application/vnd.api+json")
            .header("Accept", "application/vnd.api+json")
            .json(&body),
    )
    .await?;

    if !response.status().is_success() {
        return Err(parse_error(response).await);
    }

    Ok(())
}

/// One Kitsu search hit — `rating_twenty` isn't relevant here (search
/// results carry no per-user list data), only catalog metadata.
pub struct KitsuSearchItem {
    pub kitsu_id: i64,
    pub title: String,
    pub cover_image: Option<String>,
    pub episodes: Option<i64>,
    pub format: Option<String>,
}

#[derive(Deserialize)]
struct RawSearchAnimeResource {
    id: String,
    attributes: RawAnimeAttributes,
}

#[derive(Deserialize)]
struct RawSearchResponse {
    data: Vec<RawSearchAnimeResource>,
}

/// Public search — no auth required.
pub async fn search_anime(query: &str) -> Result<Vec<KitsuSearchItem>, String> {
    let response = send_limited(
        &KITSU_LIMITER,
        HTTP.get(format!("{KITSU_API_BASE}/anime"))
            .query(&[("filter[text]", query), ("page[limit]", "20")])
            .header("Accept", "application/vnd.api+json"),
    )
    .await?;

    if !response.status().is_success() {
        return Err(parse_error(response).await);
    }

    let parsed: RawSearchResponse = response
        .json()
        .await
        .map_err(|e| format!("failed to parse response: {e}"))?;

    Ok(parsed
        .data
        .into_iter()
        .filter_map(|resource| {
            let kitsu_id = resource.id.parse::<i64>().ok()?;
            Some(KitsuSearchItem {
                kitsu_id,
                title: resource
                    .attributes
                    .canonical_title
                    .unwrap_or_else(|| "Untitled".to_string()),
                cover_image: resource
                    .attributes
                    .poster_image
                    .and_then(|p| p.original.or(p.medium)),
                episodes: resource.attributes.episode_count,
                format: resource.attributes.subtype,
            })
        })
        .collect())
}

/// Parses a UTC ISO-8601 timestamp (Kitsu's `nextRelease`/`startedAt`-style
/// format, e.g. `"2026-09-01T12:00:00.000Z"`) into seconds since the Unix
/// epoch. Hand-rolled rather than pulling in a datetime crate (the project
/// has none — every other timestamp here is already a plain epoch-seconds
/// `i64`, see `SystemTime::now()` call sites elsewhere) since the format is
/// fixed and narrow: only the date/time prefix is read, everything from the
/// fractional seconds onward is ignored. Returns `None` for anything that
/// doesn't parse rather than guessing.
pub fn parse_iso8601_utc_seconds(s: &str) -> Option<i64> {
    if s.len() < 19 {
        return None;
    }
    let year: i64 = s.get(0..4)?.parse().ok()?;
    let month: i64 = s.get(5..7)?.parse().ok()?;
    let day: i64 = s.get(8..10)?.parse().ok()?;
    let hour: i64 = s.get(11..13)?.parse().ok()?;
    let minute: i64 = s.get(14..16)?.parse().ok()?;
    let second: i64 = s.get(17..19)?.parse().ok()?;

    // Howard Hinnant's days_from_civil algorithm (proleptic Gregorian, no
    // external crate needed for a one-off date->epoch-days conversion).
    let y = if month <= 2 { year - 1 } else { year };
    let era = if y >= 0 { y } else { y - 399 } / 400;
    let yoe = y - era * 400;
    let mp = (month + 9) % 12;
    let doy = (153 * mp + 2) / 5 + day - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    let days_since_epoch = era * 146097 + doe - 719468;

    Some(days_since_epoch * 86400 + hour * 3600 + minute * 60 + second)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_iso8601_utc_seconds_handles_known_timestamps() {
        assert_eq!(parse_iso8601_utc_seconds("1970-01-01T00:00:00.000Z"), Some(0));
        // 2026-09-01T12:00:00Z, checked against a known epoch converter.
        assert_eq!(parse_iso8601_utc_seconds("2026-09-01T12:00:00.000Z"), Some(1_788_264_000));
    }

    #[test]
    fn parse_iso8601_utc_seconds_rejects_malformed_input() {
        assert_eq!(parse_iso8601_utc_seconds(""), None);
        assert_eq!(parse_iso8601_utc_seconds("not-a-date"), None);
    }
}

use crate::db::AnilistMediaListRow;
use crate::http::{send_limited, ANILIST_LIMITER, HTTP};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;

const ANILIST_ENDPOINT: &str = "https://graphql.anilist.co";

const SEASON_QUERY: &str = r#"
query ($season: MediaSeason, $seasonYear: Int) {
  Page(page: 1, perPage: 50) {
    media(season: $season, seasonYear: $seasonYear, type: ANIME, sort: POPULARITY_DESC) {
      id
      title { romaji english }
      coverImage { large }
      episodes
      format
      averageScore
    }
  }
}
"#;

#[derive(Serialize, Clone)]
pub struct AnilistMedia {
    pub id: i64,
    pub title: String,
    pub cover_image: Option<String>,
    pub episodes: Option<i32>,
    pub format: Option<String>,
    pub average_score: Option<i32>,
}

#[derive(Deserialize)]
struct GraphQlResponse {
    data: Option<GraphQlData>,
    errors: Option<Vec<GraphQlError>>,
}

#[derive(Deserialize)]
struct GraphQlError {
    message: String,
    /// Present on 400 "Validation failed" errors — maps each offending
    /// argument to its specific reason (e.g. `progress: ["must not be
    /// greater than the media's episode count"]`). The bare `message` alone
    /// is often just the word "Validation", so without this a validation
    /// failure surfaces to the user with no way to tell what was wrong.
    #[serde(default)]
    validation: Option<HashMap<String, Vec<String>>>,
}

/// Formats a GraphQL error list into a single message, folding in each
/// error's `validation` detail (if present) so failures like "progress
/// exceeds episode count" or "score out of range" are actually visible
/// instead of collapsing to a bare "AniList error: Validation".
fn format_graphql_errors(errors: Vec<GraphQlError>) -> String {
    let messages: Vec<String> = errors
        .into_iter()
        .map(|e| match e.validation {
            Some(validation) if !validation.is_empty() => {
                let detail = validation
                    .into_iter()
                    .flat_map(|(field, msgs)| msgs.into_iter().map(move |m| format!("{field}: {m}")))
                    .collect::<Vec<_>>()
                    .join("; ");
                format!("{} ({detail})", e.message)
            }
            _ => e.message,
        })
        .collect();
    format!("AniList error: {}", messages.join("; "))
}

#[derive(Deserialize)]
struct GraphQlData {
    #[serde(rename = "Page")]
    page: PageData,
}

#[derive(Deserialize)]
struct PageData {
    media: Vec<RawMedia>,
}

#[derive(Deserialize)]
struct RawMedia {
    id: i64,
    title: RawTitle,
    #[serde(rename = "coverImage")]
    cover_image: RawCoverImage,
    episodes: Option<i32>,
    format: Option<String>,
    #[serde(rename = "averageScore")]
    average_score: Option<i32>,
}

#[derive(Deserialize)]
struct RawTitle {
    romaji: Option<String>,
    english: Option<String>,
}

#[derive(Deserialize)]
struct RawCoverImage {
    large: Option<String>,
}

pub async fn fetch_season(season: &str, year: i32) -> Result<Vec<AnilistMedia>, String> {
    let body = serde_json::json!({
        "query": SEASON_QUERY,
        "variables": { "season": season, "seasonYear": year },
    });

    let response = send_limited(&ANILIST_LIMITER, HTTP.post(ANILIST_ENDPOINT).json(&body)).await?;

    let parsed: GraphQlResponse = response
        .json()
        .await
        .map_err(|e| format!("failed to parse response: {e}"))?;

    if let Some(errors) = parsed.errors {
        return Err(format_graphql_errors(errors));
    }

    let media = parsed
        .data
        .ok_or_else(|| "AniList response had no data".to_string())?
        .page
        .media;

    Ok(media
        .into_iter()
        .map(|m| AnilistMedia {
            id: m.id,
            title: m.title.english.or(m.title.romaji).unwrap_or_default(),
            cover_image: m.cover_image.large,
            episodes: m.episodes,
            format: m.format,
            average_score: m.average_score,
        })
        .collect())
}

const SEARCH_QUERY: &str = r#"
query ($search: String) {
  Page(page: 1, perPage: 25) {
    media(search: $search, type: ANIME, sort: SEARCH_MATCH) {
      id
      title { romaji english }
      coverImage { large }
      episodes
      format
      averageScore
    }
  }
}
"#;

/// Public, unauthenticated search — used by the Search view, which queries
/// AniList/MAL/Kitsu in parallel and merges results (see `search_anime` in
/// lib.rs), since no single site's catalog is complete.
pub async fn search_anime(query: &str) -> Result<Vec<AnilistMedia>, String> {
    let body = serde_json::json!({
        "query": SEARCH_QUERY,
        "variables": { "search": query },
    });

    let response = send_limited(&ANILIST_LIMITER, HTTP.post(ANILIST_ENDPOINT).json(&body)).await?;

    let parsed: GraphQlResponse = response
        .json()
        .await
        .map_err(|e| format!("failed to parse response: {e}"))?;

    if let Some(errors) = parsed.errors {
        return Err(format_graphql_errors(errors));
    }

    let media = parsed
        .data
        .ok_or_else(|| "AniList response had no data".to_string())?
        .page
        .media;

    Ok(media
        .into_iter()
        .map(|m| AnilistMedia {
            id: m.id,
            title: m.title.english.or(m.title.romaji).unwrap_or_default(),
            cover_image: m.cover_image.large,
            episodes: m.episodes,
            format: m.format,
            average_score: m.average_score,
        })
        .collect())
}

const VIEWER_QUERY: &str = r#"
query {
  Viewer { id name }
}
"#;

#[derive(Deserialize)]
struct ViewerGraphQlResponse {
    data: Option<ViewerData>,
    errors: Option<Vec<GraphQlError>>,
}

#[derive(Deserialize)]
struct ViewerData {
    #[serde(rename = "Viewer")]
    viewer: Option<RawViewer>,
}

#[derive(Deserialize)]
struct RawViewer {
    id: i64,
    name: String,
}

/// Confirms an access token by asking AniList who it belongs to.
pub async fn fetch_viewer(access_token: &str) -> Result<(i64, String), String> {
    let body = serde_json::json!({ "query": VIEWER_QUERY });

    let response = send_limited(
        &ANILIST_LIMITER,
        HTTP.post(ANILIST_ENDPOINT).bearer_auth(access_token).json(&body),
    )
    .await?;

    let parsed: ViewerGraphQlResponse = response
        .json()
        .await
        .map_err(|e| format!("failed to parse response: {e}"))?;

    if let Some(errors) = parsed.errors {
        return Err(format_graphql_errors(errors));
    }

    let viewer = parsed
        .data
        .and_then(|d| d.viewer)
        .ok_or_else(|| "AniList token did not resolve to a viewer".to_string())?;

    Ok((viewer.id, viewer.name))
}

const SCORE_FORMAT_QUERY: &str = r#"
query {
  Viewer { mediaListOptions { scoreFormat } }
}
"#;

#[derive(Deserialize)]
struct ScoreFormatGraphQlResponse {
    data: Option<ScoreFormatData>,
    errors: Option<Vec<GraphQlError>>,
}

#[derive(Deserialize)]
struct ScoreFormatData {
    #[serde(rename = "Viewer")]
    viewer: Option<RawViewerScoreFormat>,
}

#[derive(Deserialize)]
struct RawViewerScoreFormat {
    #[serde(rename = "mediaListOptions")]
    media_list_options: RawMediaListOptions,
}

#[derive(Deserialize)]
struct RawMediaListOptions {
    #[serde(rename = "scoreFormat")]
    score_format: String,
}

/// AniList's `SaveMediaListEntry` mutation interprets its `score` argument
/// using the *account's own* scoring format (POINT_100, POINT_10_DECIMAL,
/// POINT_10, POINT_5, or POINT_3) rather than always POINT_100 — pushing a
/// raw 0-100 number without checking this would silently corrupt scores for
/// any account not on POINT_100. Fetched once and cached by the caller.
pub async fn fetch_score_format(access_token: &str) -> Result<String, String> {
    let body = serde_json::json!({ "query": SCORE_FORMAT_QUERY });

    let response = send_limited(
        &ANILIST_LIMITER,
        HTTP.post(ANILIST_ENDPOINT).bearer_auth(access_token).json(&body),
    )
    .await?;

    let parsed: ScoreFormatGraphQlResponse = response
        .json()
        .await
        .map_err(|e| format!("failed to parse response: {e}"))?;

    if let Some(errors) = parsed.errors {
        return Err(format_graphql_errors(errors));
    }

    let format = parsed
        .data
        .and_then(|d| d.viewer)
        .map(|v| v.media_list_options.score_format)
        .ok_or_else(|| "AniList token did not resolve to a viewer".to_string())?;

    Ok(format)
}

/// Converts our internal 0-100 score into whatever scale the account's
/// scoreFormat expects, for use only at push time (display/storage always
/// stays 0-100 internally).
pub fn convert_score(score_100: f64, format: &str) -> f64 {
    match format {
        "POINT_100" => score_100,
        "POINT_10_DECIMAL" => score_100 / 10.0,
        "POINT_10" => (score_100 / 10.0).round(),
        "POINT_5" => (score_100 / 20.0).round(),
        "POINT_3" => {
            if score_100 <= 0.0 {
                0.0
            } else if score_100 < 40.0 {
                1.0
            } else if score_100 < 70.0 {
                2.0
            } else {
                3.0
            }
        }
        _ => score_100,
    }
}

const MEDIA_LIST_QUERY: &str = r#"
query ($userId: Int, $type: MediaType!) {
  MediaListCollection(userId: $userId, type: $type) {
    lists {
      entries {
        status
        score(format: POINT_100)
        progress
        media {
          id
          title { romaji english }
          episodes
          format
          season
          seasonYear
          coverImage { large }
        }
      }
    }
  }
}
"#;

#[derive(Deserialize)]
struct MediaListGraphQlResponse {
    data: Option<MediaListData>,
    errors: Option<Vec<GraphQlError>>,
}

#[derive(Deserialize)]
struct MediaListData {
    #[serde(rename = "MediaListCollection")]
    collection: MediaListCollectionRaw,
}

#[derive(Deserialize)]
struct MediaListCollectionRaw {
    lists: Vec<MediaListGroup>,
}

#[derive(Deserialize)]
struct MediaListGroup {
    entries: Vec<RawMediaListEntry>,
}

#[derive(Deserialize)]
struct RawMediaListEntry {
    status: String,
    score: Option<f64>,
    progress: i64,
    media: RawMediaForList,
}

#[derive(Deserialize)]
struct RawMediaForList {
    id: i64,
    title: RawTitle,
    episodes: Option<i32>,
    format: Option<String>,
    season: Option<String>,
    #[serde(rename = "seasonYear")]
    season_year: Option<i32>,
    #[serde(rename = "coverImage")]
    cover_image: RawCoverImage,
}

/// Fetches the authenticated user's full anime list (all statuses) from AniList.
const SAVE_MEDIA_LIST_ENTRY_MUTATION: &str = r#"
mutation ($mediaId: Int, $status: MediaListStatus, $progress: Int, $score: Float, $repeat: Int, $notes: String, $startedAt: FuzzyDateInput, $completedAt: FuzzyDateInput) {
  SaveMediaListEntry(mediaId: $mediaId, status: $status, progress: $progress, score: $score, repeat: $repeat, notes: $notes, startedAt: $startedAt, completedAt: $completedAt) {
    id
  }
}
"#;

/// `{year, month, day}` as AniList's `FuzzyDateInput` expects, parsed from a
/// local `YYYY-MM-DD` string. Returns `serde_json::Value::Null` for `None` or
/// an unparseable string, which AniList treats as "clear the date".
fn fuzzy_date(date: Option<&str>) -> serde_json::Value {
    let Some(date) = date else { return serde_json::Value::Null };
    let parts: Vec<&str> = date.split('-').collect();
    let (Some(y), Some(m), Some(d)) = (
        parts.first().and_then(|s| s.parse::<i32>().ok()),
        parts.get(1).and_then(|s| s.parse::<i32>().ok()),
        parts.get(2).and_then(|s| s.parse::<i32>().ok()),
    ) else {
        return serde_json::Value::Null;
    };
    serde_json::json!({ "year": y, "month": m, "day": d })
}

/// Maps our internal status vocab to AniList's `MediaListStatus` enum.
/// `ignored`/`pending` are internal-only and have no AniList equivalent.
pub fn to_anilist_status(status: &str) -> Option<&'static str> {
    match status {
        "watching" => Some("CURRENT"),
        "completed" => Some("COMPLETED"),
        "on_hold" => Some("PAUSED"),
        "dropped" => Some("DROPPED"),
        "plan_to_watch" => Some("PLANNING"),
        _ => None,
    }
}

#[derive(Deserialize)]
struct MutationGraphQlResponse {
    errors: Option<Vec<GraphQlError>>,
}

/// Pushes a status (and optionally progress/score/rewatch count/notes/dates)
/// change for one entry up to AniList. `score` must already be converted to
/// the account's own scoreFormat (see `convert_score`) — this function sends
/// it through as-is.
#[allow(clippy::too_many_arguments)]
pub async fn update_media_list_entry(
    access_token: &str,
    media_id: i64,
    status: &str,
    progress: Option<i64>,
    score: Option<f64>,
    repeat: Option<i64>,
    notes: Option<&str>,
    started_at: Option<&str>,
    completed_at: Option<&str>,
) -> Result<(), String> {
    let body = serde_json::json!({
        "query": SAVE_MEDIA_LIST_ENTRY_MUTATION,
        "variables": {
            "mediaId": media_id,
            "status": status,
            "progress": progress,
            "score": score,
            "repeat": repeat,
            "notes": notes,
            "startedAt": fuzzy_date(started_at),
            "completedAt": fuzzy_date(completed_at),
        },
    });

    let response = send_limited(
        &ANILIST_LIMITER,
        HTTP.post(ANILIST_ENDPOINT).bearer_auth(access_token).json(&body),
    )
    .await?;

    let parsed: MutationGraphQlResponse = response
        .json()
        .await
        .map_err(|e| format!("failed to parse response: {e}"))?;

    if let Some(errors) = parsed.errors {
        return Err(format_graphql_errors(errors));
    }

    Ok(())
}

pub async fn fetch_media_list_collection(
    access_token: &str,
    user_id: i64,
) -> Result<Vec<AnilistMediaListRow>, String> {
    let body = serde_json::json!({
        "query": MEDIA_LIST_QUERY,
        "variables": { "userId": user_id, "type": "ANIME" },
    });

    let response = send_limited(
        &ANILIST_LIMITER,
        HTTP.post(ANILIST_ENDPOINT).bearer_auth(access_token).json(&body),
    )
    .await?;

    let parsed: MediaListGraphQlResponse = response
        .json()
        .await
        .map_err(|e| format!("failed to parse response: {e}"))?;

    if let Some(errors) = parsed.errors {
        return Err(format_graphql_errors(errors));
    }

    let lists = parsed
        .data
        .ok_or_else(|| "AniList response had no data".to_string())?
        .collection
        .lists;

    Ok(lists
        .into_iter()
        .flat_map(|group| group.entries)
        .map(|entry| AnilistMediaListRow {
            anilist_id: entry.media.id,
            title: entry
                .media
                .title
                .english
                .or(entry.media.title.romaji)
                .unwrap_or_default(),
            cover_image: entry.media.cover_image.large,
            episodes: entry.media.episodes.map(|e| e as i64),
            format: entry.media.format,
            season: entry.media.season,
            season_year: entry.media.season_year.map(|y| y as i64),
            score: entry.score,
            progress: entry.progress,
            status: entry.status,
        })
        .collect())
}

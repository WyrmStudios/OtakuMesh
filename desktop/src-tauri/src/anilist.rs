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

const MATCH_QUERY: &str = r#"
query ($search: String) {
  Page(page: 1, perPage: 1) {
    media(search: $search, type: ANIME, sort: SEARCH_MATCH) {
      id
      title { romaji english }
      coverImage { large }
      episodes
      format
      season
      seasonYear
    }
  }
}
"#;

#[derive(Deserialize)]
struct RawMediaWithSeason {
    id: i64,
    title: RawTitle,
    #[serde(rename = "coverImage")]
    cover_image: RawCoverImage,
    episodes: Option<i32>,
    format: Option<String>,
    season: Option<String>,
    #[serde(rename = "seasonYear")]
    season_year: Option<i32>,
}

#[derive(Deserialize)]
struct MatchGraphQlResponse {
    data: Option<MatchGraphQlData>,
    errors: Option<Vec<GraphQlError>>,
}

#[derive(Deserialize)]
struct MatchGraphQlData {
    #[serde(rename = "Page")]
    page: MatchPageData,
}

#[derive(Deserialize)]
struct MatchPageData {
    media: Vec<RawMediaWithSeason>,
}

/// Top-ranked live search match for a raw scraped title, keeping romaji and
/// english titles separate (unlike `search_anime`'s merged `title`), used by
/// the new-anime detection toast (pairing.rs) to show both and to resolve a
/// browser-detected title to a real AniList entry — this hits AniList's
/// search API directly (rather than a locally cached snapshot from a past
/// sync) so a brand-new/unlisted title can still be matched.
#[derive(Serialize, Clone)]
pub struct AnilistMatch {
    pub id: i64,
    pub romaji_title: String,
    pub english_title: Option<String>,
    pub cover_image: Option<String>,
    pub episodes: Option<i32>,
    pub format: Option<String>,
    pub season_label: Option<String>,
}

fn format_match_season_label(season: &Option<String>, season_year: Option<i32>) -> Option<String> {
    match (season, season_year) {
        (Some(season), Some(year)) => {
            let mut chars = season.chars();
            let capitalized = match chars.next() {
                Some(first) => first.to_uppercase().collect::<String>() + &chars.as_str().to_lowercase(),
                None => String::new(),
            };
            Some(format!("{capitalized} {year}"))
        }
        (None, Some(year)) => Some(year.to_string()),
        _ => None,
    }
}

pub async fn find_best_match(query: &str) -> Result<Option<AnilistMatch>, String> {
    let body = serde_json::json!({
        "query": MATCH_QUERY,
        "variables": { "search": query },
    });

    let response = send_limited(&ANILIST_LIMITER, HTTP.post(ANILIST_ENDPOINT).json(&body)).await?;

    let parsed: MatchGraphQlResponse = response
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

    Ok(media.into_iter().next().map(|m| AnilistMatch {
        id: m.id,
        romaji_title: m.title.romaji.unwrap_or_default(),
        english_title: m.title.english,
        cover_image: m.cover_image.large,
        episodes: m.episodes,
        format: m.format,
        season_label: format_match_season_label(&m.season, m.season_year),
    }))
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
          status
          nextAiringEpisode { episode }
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
    /// The media's own airing status (RELEASING, FINISHED, NOT_YET_RELEASED,
    /// CANCELLED, HIATUS) — distinct from the list entry's own `status`
    /// (CURRENT/COMPLETED/...) at the sibling level in the same query.
    status: Option<String>,
    #[serde(rename = "nextAiringEpisode")]
    next_airing_episode: Option<RawNextAiringEpisode>,
}

#[derive(Deserialize)]
struct RawNextAiringEpisode {
    episode: i32,
}

/// `nextAiringEpisode.episode` is always the *next* episode still to air, so
/// episode-1 is exactly how many have aired so far — safe even without
/// comparing airingAt against "now" ourselves, since AniList only reports it
/// while that episode hasn't aired yet. Once there's no next-airing schedule
/// at all, a FINISHED/CANCELLED show has aired everything it's ever going to;
/// anything else (NOT_YET_RELEASED, or a HIATUS with no schedule published)
/// is simply unknown rather than guessed at. Shared by
/// `fetch_media_list_collection` and `fetch_airing_status_by_ids` so the two
/// call sites can't silently diverge on this logic.
fn aired_episodes_from(
    next_airing_episode: &Option<RawNextAiringEpisode>,
    status: &Option<String>,
    episodes: Option<i32>,
) -> Option<i64> {
    match next_airing_episode {
        Some(next) => Some((next.episode - 1) as i64),
        None => match status.as_deref() {
            Some("FINISHED") | Some("CANCELLED") => episodes.map(|e| e as i64),
            _ => None,
        },
    }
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

/// Builds the GraphQL variables for `update_media_list_entry`, kept separate
/// so it's testable without a network call. Optional fields are omitted
/// entirely rather than sent as an explicit `null` when absent: AniList's
/// validator runs type checks (e.g. "score: The score must be a number.")
/// against any key present in the input regardless of its value, so
/// `"score": null` fails validation even though the field is nullable — only
/// a fully absent key is treated as "leave unset."
#[allow(clippy::too_many_arguments)]
fn build_update_variables(
    media_id: i64,
    status: &str,
    progress: Option<i64>,
    score: Option<f64>,
    repeat: Option<i64>,
    notes: Option<&str>,
    started_at: Option<&str>,
    completed_at: Option<&str>,
) -> serde_json::Value {
    let mut variables = serde_json::json!({
        "mediaId": media_id,
        "status": status,
    });
    let vars = variables.as_object_mut().expect("variables is always a JSON object");
    if let Some(progress) = progress {
        vars.insert("progress".to_string(), serde_json::json!(progress));
    }
    if let Some(score) = score {
        vars.insert("score".to_string(), serde_json::json!(score));
    }
    if let Some(repeat) = repeat {
        vars.insert("repeat".to_string(), serde_json::json!(repeat));
    }
    if let Some(notes) = notes {
        vars.insert("notes".to_string(), serde_json::json!(notes));
    }
    if started_at.is_some() {
        vars.insert("startedAt".to_string(), fuzzy_date(started_at));
    }
    if completed_at.is_some() {
        vars.insert("completedAt".to_string(), fuzzy_date(completed_at));
    }
    variables
}

/// Pushes a status (and optionally progress/score/rewatch count/notes/dates)
/// change for one entry up to AniList. `score` must already be converted to
/// the account's own scoreFormat (see `convert_score`) — this function sends
/// it through as-is. See `build_update_variables` for why absent optional
/// fields are omitted rather than sent as `null`.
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
    let variables = build_update_variables(
        media_id,
        status,
        progress,
        score,
        repeat,
        notes,
        started_at,
        completed_at,
    );

    let body = serde_json::json!({
        "query": SAVE_MEDIA_LIST_ENTRY_MUTATION,
        "variables": variables,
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
        .map(|entry| {
            let title_english = entry.media.title.english;
            let title_romaji = entry.media.title.romaji;
            let aired_episodes = aired_episodes_from(
                &entry.media.next_airing_episode,
                &entry.media.status,
                entry.media.episodes,
            );
            AnilistMediaListRow {
                anilist_id: entry.media.id,
                title: title_english.clone().or(title_romaji.clone()).unwrap_or_default(),
                title_english,
                title_romaji,
                cover_image: entry.media.cover_image.large,
                episodes: entry.media.episodes.map(|e| e as i64),
                format: entry.media.format,
                season: entry.media.season,
                season_year: entry.media.season_year.map(|y| y as i64),
                score: entry.score,
                progress: entry.progress,
                status: entry.status,
                aired_episodes,
            }
        })
        .collect())
}

const AIRING_STATUS_QUERY: &str = r#"
query ($ids: [Int]) {
  Page(page: 1, perPage: 50) {
    media(id_in: $ids, type: ANIME) {
      id
      episodes
      status
      nextAiringEpisode { episode }
    }
  }
}
"#;

#[derive(Deserialize)]
struct RawAiringMedia {
    id: i64,
    episodes: Option<i32>,
    status: Option<String>,
    #[serde(rename = "nextAiringEpisode")]
    next_airing_episode: Option<RawNextAiringEpisode>,
}

#[derive(Deserialize)]
struct AiringGraphQlResponse {
    data: Option<AiringGraphQlData>,
    errors: Option<Vec<GraphQlError>>,
}

#[derive(Deserialize)]
struct AiringGraphQlData {
    #[serde(rename = "Page")]
    page: AiringPageData,
}

#[derive(Deserialize)]
struct AiringPageData {
    media: Vec<RawAiringMedia>,
}

/// Public, unauthenticated batch lookup of "how many episodes has this
/// AniList entry aired" for arbitrary AniList ids — unlike
/// `fetch_media_list_collection`, this doesn't require the requesting user to
/// have AniList connected or the title to be on their own AniList list, so it
/// covers titles only ever matched to MAL/Kitsu (see
/// `Db::unresolved_active_titles_with_site_ids` and
/// `notify_new_available_episodes` in lib.rs, which resolves an AniList id
/// for such a title via `id_mappings` or a live title search before calling
/// this). Chunked into AniList's 50-per-page limit; each chunk is a separate
/// rate-limited request.
pub async fn fetch_airing_status_by_ids(ids: &[i64]) -> Result<HashMap<i64, Option<i64>>, String> {
    let mut result = HashMap::new();
    for chunk in ids.chunks(50) {
        let body = serde_json::json!({
            "query": AIRING_STATUS_QUERY,
            "variables": { "ids": chunk },
        });

        let response = send_limited(&ANILIST_LIMITER, HTTP.post(ANILIST_ENDPOINT).json(&body)).await?;

        let parsed: AiringGraphQlResponse = response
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

        for m in media {
            let aired = aired_episodes_from(&m.next_airing_episode, &m.status, m.episodes);
            result.insert(m.id, aired);
        }
    }
    Ok(result)
}

#[cfg(test)]
mod tests {
    use super::*;

    // Regression test: an absent score must not appear as an explicit
    // `"score": null` in the GraphQL variables, since AniList's validator
    // rejects null for a typed argument even though the field is nullable —
    // only a fully missing key is accepted as "leave unset".
    #[test]
    fn build_update_variables_omits_absent_score() {
        let vars = build_update_variables(123, "CURRENT", Some(5), None, None, None, None, None);
        let obj = vars.as_object().unwrap();
        assert!(!obj.contains_key("score"), "expected no score key, got {vars}");
        assert_eq!(obj.get("progress").unwrap(), 5);
    }

    #[test]
    fn build_update_variables_includes_present_score() {
        let vars = build_update_variables(123, "COMPLETED", None, Some(85.0), None, None, None, None);
        let obj = vars.as_object().unwrap();
        assert_eq!(obj.get("score").unwrap(), 85.0);
        assert!(!obj.contains_key("progress"));
    }

    #[test]
    fn build_update_variables_omits_all_absent_optionals() {
        let vars = build_update_variables(123, "PLANNING", None, None, None, None, None, None);
        let obj = vars.as_object().unwrap();
        let keys: Vec<&str> = obj.keys().map(|s| s.as_str()).collect();
        assert_eq!(keys.len(), 2, "expected only mediaId+status, got {keys:?}");
    }
}

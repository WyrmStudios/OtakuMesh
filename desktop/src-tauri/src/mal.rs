use crate::db::MalMediaListRow;
use crate::http::{send_limited, MAL_LIMITER, HTTP};
use serde::Deserialize;

const MAL_AUTH_ENDPOINT: &str = "https://myanimelist.net/v1/oauth2/authorize";
const MAL_TOKEN_ENDPOINT: &str = "https://myanimelist.net/v1/oauth2/token";
const MAL_API_BASE: &str = "https://api.myanimelist.net/v2";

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
struct MalErrorBody {
    error: Option<String>,
    message: Option<String>,
}

async fn parse_error(response: reqwest::Response) -> String {
    let status = response.status();
    match response.json::<MalErrorBody>().await {
        Ok(body) => format!(
            "{}: {}",
            body.error.unwrap_or_else(|| status.to_string()),
            body.message.unwrap_or_default()
        ),
        Err(_) => format!("MAL request failed with status {status}"),
    }
}

/// Builds the MAL authorization URL. MAL's PKCE implementation only supports
/// `code_challenge_method=plain`, so the challenge is just the verifier itself.
pub fn authorize_url(client_id: &str, code_verifier: &str, redirect_uri: &str) -> String {
    let mut url = reqwest::Url::parse(MAL_AUTH_ENDPOINT).expect("static MAL auth URL is valid");
    url.query_pairs_mut()
        .append_pair("response_type", "code")
        .append_pair("client_id", client_id)
        .append_pair("code_challenge", code_verifier)
        .append_pair("code_challenge_method", "plain")
        .append_pair("redirect_uri", redirect_uri);
    url.into()
}

pub async fn exchange_code(
    client_id: &str,
    code: &str,
    code_verifier: &str,
    redirect_uri: &str,
) -> Result<TokenResponse, String> {
    let params = [
        ("client_id", client_id),
        ("grant_type", "authorization_code"),
        ("code", code),
        ("code_verifier", code_verifier),
        ("redirect_uri", redirect_uri),
    ];

    let response = send_limited(&MAL_LIMITER, HTTP.post(MAL_TOKEN_ENDPOINT).form(&params)).await?;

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

pub async fn refresh_access_token(client_id: &str, refresh_token: &str) -> Result<TokenResponse, String> {
    let params = [
        ("client_id", client_id),
        ("grant_type", "refresh_token"),
        ("refresh_token", refresh_token),
    ];

    let response = send_limited(&MAL_LIMITER, HTTP.post(MAL_TOKEN_ENDPOINT).form(&params)).await?;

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
struct RawViewer {
    id: i64,
    name: String,
}

pub async fn fetch_viewer(access_token: &str) -> Result<(i64, String), String> {
    let response = send_limited(
        &MAL_LIMITER,
        HTTP.get(format!("{MAL_API_BASE}/users/@me")).bearer_auth(access_token),
    )
    .await?;

    if !response.status().is_success() {
        return Err(parse_error(response).await);
    }

    let viewer: RawViewer = response
        .json()
        .await
        .map_err(|e| format!("failed to parse response: {e}"))?;

    Ok((viewer.id, viewer.name))
}

#[derive(Deserialize)]
struct RawMainPicture {
    large: Option<String>,
    medium: Option<String>,
}

#[derive(Deserialize)]
struct RawStartSeason {
    year: Option<i64>,
    season: Option<String>,
}

#[derive(Deserialize)]
struct RawListStatus {
    status: Option<String>,
    score: Option<i64>,
    num_episodes_watched: Option<i64>,
}

#[derive(Deserialize)]
struct RawAnimeNode {
    id: i64,
    title: String,
    main_picture: Option<RawMainPicture>,
    num_episodes: Option<i64>,
    media_type: Option<String>,
    start_season: Option<RawStartSeason>,
}

#[derive(Deserialize)]
struct RawAnimeListEntry {
    node: RawAnimeNode,
    list_status: Option<RawListStatus>,
}

#[derive(Deserialize)]
struct RawPaging {
    next: Option<String>,
}

#[derive(Deserialize)]
struct RawAnimeListResponse {
    data: Vec<RawAnimeListEntry>,
    paging: Option<RawPaging>,
}

/// One MAL search hit — `mean` is MAL's own 0-10 scale (distinct from
/// AniList's 0-100 `averageScore`), left unconverted here; the caller
/// (lib.rs's `search_anime` merge) normalizes it to the shared 0-100 display
/// scale.
pub struct MalSearchItem {
    pub mal_id: i64,
    pub title: String,
    pub cover_image: Option<String>,
    pub episodes: Option<i64>,
    pub format: Option<String>,
    pub mean: Option<f64>,
}

#[derive(Deserialize)]
struct RawSearchNode {
    id: i64,
    title: String,
    main_picture: Option<RawMainPicture>,
    num_episodes: Option<i64>,
    media_type: Option<String>,
    mean: Option<f64>,
}

#[derive(Deserialize)]
struct RawSearchEntry {
    node: RawSearchNode,
}

#[derive(Deserialize)]
struct RawSearchResponse {
    data: Vec<RawSearchEntry>,
}

/// Public search — MAL allows client-id-only auth (no user access token) for
/// read endpoints like this one, so this works whether or not the user has
/// connected their MAL account.
pub async fn search_anime(client_id: &str, query: &str) -> Result<Vec<MalSearchItem>, String> {
    let response = send_limited(
        &MAL_LIMITER,
        HTTP.get(format!("{MAL_API_BASE}/anime"))
            .header("X-MAL-CLIENT-ID", client_id)
            .query(&[
                ("q", query),
                ("fields", "id,title,main_picture,num_episodes,media_type,mean"),
                ("limit", "25"),
            ]),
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
        .map(|entry| MalSearchItem {
            mal_id: entry.node.id,
            title: entry.node.title,
            cover_image: entry.node.main_picture.and_then(|p| p.large.or(p.medium)),
            episodes: entry.node.num_episodes,
            format: entry.node.media_type,
            mean: entry.node.mean,
        })
        .collect())
}

/// Fetches the authenticated user's full anime list (all statuses) from MAL,
/// following `paging.next` until exhausted.
pub async fn fetch_anime_list(access_token: &str) -> Result<Vec<MalMediaListRow>, String> {
    let mut url = format!(
        "{MAL_API_BASE}/users/@me/animelist?fields=list_status,num_episodes,media_type,start_season,main_picture&limit=1000&nsfw=true"
    );
    let mut rows = Vec::new();

    loop {
        let response = send_limited(&MAL_LIMITER, HTTP.get(&url).bearer_auth(access_token)).await?;

        if !response.status().is_success() {
            return Err(parse_error(response).await);
        }

        let parsed: RawAnimeListResponse = response
            .json()
            .await
            .map_err(|e| format!("failed to parse response: {e}"))?;

        for entry in parsed.data {
            let list_status = entry.list_status.unwrap_or(RawListStatus {
                status: None,
                score: None,
                num_episodes_watched: None,
            });
            rows.push(MalMediaListRow {
                mal_id: entry.node.id,
                title: entry.node.title,
                cover_image: entry
                    .node
                    .main_picture
                    .and_then(|p| p.large.or(p.medium)),
                episodes: entry.node.num_episodes,
                format: entry.node.media_type,
                season: entry.node.start_season.as_ref().and_then(|s| s.season.clone()),
                season_year: entry.node.start_season.and_then(|s| s.year),
                score: list_status.score.filter(|s| *s > 0).map(|s| s as f64),
                progress: list_status.num_episodes_watched.unwrap_or(0),
                status: list_status.status.unwrap_or_else(|| "plan_to_watch".to_string()),
            });
        }

        match parsed.paging.and_then(|p| p.next) {
            Some(next) => url = next,
            None => break,
        }
    }

    Ok(rows)
}

/// Maps our internal status vocab to MAL's list-status vocab, which is
/// already almost identical. `ignored`/`pending` are internal-only.
pub fn to_mal_status(status: &str) -> Option<&'static str> {
    match status {
        "watching" => Some("watching"),
        "completed" => Some("completed"),
        "on_hold" => Some("on_hold"),
        "dropped" => Some("dropped"),
        "plan_to_watch" => Some("plan_to_watch"),
        _ => None,
    }
}

#[allow(clippy::too_many_arguments)]
pub async fn update_list_status(
    access_token: &str,
    mal_id: i64,
    status: &str,
    progress: Option<i64>,
    is_rewatching: Option<bool>,
    score: Option<i64>,
    num_times_rewatched: Option<i64>,
    notes: Option<&str>,
    started_at: Option<&str>,
    completed_at: Option<&str>,
) -> Result<(), String> {
    let mut params = vec![("status".to_string(), status.to_string())];
    if let Some(progress) = progress {
        params.push(("num_watched_episodes".to_string(), progress.to_string()));
    }
    if let Some(is_rewatching) = is_rewatching {
        params.push(("is_rewatching".to_string(), is_rewatching.to_string()));
    }
    if let Some(score) = score {
        params.push(("score".to_string(), score.to_string()));
    }
    if let Some(num_times_rewatched) = num_times_rewatched {
        params.push(("num_times_rewatched".to_string(), num_times_rewatched.to_string()));
    }
    if let Some(notes) = notes {
        params.push(("comments".to_string(), notes.to_string()));
    }
    if let Some(started_at) = started_at {
        params.push(("start_date".to_string(), started_at.to_string()));
    }
    if let Some(completed_at) = completed_at {
        params.push(("finish_date".to_string(), completed_at.to_string()));
    }

    let response = send_limited(
        &MAL_LIMITER,
        HTTP.patch(format!("{MAL_API_BASE}/anime/{mal_id}/my_list_status"))
            .bearer_auth(access_token)
            .form(&params),
    )
    .await?;

    if !response.status().is_success() {
        return Err(parse_error(response).await);
    }

    Ok(())
}

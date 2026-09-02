mod anilist;
mod db;
mod episode_label;
mod http;
mod id_map;
mod jobs;
mod kitsu;
mod library;
mod mal;
mod pairing;
mod url_template;

use anilist::AnilistMedia;
use db::{
    AnimeDetails, AnimeListEntry, Db, PlayPreference, SyncConflictEntry, ANILIST_ACCESS_TOKEN_KEY,
    ANILIST_SCORE_FORMAT_KEY, ANILIST_TOKEN_EXPIRES_AT_KEY, ANILIST_USERNAME_KEY, ANILIST_USER_ID_KEY,
    DEFAULT_EPISODE_COMPLETE_THRESHOLD, EPISODE_COMPLETE_THRESHOLD_KEY, KITSU_ACCESS_TOKEN_KEY,
    KITSU_REFRESH_TOKEN_KEY, KITSU_TOKEN_EXPIRES_AT_KEY, KITSU_USERNAME_KEY, KITSU_USER_ID_KEY,
    MAL_ACCESS_TOKEN_KEY, MAL_CLIENT_ID_KEY, MAL_REFRESH_TOKEN_KEY, MAL_TOKEN_EXPIRES_AT_KEY,
    MAL_USERNAME_KEY,
};
use jobs::{Job, JobKind, JobQueue};
use library::LibraryWatcher;
use pairing::{
    AppState, MalPendingAuth, MalPendingState, PairingState, PendingSearchState, SearchMode, TickMatchCache,
};
use std::time::{SystemTime, UNIX_EPOCH};
use tauri::{Emitter, Manager};
use tauri_plugin_dialog::DialogExt;
use tauri_plugin_notification::NotificationExt;
use tauri_plugin_opener::OpenerExt;
use uuid::Uuid;

const ANIME_LIST_DOUBLE_CLICK_KEY: &str = "anime_list_double_click_action";
const ANIME_LIST_MIDDLE_CLICK_KEY: &str = "anime_list_middle_click_action";
const ANIME_LIST_TITLE_LANGUAGE_KEY: &str = "anime_list_title_language";
const DEFAULT_DOUBLE_CLICK_ACTION: &str = "none";
const DEFAULT_MIDDLE_CLICK_ACTION: &str = "view_info";
const DEFAULT_TITLE_LANGUAGE: &str = "romaji";

const VALID_STATUSES: [&str; 6] = [
    db::STATUS_WATCHING,
    db::STATUS_COMPLETED,
    db::STATUS_ON_HOLD,
    db::STATUS_DROPPED,
    db::STATUS_PLAN_TO_WATCH,
    db::STATUS_IGNORED,
];

fn now_secs() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .expect("system clock before unix epoch")
        .as_secs() as i64
}

/// Generates a PKCE code verifier by concatenating UUIDs (32 lowercase hex
/// chars each, all within PKCE's "unreserved" charset) to land comfortably in
/// RFC 7636's required 43-128 char range, without adding a `rand` dependency.
fn generate_pkce_verifier() -> String {
    format!(
        "{}{}{}",
        Uuid::new_v4().simple(),
        Uuid::new_v4().simple(),
        Uuid::new_v4().simple()
    )
}

#[tauri::command]
fn start_pairing_mode(state: tauri::State<PairingState>) {
    state.activate();
}

#[tauri::command]
fn get_connection_status(state: tauri::State<PairingState>) -> bool {
    state.is_connected()
}

#[tauri::command]
async fn refresh_id_map(db: tauri::State<'_, Db>) -> Result<(), String> {
    id_map::refresh(&db).await
}

#[tauri::command]
fn get_id_map_status(db: tauri::State<Db>) -> Result<(i64, Option<i64>), String> {
    let count = db.id_mapping_count().map_err(|e| e.to_string())?;
    let last_refresh = db.get_id_map_last_refresh().map_err(|e| e.to_string())?;
    Ok((count, last_refresh))
}

#[tauri::command]
async fn get_anilist_season(season: String, year: i32) -> Result<Vec<AnilistMedia>, String> {
    anilist::fetch_season(&season, year).await
}

#[derive(serde::Serialize)]
struct SearchResult {
    anilist_id: Option<i64>,
    mal_id: Option<i64>,
    kitsu_id: Option<i64>,
    title: String,
    cover_image: Option<String>,
    episodes: Option<i64>,
    format: Option<String>,
    average_score: Option<f64>,
}

/// Searches AniList, MAL, and Kitsu concurrently — no single site's catalog
/// is complete, so a title missing from one may still be found on another —
/// then merges the three result sets into one deduplicated list using the
/// same `id_mappings` cross-reference `get_sync_conflicts` already relies on
/// to match titles across sites. A site that errors (not connected, no MAL
/// client id configured, network hiccup) is just skipped rather than failing
/// the whole search.
#[tauri::command]
async fn search_anime(db: tauri::State<'_, Db>, query: String) -> Result<Vec<SearchResult>, String> {
    let query = query.trim();
    if query.is_empty() {
        return Ok(Vec::new());
    }

    let mal_client_id = db.get_config(MAL_CLIENT_ID_KEY).ok().flatten();

    let (anilist_results, mal_results, kitsu_results) = tokio::join!(
        anilist::search_anime(query),
        async {
            match &mal_client_id {
                Some(client_id) => mal::search_anime(client_id, query).await,
                None => Ok(Vec::new()),
            }
        },
        kitsu::search_anime(query),
    );

    let mut results: Vec<SearchResult> = Vec::new();
    let mut seen_anilist: std::collections::HashSet<i64> = std::collections::HashSet::new();
    let mut seen_mal: std::collections::HashSet<i64> = std::collections::HashSet::new();
    let mut seen_kitsu: std::collections::HashSet<i64> = std::collections::HashSet::new();
    // Fallback dedup for when `id_mappings` (Fribb) has no cross-reference
    // for this title yet — without it, the same anime shows up twice (once
    // under AniList's English title, once under MAL's/Kitsu's own Romaji
    // title) purely because the id-based dedup above found no link between
    // them. Same normalized-title rule the rest of the app already uses for
    // cross-site identity (see CLAUDE.md's title-matching gotchas).
    let mut seen_titles: std::collections::HashSet<String> = std::collections::HashSet::new();

    if let Ok(anilist_results) = anilist_results {
        for m in anilist_results {
            let mal_id = db.find_mal_id_by_anilist_id(m.id).unwrap_or_default();
            let kitsu_id = db.find_kitsu_id_by_anilist_id(m.id).unwrap_or_default();
            seen_anilist.insert(m.id);
            if let Some(id) = mal_id {
                seen_mal.insert(id);
            }
            if let Some(id) = kitsu_id {
                seen_kitsu.insert(id);
            }
            seen_titles.insert(m.title.trim().to_lowercase());
            results.push(SearchResult {
                anilist_id: Some(m.id),
                mal_id,
                kitsu_id,
                title: m.title,
                cover_image: m.cover_image,
                episodes: m.episodes.map(|e| e as i64),
                format: m.format,
                average_score: m.average_score.map(|s| s as f64),
            });
        }
    } else if let Err(e) = anilist_results {
        eprintln!("OtakuMesh: AniList search failed: {e}");
    }

    if let Ok(mal_results) = mal_results {
        for item in mal_results {
            if seen_mal.contains(&item.mal_id) {
                continue;
            }
            let normalized_title = item.title.trim().to_lowercase();
            if seen_titles.contains(&normalized_title) {
                continue;
            }
            let anilist_id = db.find_anilist_id_by_mal_id(item.mal_id).unwrap_or_default();
            let kitsu_id = db.find_kitsu_id_by_mal_id(item.mal_id).unwrap_or_default();
            if let Some(id) = anilist_id {
                if seen_anilist.contains(&id) {
                    continue;
                }
            }
            seen_mal.insert(item.mal_id);
            if let Some(id) = kitsu_id {
                seen_kitsu.insert(id);
            }
            seen_titles.insert(normalized_title);
            results.push(SearchResult {
                anilist_id,
                mal_id: Some(item.mal_id),
                kitsu_id,
                title: item.title,
                cover_image: item.cover_image,
                episodes: item.episodes,
                format: item.format,
                average_score: item.mean.map(|m| m * 10.0),
            });
        }
    } else if let Err(e) = mal_results {
        eprintln!("OtakuMesh: MAL search failed: {e}");
    }

    if let Ok(kitsu_results) = kitsu_results {
        for item in kitsu_results {
            if seen_kitsu.contains(&item.kitsu_id) {
                continue;
            }
            let normalized_title = item.title.trim().to_lowercase();
            if seen_titles.contains(&normalized_title) {
                continue;
            }
            let anilist_id = db.find_anilist_id_by_kitsu_id(item.kitsu_id).unwrap_or_default();
            let mal_id = db.find_mal_id_by_kitsu_id(item.kitsu_id).unwrap_or_default();
            if let Some(id) = anilist_id {
                if seen_anilist.contains(&id) {
                    continue;
                }
            }
            if let Some(id) = mal_id {
                if seen_mal.contains(&id) {
                    continue;
                }
            }
            seen_titles.insert(normalized_title);
            results.push(SearchResult {
                anilist_id,
                mal_id,
                kitsu_id: Some(item.kitsu_id),
                title: item.title,
                cover_image: item.cover_image,
                episodes: item.episodes,
                format: item.format,
                average_score: None,
            });
        }
    } else if let Err(e) = kitsu_results {
        eprintln!("OtakuMesh: Kitsu search failed: {e}");
    }

    Ok(results)
}

#[tauri::command]
fn get_anime_list(db: tauri::State<Db>) -> Result<Vec<AnimeListEntry>, String> {
    db.get_anime_list().map_err(|e| e.to_string())
}

/// Prefills the Edit dialog when opened from an Anime List row. `None` means
/// this title has no local `anime_status` row at all yet (shouldn't normally
/// happen for a row already in the list, but the dialog falls back to blank
/// defaults either way).
#[tauri::command]
fn get_anime_details(db: tauri::State<Db>, title: String) -> Result<Option<AnimeDetails>, String> {
    db.get_anime_details(&title).map_err(|e| e.to_string())
}

#[tauri::command]
async fn set_anime_status(
    db: tauri::State<'_, Db>,
    title: String,
    status: String,
) -> Result<(), String> {
    if !VALID_STATUSES.contains(&status.as_str()) {
        return Err(format!("invalid status: {status}"));
    }
    db.set_anime_status(&title, &status, now_secs())
        .map_err(|e| e.to_string())?;

    if let Some(anilist_status) = anilist::to_anilist_status(&status) {
        let access_token = db.get_config(ANILIST_ACCESS_TOKEN_KEY).map_err(|e| e.to_string())?;
        let media_id = db.find_anilist_id_by_title(&title).map_err(|e| e.to_string())?;
        if let (Some(access_token), Some(media_id)) = (access_token, media_id) {
            if let Err(e) = anilist::update_media_list_entry(&access_token, media_id, anilist_status, None, None, None, None, None, None).await {
                eprintln!("OtakuMesh: failed to push status to AniList: {e}");
            }
        }
    }

    if let Some(mal_status) = mal::to_mal_status(&status) {
        let mal_id = db.find_mal_id_by_title(&title).map_err(|e| e.to_string())?;
        if let Some(mal_id) = mal_id {
            match get_valid_mal_access_token(&db).await {
                Ok(access_token) => {
                    if let Err(e) = mal::update_list_status(&access_token, mal_id, mal_status, None, None, None, None, None, None, None).await {
                        eprintln!("OtakuMesh: failed to push status to MAL: {e}");
                    }
                }
                Err(e) => eprintln!("OtakuMesh: failed to push status to MAL: {e}"),
            }
        }
    }

    if let Some(kitsu_status) = kitsu::to_kitsu_status(&status) {
        let entry_id = db.find_kitsu_entry_by_title(&title).map_err(|e| e.to_string())?;
        if let Some(entry_id) = entry_id {
            match get_valid_kitsu_access_token(&db).await {
                Ok(access_token) => {
                    if let Err(e) = kitsu::update_list_status(&access_token, entry_id, kitsu_status, None, None, None, None, None, None, None).await {
                        eprintln!("OtakuMesh: failed to push status to Kitsu: {e}");
                    }
                }
                Err(e) => eprintln!("OtakuMesh: failed to push status to Kitsu: {e}"),
            }
        }
    }

    Ok(())
}

#[tauri::command]
fn add_anime_tag(db: tauri::State<Db>, title: String, tag: String) -> Result<(), String> {
    let tag = tag.trim();
    if tag.is_empty() {
        return Err("tag cannot be empty".to_string());
    }
    db.add_anime_tag(&title, tag).map_err(|e| e.to_string())
}

#[tauri::command]
fn remove_anime_tag(db: tauri::State<Db>, title: String, tag: String) -> Result<(), String> {
    db.remove_anime_tag(&title, &tag).map_err(|e| e.to_string())
}

#[tauri::command]
fn get_all_tags(db: tauri::State<Db>) -> Result<Vec<String>, String> {
    db.get_all_tags().map_err(|e| e.to_string())
}

#[tauri::command]
fn create_tag(db: tauri::State<Db>, name: String) -> Result<(), String> {
    let name = name.trim();
    if name.is_empty() {
        return Err("tag name cannot be empty".to_string());
    }
    db.create_tag(name).map_err(|e| e.to_string())
}

#[tauri::command]
fn delete_tag(db: tauri::State<Db>, name: String) -> Result<(), String> {
    db.delete_tag(&name).map_err(|e| e.to_string())
}

/// Cleans up the raw scraped-title stub row left by `ensure_anime_status`
/// once the new-title toast is confirmed under a different (matched) title —
/// see `db::Db::discard_pending_anime`.
#[tauri::command]
fn discard_pending_anime(db: tauri::State<Db>, title: String) -> Result<(), String> {
    db.discard_pending_anime(&title).map_err(|e| e.to_string())
}

#[derive(serde::Serialize)]
struct AnilistConnectionStatus {
    connected: bool,
    username: Option<String>,
}

#[tauri::command]
fn get_anilist_connection_status(db: tauri::State<Db>) -> Result<AnilistConnectionStatus, String> {
    let token = db.get_config(ANILIST_ACCESS_TOKEN_KEY).map_err(|e| e.to_string())?;
    let username = db.get_config(ANILIST_USERNAME_KEY).map_err(|e| e.to_string())?;
    Ok(AnilistConnectionStatus {
        connected: token.is_some(),
        username,
    })
}

async fn do_sync_anilist(db: &Db) -> Result<i64, String> {
    let access_token = db
        .get_config(ANILIST_ACCESS_TOKEN_KEY)
        .map_err(|e| e.to_string())?
        .ok_or_else(|| "AniList is not connected".to_string())?;
    let user_id: i64 = db
        .get_config(ANILIST_USER_ID_KEY)
        .map_err(|e| e.to_string())?
        .ok_or_else(|| "AniList is not connected".to_string())?
        .parse()
        .map_err(|_| "invalid stored AniList user id".to_string())?;

    let rows = anilist::fetch_media_list_collection(&access_token, user_id).await?;
    let count = rows.len() as i64;
    db.replace_anilist_media_list(&rows, now_secs())
        .map_err(|e| e.to_string())?;
    Ok(count)
}

#[tauri::command]
async fn sync_anilist_list(db: tauri::State<'_, Db>) -> Result<i64, String> {
    do_sync_anilist(&db).await
}

#[tauri::command]
fn disconnect_anilist(db: tauri::State<Db>) -> Result<(), String> {
    db.delete_config(ANILIST_ACCESS_TOKEN_KEY).map_err(|e| e.to_string())?;
    db.delete_config(ANILIST_TOKEN_EXPIRES_AT_KEY).map_err(|e| e.to_string())?;
    db.delete_config(ANILIST_USER_ID_KEY).map_err(|e| e.to_string())?;
    db.delete_config(ANILIST_USERNAME_KEY).map_err(|e| e.to_string())?;
    db.delete_config(ANILIST_SCORE_FORMAT_KEY).map_err(|e| e.to_string())?;
    db.replace_anilist_media_list(&[], now_secs())
        .map_err(|e| e.to_string())?;
    Ok(())
}

#[tauri::command]
fn start_mal_pairing(mal_pending: tauri::State<MalPendingState>, client_id: String) -> Result<String, String> {
    let client_id = client_id.trim().to_string();
    if client_id.is_empty() {
        return Err("MAL client id is not configured".to_string());
    }
    let code_verifier = generate_pkce_verifier();
    let redirect_uri = format!("http://localhost:{}/mal/callback", pairing::PAIRING_PORT);
    let url = mal::authorize_url(&client_id, &code_verifier, &redirect_uri);
    mal_pending.set(MalPendingAuth {
        client_id,
        code_verifier,
    });
    Ok(url)
}

#[derive(serde::Serialize)]
struct MalConnectionStatus {
    connected: bool,
    username: Option<String>,
}

#[tauri::command]
fn get_mal_connection_status(db: tauri::State<Db>) -> Result<MalConnectionStatus, String> {
    let token = db.get_config(MAL_ACCESS_TOKEN_KEY).map_err(|e| e.to_string())?;
    let username = db.get_config(MAL_USERNAME_KEY).map_err(|e| e.to_string())?;
    Ok(MalConnectionStatus {
        connected: token.is_some(),
        username,
    })
}

/// Returns a MAL access token guaranteed valid for at least the next minute,
/// refreshing it first if it's expired or about to be.
async fn get_valid_mal_access_token(db: &Db) -> Result<String, String> {
    let access_token = db
        .get_config(MAL_ACCESS_TOKEN_KEY)
        .map_err(|e| e.to_string())?
        .ok_or_else(|| "MyAnimeList is not connected".to_string())?;
    let expires_at: i64 = db
        .get_config(MAL_TOKEN_EXPIRES_AT_KEY)
        .map_err(|e| e.to_string())?
        .and_then(|s| s.parse().ok())
        .unwrap_or(0);

    if now_secs() < expires_at - 60 {
        return Ok(access_token);
    }

    let client_id = db
        .get_config(MAL_CLIENT_ID_KEY)
        .map_err(|e| e.to_string())?
        .ok_or_else(|| "MyAnimeList session expired — please reconnect".to_string())?;
    let refresh_token = db
        .get_config(MAL_REFRESH_TOKEN_KEY)
        .map_err(|e| e.to_string())?
        .ok_or_else(|| "MyAnimeList session expired — please reconnect".to_string())?;

    let token = mal::refresh_access_token(&client_id, &refresh_token).await?;
    db.set_config(MAL_ACCESS_TOKEN_KEY, &token.access_token)
        .map_err(|e| e.to_string())?;
    db.set_config(MAL_REFRESH_TOKEN_KEY, &token.refresh_token)
        .map_err(|e| e.to_string())?;
    db.set_config(
        MAL_TOKEN_EXPIRES_AT_KEY,
        &(now_secs() + token.expires_in).to_string(),
    )
    .map_err(|e| e.to_string())?;

    Ok(token.access_token)
}

async fn do_sync_mal(db: &Db) -> Result<i64, String> {
    let access_token = get_valid_mal_access_token(db).await?;
    let rows = mal::fetch_anime_list(&access_token).await?;
    let count = rows.len() as i64;
    db.replace_mal_media_list(&rows, now_secs())
        .map_err(|e| e.to_string())?;
    Ok(count)
}

#[tauri::command]
async fn sync_mal_list(db: tauri::State<'_, Db>) -> Result<i64, String> {
    do_sync_mal(&db).await
}

#[tauri::command]
fn disconnect_mal(db: tauri::State<Db>) -> Result<(), String> {
    db.delete_config(MAL_ACCESS_TOKEN_KEY).map_err(|e| e.to_string())?;
    db.delete_config(MAL_REFRESH_TOKEN_KEY).map_err(|e| e.to_string())?;
    db.delete_config(MAL_TOKEN_EXPIRES_AT_KEY).map_err(|e| e.to_string())?;
    db.delete_config(MAL_CLIENT_ID_KEY).map_err(|e| e.to_string())?;
    db.delete_config(MAL_USERNAME_KEY).map_err(|e| e.to_string())?;
    db.replace_mal_media_list(&[], now_secs())
        .map_err(|e| e.to_string())?;
    Ok(())
}

#[derive(serde::Serialize)]
struct KitsuConnectionStatus {
    connected: bool,
    username: Option<String>,
}

/// Logs into Kitsu with a username/password (Kitsu's only supported grant for
/// third-party apps — see `kitsu::login`). The password is never stored; only
/// the resulting access/refresh tokens are persisted.
#[tauri::command]
async fn connect_kitsu(db: tauri::State<'_, Db>, username: String, password: String) -> Result<KitsuConnectionStatus, String> {
    let token = kitsu::login(&username, &password).await?;
    let (user_id, viewer_name) = kitsu::fetch_viewer(&token.access_token).await?;

    db.set_config(KITSU_ACCESS_TOKEN_KEY, &token.access_token)
        .map_err(|e| e.to_string())?;
    db.set_config(KITSU_REFRESH_TOKEN_KEY, &token.refresh_token)
        .map_err(|e| e.to_string())?;
    db.set_config(
        KITSU_TOKEN_EXPIRES_AT_KEY,
        &(now_secs() + token.expires_in).to_string(),
    )
    .map_err(|e| e.to_string())?;
    db.set_config(KITSU_USER_ID_KEY, &user_id).map_err(|e| e.to_string())?;
    db.set_config(KITSU_USERNAME_KEY, &viewer_name).map_err(|e| e.to_string())?;

    Ok(KitsuConnectionStatus {
        connected: true,
        username: Some(viewer_name),
    })
}

#[tauri::command]
fn get_kitsu_connection_status(db: tauri::State<Db>) -> Result<KitsuConnectionStatus, String> {
    let token = db.get_config(KITSU_ACCESS_TOKEN_KEY).map_err(|e| e.to_string())?;
    let username = db.get_config(KITSU_USERNAME_KEY).map_err(|e| e.to_string())?;
    Ok(KitsuConnectionStatus {
        connected: token.is_some(),
        username,
    })
}

/// Returns a Kitsu access token guaranteed valid for at least the next
/// minute, refreshing it first if it's expired or about to be. Mirrors
/// `get_valid_mal_access_token` — Kitsu just has no client id to look up.
async fn get_valid_kitsu_access_token(db: &Db) -> Result<String, String> {
    let access_token = db
        .get_config(KITSU_ACCESS_TOKEN_KEY)
        .map_err(|e| e.to_string())?
        .ok_or_else(|| "Kitsu is not connected".to_string())?;
    let expires_at: i64 = db
        .get_config(KITSU_TOKEN_EXPIRES_AT_KEY)
        .map_err(|e| e.to_string())?
        .and_then(|s| s.parse().ok())
        .unwrap_or(0);

    if now_secs() < expires_at - 60 {
        return Ok(access_token);
    }

    let refresh_token = db
        .get_config(KITSU_REFRESH_TOKEN_KEY)
        .map_err(|e| e.to_string())?
        .ok_or_else(|| "Kitsu session expired — please reconnect".to_string())?;

    let token = kitsu::refresh_access_token(&refresh_token).await?;
    db.set_config(KITSU_ACCESS_TOKEN_KEY, &token.access_token)
        .map_err(|e| e.to_string())?;
    db.set_config(KITSU_REFRESH_TOKEN_KEY, &token.refresh_token)
        .map_err(|e| e.to_string())?;
    db.set_config(
        KITSU_TOKEN_EXPIRES_AT_KEY,
        &(now_secs() + token.expires_in).to_string(),
    )
    .map_err(|e| e.to_string())?;

    Ok(token.access_token)
}

async fn do_sync_kitsu(db: &Db) -> Result<i64, String> {
    let access_token = get_valid_kitsu_access_token(db).await?;
    let user_id = db
        .get_config(KITSU_USER_ID_KEY)
        .map_err(|e| e.to_string())?
        .ok_or_else(|| "Kitsu is not connected".to_string())?;
    let rows = kitsu::fetch_library_entries(&access_token, &user_id).await?;
    let count = rows.len() as i64;
    db.replace_kitsu_media_list(&rows, now_secs())
        .map_err(|e| e.to_string())?;
    Ok(count)
}

#[tauri::command]
async fn sync_kitsu_list(db: tauri::State<'_, Db>) -> Result<i64, String> {
    do_sync_kitsu(&db).await
}

#[tauri::command]
fn disconnect_kitsu(db: tauri::State<Db>) -> Result<(), String> {
    db.delete_config(KITSU_ACCESS_TOKEN_KEY).map_err(|e| e.to_string())?;
    db.delete_config(KITSU_REFRESH_TOKEN_KEY).map_err(|e| e.to_string())?;
    db.delete_config(KITSU_TOKEN_EXPIRES_AT_KEY).map_err(|e| e.to_string())?;
    db.delete_config(KITSU_USER_ID_KEY).map_err(|e| e.to_string())?;
    db.delete_config(KITSU_USERNAME_KEY).map_err(|e| e.to_string())?;
    db.replace_kitsu_media_list(&[], now_secs())
        .map_err(|e| e.to_string())?;
    Ok(())
}

#[tauri::command]
fn get_sync_conflicts(db: tauri::State<Db>) -> Result<Vec<SyncConflictEntry>, String> {
    db.get_sync_conflicts().map_err(|e| e.to_string())
}

#[tauri::command]
fn list_jobs(jobs: tauri::State<JobQueue>) -> Vec<Job> {
    jobs.list()
}

/// Pushes the chosen source's status+progress out to every other connected,
/// matched site — the network-bound half of `resolve_sync_conflict`, run in
/// a background task so the command itself can return immediately. Failures
/// are collected as warnings rather than surfaced synchronously since by the
/// time these land, the caller has already moved on — see the `JobQueue`.
#[allow(clippy::too_many_arguments)]
async fn push_conflict_resolution(
    db: Db,
    title: String,
    status: String,
    progress: i64,
    is_completing: bool,
    anilist_total: Option<i64>,
    mal_total: Option<i64>,
    kitsu_total: Option<i64>,
) -> Result<Vec<String>, String> {
    let mut warnings = Vec::new();

    // Resolved once up front so MAL/Kitsu can fall back to it below. A
    // conflict entry's `title` comes from whichever site's row happened to
    // create it first in get_sync_conflicts (local if tracked, else
    // AniList/MAL/Kitsu in that order) — it doesn't necessarily match MAL's
    // or Kitsu's own title string for the same anime, even though their
    // entry was correctly matched into this same conflict via id_mappings
    // (get_sync_conflicts's anilist_to_mal/anilist_to_kitsu/mal_to_kitsu
    // maps). Falling back to a bare title lookup here — as this used to do —
    // silently fails to find MAL/Kitsu's id in exactly that case, so the
    // resolution appears to succeed (no warning) while never actually
    // reaching MAL/Kitsu.
    let anilist_id = db.find_anilist_id_by_title(&title).map_err(|e| e.to_string())?;

    if let Some(anilist_status) = anilist::to_anilist_status(&status) {
        let access_token = db.get_config(ANILIST_ACCESS_TOKEN_KEY).map_err(|e| e.to_string())?;
        if let (Some(access_token), Some(media_id)) = (access_token, anilist_id) {
            let anilist_progress = if is_completing { anilist_total.unwrap_or(progress) } else { progress };
            match anilist::update_media_list_entry(&access_token, media_id, anilist_status, Some(anilist_progress), None, None, None, None, None).await {
                Ok(()) => {
                    let sync_result = do_sync_anilist(&db).await;
                    verify_push(&db, "AniList", anilist_status, anilist_progress, sync_result, |db| db.get_anilist_snapshot_by_id(media_id), &mut warnings);
                }
                Err(e) => warnings.push(format!("Failed to update AniList: {e}")),
            }
        }
    }

    let mal_id = match db.find_mal_id_by_title(&title).map_err(|e| e.to_string())? {
        Some(id) => Some(id),
        None => match anilist_id {
            Some(a_id) => db.find_mal_id_by_anilist_id(a_id).map_err(|e| e.to_string())?,
            None => None,
        },
    };

    if let Some(mal_status) = mal::to_mal_status(&status) {
        if let Some(mal_id) = mal_id {
            let mal_progress = if is_completing { mal_total.unwrap_or(progress) } else { progress };
            match get_valid_mal_access_token(&db).await {
                Ok(access_token) => match mal::update_list_status(&access_token, mal_id, mal_status, Some(mal_progress), None, None, None, None, None, None).await {
                    Ok(()) => {
                        let sync_result = do_sync_mal(&db).await;
                        verify_push(&db, "MAL", mal_status, mal_progress, sync_result, |db| db.get_mal_snapshot_by_id(mal_id), &mut warnings);
                    }
                    Err(e) => warnings.push(format!("Failed to update MAL: {e}")),
                },
                Err(e) => warnings.push(format!("Failed to update MAL: {e}")),
            }
        }
    }

    if let Some(kitsu_status) = kitsu::to_kitsu_status(&status) {
        // Same id-mappings fallback chain as push_anime_details: prefer a
        // Kitsu media id reached via AniList's or MAL's own id (covers a
        // title-text mismatch), only falling back to a bare title lookup
        // when neither is known.
        let kitsu_media_id = match anilist_id {
            Some(a_id) => db.find_kitsu_id_by_anilist_id(a_id).map_err(|e| e.to_string())?,
            None => None,
        }
        .or(match mal_id {
            Some(m_id) => db.find_kitsu_id_by_mal_id(m_id).map_err(|e| e.to_string())?,
            None => None,
        });

        let entry_id = match kitsu_media_id {
            Some(media_id) => db.find_kitsu_entry_by_media_id(media_id).map_err(|e| e.to_string())?,
            None => None,
        }
        .or(db.find_kitsu_entry_by_title(&title).map_err(|e| e.to_string())?);

        if let Some(entry_id) = entry_id {
            let kitsu_progress = if is_completing { kitsu_total.unwrap_or(progress) } else { progress };
            match get_valid_kitsu_access_token(&db).await {
                Ok(access_token) => {
                    match kitsu::update_list_status(&access_token, entry_id, kitsu_status, Some(kitsu_progress), None, None, None, None, None, None).await {
                        Ok(()) => {
                            let sync_result = do_sync_kitsu(&db).await;
                            // Only safe to re-verify by title when that's how we
                            // found the entry — see get_kitsu_snapshot_by_id's
                            // doc comment for why title text isn't reliable
                            // otherwise.
                            match kitsu_media_id {
                                Some(media_id) => verify_push(&db, "Kitsu", kitsu_status, kitsu_progress, sync_result, |db| db.get_kitsu_snapshot_by_id(media_id), &mut warnings),
                                None => verify_push(&db, "Kitsu", kitsu_status, kitsu_progress, sync_result, |db| db.get_kitsu_snapshot(&title), &mut warnings),
                            }
                        }
                        Err(e) => warnings.push(format!("Failed to update Kitsu: {e}")),
                    }
                }
                Err(e) => warnings.push(format!("Failed to update Kitsu: {e}")),
            }
        }
    }

    Ok(warnings)
}

/// The "Overwrite" action on the Sync Issues tab. The local write (fast,
/// no network) happens synchronously so the UI reflects it right away; the
/// three site pushes (network-bound) run in a background job tracked by
/// `JobQueue` so this command returns immediately instead of making the
/// caller wait on however long AniList/MAL/Kitsu take to respond.
#[tauri::command]
async fn resolve_sync_conflict(
    db: tauri::State<'_, Db>,
    jobs: tauri::State<'_, JobQueue>,
    title: String,
    status: String,
    progress: i64,
) -> Result<u64, String> {
    if !VALID_STATUSES.contains(&status.as_str()) {
        return Err(format!("invalid status: {status}"));
    }

    // When marking something "completed", sites can each have their own idea
    // of how many episodes the show has. Blindly pushing the source site's
    // raw progress number would leave an outlier site showing e.g. "12/14"
    // with status completed — inconsistent. Instead, for a completion, each
    // destination gets its own known total as progress (falling back to the
    // source's progress if that site has no total on record), and local gets
    // the largest known total across all sites so it reflects "fully
    // watched" too. This only ever happens as part of this explicit,
    // user-triggered resolution — never automatically during a background sync.
    let anilist_total = db.find_anilist_episodes_total(&title).map_err(|e| e.to_string())?;
    let mal_total = db.find_mal_episodes_total(&title).map_err(|e| e.to_string())?;
    let kitsu_total = db.find_kitsu_episodes_total(&title).map_err(|e| e.to_string())?;
    let is_completing = status == db::STATUS_COMPLETED;

    let local_progress = if is_completing {
        [anilist_total, mal_total, kitsu_total, Some(progress)]
            .into_iter()
            .flatten()
            .max()
            .unwrap_or(progress)
    } else {
        progress
    };

    db.set_anime_status_with_progress(&title, &status, local_progress, now_secs())
        .map_err(|e| e.to_string())?;

    let job_id = jobs.start(JobKind::ResolveConflict, &title);
    let db = db.inner().clone();
    let jobs = jobs.inner().clone();
    tauri::async_runtime::spawn(async move {
        let result =
            push_conflict_resolution(db, title, status, progress, is_completing, anilist_total, mal_total, kitsu_total).await;
        jobs.finish(job_id, result);
    });

    Ok(job_id)
}

/// Confirms a push actually landed, instead of trusting the update call's
/// Ok(()) response: takes the result of re-syncing that site's full
/// snapshot from its real API (the same fetch path a manual "Sync now"
/// uses) and compares the fresh row against the value we just tried to
/// push, appending a warning if the site still disagrees with what we
/// asked it to set.
fn verify_push(
    db: &Db,
    site_label: &str,
    expected_status: &str,
    expected_progress: i64,
    sync_result: Result<i64, String>,
    get_snapshot: impl FnOnce(&Db) -> rusqlite::Result<Option<(String, i64)>>,
    warnings: &mut Vec<String>,
) {
    if let Err(e) = sync_result {
        warnings.push(format!("Updated {site_label} but failed to re-sync to verify: {e}"));
        return;
    }
    match get_snapshot(db) {
        Ok(Some((s, p))) if s == expected_status && p == expected_progress => {}
        Ok(Some((s, p))) => warnings.push(format!(
            "{site_label} accepted the update, but after re-syncing it still shows {s} / {p} — try again or check {site_label} directly."
        )),
        Ok(None) => warnings.push(format!(
            "{site_label} accepted the update, but the title is missing from your {site_label} list after re-syncing — check {site_label} directly."
        )),
        Err(e) => warnings.push(format!("Updated {site_label} but failed to verify: {e}")),
    }
}

/// The network-bound half of `save_anime_details` — pushes to every
/// connected site that can be resolved for this title, run as a background
/// job so the command itself returns immediately. `anilist_id`/`mal_id`/
/// `kitsu_id` are populated when called from a Search result that already
/// knows them; left `None` from Anime List "Edit", where ids are instead
/// resolved by title exactly like every other edit path. Also reused
/// directly by `pairing::event_handler`'s auto-watch push and by
/// `undo_episode_mark` below — both are functionally just a progress-only
/// edit, so they share this rather than duplicating the per-site push logic.
#[allow(clippy::too_many_arguments)]
pub(crate) async fn push_anime_details(
    db: Db,
    title: String,
    anilist_id: Option<i64>,
    mal_id: Option<i64>,
    kitsu_id: Option<i64>,
    status: String,
    progress: i64,
    is_rewatching: bool,
    rewatch_count: i64,
    score: Option<f64>,
    notes: String,
    started_at: Option<String>,
    completed_at: Option<String>,
) -> Result<Vec<String>, String> {
    let mut warnings = Vec::new();

    // The three sites are pushed concurrently rather than one after another —
    // each push is dominated by network round-trips (token refresh, the
    // update itself, then a re-sync to verify), so running them sequentially
    // just triples the wait for no benefit since the sites are independent.
    let anilist_fut = async {
        let mut warnings = Vec::new();
        if let Some(base_anilist_status) = anilist::to_anilist_status(&status) {
            let effective_id = match anilist_id {
                Some(id) => Some(id),
                None => db.find_anilist_id_by_title(&title).map_err(|e| e.to_string())?,
            };
            let access_token = db.get_config(ANILIST_ACCESS_TOKEN_KEY).map_err(|e| e.to_string())?;
            if let (Some(access_token), Some(media_id)) = (access_token, effective_id) {
                // AniList tracks "currently rewatching" as its own REPEATING
                // status rather than a separate flag — map_anilist_status
                // already reads REPEATING back as our "watching", so mirror that
                // on the way out too, otherwise a rewatch we push would silently
                // downgrade to a plain CURRENT on AniList's side.
                let anilist_status = if is_rewatching && status == db::STATUS_WATCHING {
                    "REPEATING"
                } else {
                    base_anilist_status
                };

                let score_format = match db.get_config(ANILIST_SCORE_FORMAT_KEY).map_err(|e| e.to_string())? {
                    Some(format) => format,
                    None => match anilist::fetch_score_format(&access_token).await {
                        Ok(format) => {
                            let _ = db.set_config(ANILIST_SCORE_FORMAT_KEY, &format);
                            format
                        }
                        Err(e) => {
                            warnings.push(format!("Failed to update AniList: could not determine score format: {e}"));
                            String::new()
                        }
                    },
                };

                if !score_format.is_empty() {
                    let anilist_score = score.map(|s| anilist::convert_score(s, &score_format));
                    match anilist::update_media_list_entry(
                        &access_token,
                        media_id,
                        anilist_status,
                        Some(progress),
                        anilist_score,
                        Some(rewatch_count),
                        Some(&notes),
                        started_at.as_deref(),
                        completed_at.as_deref(),
                    )
                    .await
                    {
                        Ok(()) => {
                            let sync_result = do_sync_anilist(&db).await;
                            // Matched by AniList's own numeric id rather than title text: the
                            // title shown here may come from whichever site's search hit
                            // seeded this entry, which doesn't always match AniList's own
                            // title string for the same anime.
                            verify_push(&db, "AniList", anilist_status, progress, sync_result, |db| db.get_anilist_snapshot_by_id(media_id), &mut warnings);
                        }
                        Err(e) => warnings.push(format!("Failed to update AniList: {e}")),
                    }
                }
            }
        }
        Ok::<Vec<String>, String>(warnings)
    };

    let mal_fut = async {
        let mut warnings = Vec::new();
        if let Some(mal_status) = mal::to_mal_status(&status) {
            let effective_id = match mal_id {
                Some(id) => Some(id),
                None => match anilist_id {
                    Some(a_id) => db.find_mal_id_by_anilist_id(a_id).map_err(|e| e.to_string())?,
                    None => db.find_mal_id_by_title(&title).map_err(|e| e.to_string())?,
                },
            };
            if let Some(mal_id) = effective_id {
                let mal_score = score.map(|s| (s / 10.0).round() as i64);
                match get_valid_mal_access_token(&db).await {
                    Ok(access_token) => match mal::update_list_status(
                        &access_token,
                        mal_id,
                        mal_status,
                        Some(progress),
                        Some(is_rewatching),
                        mal_score,
                        Some(rewatch_count),
                        Some(&notes),
                        started_at.as_deref(),
                        completed_at.as_deref(),
                    )
                    .await
                    {
                        Ok(()) => {
                            let sync_result = do_sync_mal(&db).await;
                            // Matched by MAL's own numeric id — see the AniList verify_push
                            // above for why title text isn't reliable here.
                            verify_push(&db, "MAL", mal_status, progress, sync_result, |db| db.get_mal_snapshot_by_id(mal_id), &mut warnings);
                        }
                        Err(e) => warnings.push(format!("Failed to update MAL: {e}")),
                    },
                    Err(e) => warnings.push(format!("Failed to update MAL: {e}")),
                }
            }
        }
        Ok::<Vec<String>, String>(warnings)
    };

    let kitsu_fut = async {
        let mut warnings = Vec::new();
        if let Some(kitsu_status) = kitsu::to_kitsu_status(&status) {
            let kitsu_rating_twenty = score.map(|s| (s / 5.0).round() as i64);

            let effective_kitsu_id = match kitsu_id {
                Some(id) => Some(id),
                None => match anilist_id {
                    Some(a_id) => db.find_kitsu_id_by_anilist_id(a_id).map_err(|e| e.to_string())?,
                    None => match mal_id {
                        Some(m_id) => db.find_kitsu_id_by_mal_id(m_id).map_err(|e| e.to_string())?,
                        None => None,
                    },
                },
            };

            // Prefer the id-based lookup when we have a Kitsu media id — see
            // find_kitsu_entry_by_media_id's doc comment for why title alone
            // can miss an entry that already exists and cause a duplicate
            // "already been taken" create attempt.
            let existing_entry_id = match effective_kitsu_id {
                Some(media_id) => db.find_kitsu_entry_by_media_id(media_id).map_err(|e| e.to_string())?,
                None => None,
            }
            .or(db.find_kitsu_entry_by_title(&title).map_err(|e| e.to_string())?);

            match existing_entry_id {
                Some(entry_id) => match get_valid_kitsu_access_token(&db).await {
                    Ok(access_token) => match kitsu::update_list_status(
                        &access_token,
                        entry_id,
                        kitsu_status,
                        Some(progress),
                        Some(is_rewatching),
                        kitsu_rating_twenty,
                        Some(&notes),
                        Some(rewatch_count),
                        started_at.as_deref(),
                        completed_at.as_deref(),
                    )
                    .await
                    {
                        Ok(()) => {
                            let sync_result = do_sync_kitsu(&db).await;
                            // effective_kitsu_id is only set when we resolved the entry via
                            // Kitsu's own media id; otherwise existing_entry_id came from
                            // the title-based fallback, where a title re-check is safe
                            // since that's exactly how we found it.
                            match effective_kitsu_id {
                                Some(media_id) => verify_push(&db, "Kitsu", kitsu_status, progress, sync_result, |db| db.get_kitsu_snapshot_by_id(media_id), &mut warnings),
                                None => verify_push(&db, "Kitsu", kitsu_status, progress, sync_result, |db| db.get_kitsu_snapshot(&title), &mut warnings),
                            }
                        }
                        Err(e) => warnings.push(format!("Failed to update Kitsu: {e}")),
                    },
                    Err(e) => warnings.push(format!("Failed to update Kitsu: {e}")),
                },
                None => {
                    if let Some(media_id) = effective_kitsu_id {
                        let user_id = db.get_config(KITSU_USER_ID_KEY).map_err(|e| e.to_string())?;
                        match (user_id, get_valid_kitsu_access_token(&db).await) {
                            (Some(user_id), Ok(access_token)) => match kitsu::create_library_entry(
                                &access_token,
                                &user_id,
                                media_id,
                                kitsu_status,
                                Some(progress),
                                Some(is_rewatching),
                                kitsu_rating_twenty,
                                Some(&notes),
                                Some(rewatch_count),
                                started_at.as_deref(),
                                completed_at.as_deref(),
                            )
                            .await
                            {
                                Ok(()) => {
                                    let sync_result = do_sync_kitsu(&db).await;
                                    // Matched by Kitsu's own media id — see the AniList
                                    // verify_push above for why title text isn't reliable here.
                                    verify_push(&db, "Kitsu", kitsu_status, progress, sync_result, |db| db.get_kitsu_snapshot_by_id(media_id), &mut warnings);
                                }
                                Err(e) => warnings.push(format!("Failed to add to Kitsu: {e}")),
                            },
                            (None, _) => {}
                            (_, Err(e)) => warnings.push(format!("Failed to add to Kitsu: {e}")),
                        }
                    }
                }
            }
        }
        Ok::<Vec<String>, String>(warnings)
    };

    let (anilist_result, mal_result, kitsu_result) = tokio::join!(anilist_fut, mal_fut, kitsu_fut);
    warnings.extend(anilist_result?);
    warnings.extend(mal_result?);
    warnings.extend(kitsu_result?);

    Ok(warnings)
}

/// Saves the full Search/Edit dialog — status, progress, rewatch state,
/// score, notes, and dates. The local write (fast, no network) happens
/// synchronously so the UI reflects it immediately; pushing out to every
/// connected site runs as a background job tracked by `JobQueue` so this
/// command returns right away instead of making the caller wait on however
/// long AniList/MAL/Kitsu take to respond.
#[allow(clippy::too_many_arguments)]
#[tauri::command]
async fn save_anime_details(
    db: tauri::State<'_, Db>,
    jobs: tauri::State<'_, JobQueue>,
    title: String,
    anilist_id: Option<i64>,
    mal_id: Option<i64>,
    kitsu_id: Option<i64>,
    status: String,
    progress: i64,
    is_rewatching: bool,
    rewatch_count: i64,
    score: Option<f64>,
    notes: String,
    started_at: Option<String>,
    completed_at: Option<String>,
    title_english: Option<String>,
    title_romaji: Option<String>,
) -> Result<u64, String> {
    if !VALID_STATUSES.contains(&status.as_str()) {
        return Err(format!("invalid status: {status}"));
    }

    db.set_anime_details(
        &title,
        &status,
        progress,
        is_rewatching,
        rewatch_count,
        score,
        &notes,
        started_at.as_deref(),
        completed_at.as_deref(),
        title_english.as_deref(),
        title_romaji.as_deref(),
        now_secs(),
    )
    .map_err(|e| e.to_string())?;

    let job_id = jobs.start(JobKind::SaveAnime, &title);
    let db = db.inner().clone();
    let jobs = jobs.inner().clone();
    tauri::async_runtime::spawn(async move {
        let result = push_anime_details(
            db,
            title,
            anilist_id,
            mal_id,
            kitsu_id,
            status,
            progress,
            is_rewatching,
            rewatch_count,
            score,
            notes,
            started_at,
            completed_at,
        )
        .await;
        jobs.finish(job_id, result);
    });

    Ok(job_id)
}

/// Reverses an auto-mark from the `episode-auto-marked` toast — pins local
/// progress back to `revert_to` (via the same `progress_override` mechanism
/// `save_anime_details` uses, so the next watch-tick recompute doesn't just
/// re-mark it complete off the `watch_events` row that triggered the
/// original auto-mark) and re-pushes that reverted value to every matched
/// site, same as any other progress edit. Everything except progress is
/// read back from the current local row and passed through unchanged, so
/// this can't accidentally clobber score/notes/dates set some other way in
/// the meantime.
#[tauri::command]
async fn undo_episode_mark(
    db: tauri::State<'_, Db>,
    jobs: tauri::State<'_, JobQueue>,
    title: String,
    revert_to: i64,
) -> Result<u64, String> {
    let details = db
        .get_anime_details(&title)
        .map_err(|e| e.to_string())?
        .ok_or_else(|| format!("'{title}' is not tracked"))?;

    db.set_anime_details(
        &title,
        &details.status,
        revert_to,
        details.is_rewatching,
        details.rewatch_count,
        details.score,
        &details.notes,
        details.started_at.as_deref(),
        details.completed_at.as_deref(),
        details.title_english.as_deref(),
        details.title_romaji.as_deref(),
        now_secs(),
    )
    .map_err(|e| e.to_string())?;

    let job_id = jobs.start(JobKind::SaveAnime, &title);
    let db = db.inner().clone();
    let jobs = jobs.inner().clone();
    let status = details.status;
    let is_rewatching = details.is_rewatching;
    let rewatch_count = details.rewatch_count;
    let score = details.score;
    let notes = details.notes;
    let started_at = details.started_at;
    let completed_at = details.completed_at;
    tauri::async_runtime::spawn(async move {
        let result = push_anime_details(
            db,
            title,
            None,
            None,
            None,
            status,
            revert_to,
            is_rewatching,
            rewatch_count,
            score,
            notes,
            started_at,
            completed_at,
        )
        .await;
        jobs.finish(job_id, result);
    });

    Ok(job_id)
}

#[derive(serde::Serialize, serde::Deserialize)]
struct AnimeListPrefs {
    /// Either a fixed action id ("none" | "edit_details" | "open_folder" |
    /// "view_info" | "view_page") or "play_next_episode:<preference_id>",
    /// targeting one specific entry in the play_preferences list — see
    /// PlayPreference. Not validated here; an id pointing at a since-removed
    /// preference just surfaces as a clear error from play_next_episode.
    double_click: String,
    middle_click: String,
    title_language: String,
}

#[tauri::command]
fn get_anime_list_prefs(db: tauri::State<Db>) -> Result<AnimeListPrefs, String> {
    let double_click = db
        .get_config(ANIME_LIST_DOUBLE_CLICK_KEY)
        .map_err(|e| e.to_string())?
        .unwrap_or_else(|| DEFAULT_DOUBLE_CLICK_ACTION.to_string());
    let middle_click = db
        .get_config(ANIME_LIST_MIDDLE_CLICK_KEY)
        .map_err(|e| e.to_string())?
        .unwrap_or_else(|| DEFAULT_MIDDLE_CLICK_ACTION.to_string());
    let title_language = db
        .get_config(ANIME_LIST_TITLE_LANGUAGE_KEY)
        .map_err(|e| e.to_string())?
        .unwrap_or_else(|| DEFAULT_TITLE_LANGUAGE.to_string());
    Ok(AnimeListPrefs { double_click, middle_click, title_language })
}

#[tauri::command]
fn set_anime_list_prefs(db: tauri::State<Db>, prefs: AnimeListPrefs) -> Result<(), String> {
    db.set_config(ANIME_LIST_DOUBLE_CLICK_KEY, &prefs.double_click).map_err(|e| e.to_string())?;
    db.set_config(ANIME_LIST_MIDDLE_CLICK_KEY, &prefs.middle_click).map_err(|e| e.to_string())?;
    db.set_config(ANIME_LIST_TITLE_LANGUAGE_KEY, &prefs.title_language).map_err(|e| e.to_string())?;
    Ok(())
}

/// How far into an episode (percent of duration) a watch event must report
/// before local progress counts that episode as watched — see
/// `Db::episode_complete_threshold`.
#[tauri::command]
fn get_episode_complete_threshold(db: tauri::State<Db>) -> Result<i64, String> {
    Ok(db
        .get_config(EPISODE_COMPLETE_THRESHOLD_KEY)
        .map_err(|e| e.to_string())?
        .and_then(|v| v.parse::<i64>().ok())
        .unwrap_or(DEFAULT_EPISODE_COMPLETE_THRESHOLD))
}

#[tauri::command]
fn set_episode_complete_threshold(db: tauri::State<Db>, threshold: i64) -> Result<(), String> {
    let clamped = threshold.clamp(1, 100);
    db.set_config(EPISODE_COMPLETE_THRESHOLD_KEY, &clamped.to_string()).map_err(|e| e.to_string())
}

#[tauri::command]
fn list_play_preferences(db: tauri::State<Db>) -> Result<Vec<PlayPreference>, String> {
    db.list_play_preferences().map_err(|e| e.to_string())
}

/// `home_url` is required (and normalized down to just its origin — only
/// the origin is stable enough to store, see site_origin's doc comment)
/// when `kind` is "webpage"; ignored for "local_file". `webpage_mode` and
/// `title_language` are **not** client-supplied here at all any more — a
/// webpage preference always starts with both `NULL` and *learns* them
/// from real search outcomes (`set_play_preference_search_method`/
/// `set_play_preference_title_language` in db.rs, called from
/// `resolution_feedback_handler` in pairing.rs) — see "Website Play
/// Method" in CLAUDE.md for why the user should only ever have to supply a
/// homepage URL.
#[tauri::command]
fn add_play_preference(
    db: tauri::State<Db>,
    kind: String,
    home_url: Option<String>,
    name: Option<String>,
) -> Result<PlayPreference, String> {
    if kind != "local_file" && kind != "webpage" {
        return Err("Unknown play preference kind".to_string());
    }
    let origin = if kind == "webpage" {
        let raw = home_url
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .ok_or_else(|| "A website preference needs a home URL".to_string())?;
        Some(
            reqwest::Url::parse(raw)
                .map(|parsed| parsed.origin().ascii_serialization())
                .map_err(|_| "Not a valid URL".to_string())?,
        )
    } else {
        None
    };
    let name = name.map(|n| n.trim().to_string()).filter(|n| !n.is_empty());
    let id = db
        .add_play_preference(&kind, origin.as_deref(), None, None, name.as_deref(), now_secs())
        .map_err(|e| e.to_string())?;
    Ok(PlayPreference { id, kind, home_url: origin, webpage_mode: None, title_language: None, name })
}

#[tauri::command]
fn remove_play_preference(db: tauri::State<Db>, id: i64) -> Result<(), String> {
    db.remove_play_preference(id).map_err(|e| e.to_string())
}

/// Manual escape hatch for both learned per-preference facts (which
/// search-click strategy works, which title variant the site searches
/// under) — clears them back to `NULL` so the next play re-probes from
/// scratch. Exposed in Settings next to each webpage preference, following
/// this codebase's existing convention of always keeping a manual override
/// available next to an auto-detected value.
#[tauri::command]
fn reset_play_preference_detection(db: tauri::State<Db>, id: i64) -> Result<(), String> {
    db.reset_play_preference_detection(id).map_err(|e| e.to_string())
}

/// The "Open Provider Search" action on the `ResolutionFailed` failure UI —
/// opens the bare site (same origin-resolution priority `play_next_episode`
/// itself uses: this title's own remembered `site_origin` beats the
/// preference's generic `home_url`) without arming any pending search, so
/// the user can find the episode by hand when automated resolution has
/// repeatedly failed.
#[tauri::command]
fn open_play_preference_home(app: tauri::AppHandle, db: tauri::State<Db>, title: String, preference_id: i64) -> Result<(), String> {
    let preference = db
        .get_play_preference(preference_id)
        .map_err(|e| e.to_string())?
        .ok_or_else(|| "That play preference no longer exists — pick another one in Settings.".to_string())?;
    let origin = db
        .get_site_origin(&title)
        .map_err(|e| e.to_string())?
        .or(preference.home_url)
        .ok_or_else(|| "This play preference has no website configured".to_string())?;
    app.opener().open_url(origin, None::<&str>).map_err(|e| e.to_string())
}

#[tauri::command]
fn list_library_folders(db: tauri::State<Db>) -> Result<Vec<String>, String> {
    db.list_library_folders().map_err(|e| e.to_string())
}

/// Adds a library folder — opens the native OS folder picker when `path` is
/// `None` (the normal "Add folder…" button path); a caller-supplied `path`
/// is accepted too so this stays testable/scriptable without a picker.
/// Returns `Ok(None)` if the user cancels the picker.
#[tauri::command]
fn add_library_folder(
    app: tauri::AppHandle,
    db: tauri::State<Db>,
    watcher: tauri::State<LibraryWatcher>,
    path: Option<String>,
) -> Result<Option<String>, String> {
    let chosen = match path {
        Some(p) => Some(p),
        None => app.dialog().file().blocking_pick_folder().map(|f| f.to_string()),
    };
    let Some(chosen) = chosen else {
        return Ok(None);
    };
    db.add_library_folder(&chosen, now_secs()).map_err(|e| e.to_string())?;
    watcher.watch(&chosen);
    library::scan_once(&db);
    Ok(Some(chosen))
}

/// Stops watching the folder and forgets it. Anime already matched to a
/// path inside it keep their `folder_path` — removing a library folder
/// doesn't retroactively unmatch anime, since the files themselves haven't
/// gone anywhere.
#[tauri::command]
fn remove_library_folder(
    db: tauri::State<Db>,
    watcher: tauri::State<LibraryWatcher>,
    path: String,
) -> Result<(), String> {
    db.remove_library_folder(&path).map_err(|e| e.to_string())?;
    watcher.unwatch(&path);
    Ok(())
}

#[tauri::command]
fn rescan_library(db: tauri::State<Db>) -> Result<library::ScanSummary, String> {
    Ok(library::scan_once(&db))
}

/// Manual override for `library::scan_once`'s auto-match — opens the native
/// picker when `path` is `None`. Returns `Ok(None)` if the user cancels.
#[tauri::command]
fn set_anime_folder(
    app: tauri::AppHandle,
    db: tauri::State<Db>,
    title: String,
    path: Option<String>,
) -> Result<Option<String>, String> {
    let chosen = match path {
        Some(p) => Some(p),
        None => app.dialog().file().blocking_pick_folder().map(|f| f.to_string()),
    };
    let Some(chosen) = chosen else {
        return Ok(None);
    };
    db.set_anime_folder(&title, Some(&chosen)).map_err(|e| e.to_string())?;
    Ok(Some(chosen))
}

#[tauri::command]
fn set_anime_alternative_titles(db: tauri::State<Db>, title: String, value: String) -> Result<(), String> {
    db.set_anime_alternative_titles(&title, &value).map_err(|e| e.to_string())
}

/// Manual override/bootstrap for the "website" Play Method. Accepts either
/// a bare origin or a full page URL (e.g. a pasted episode link) and
/// normalizes down to just the origin — same as the auto-detected value,
/// since only the origin is stable enough to be worth storing (see
/// site_origin's doc comment in db.rs). `url: None` (or empty) clears it.
#[tauri::command]
fn set_anime_website(db: tauri::State<Db>, title: String, url: Option<String>) -> Result<Option<String>, String> {
    let origin = match url.as_deref().map(str::trim) {
        Some(u) if !u.is_empty() => Some(
            reqwest::Url::parse(u)
                .map(|parsed| parsed.origin().ascii_serialization())
                .map_err(|_| "Not a valid URL".to_string())?,
        ),
        _ => None,
    };
    db.set_site_origin(&title, origin.as_deref()).map_err(|e| e.to_string())?;
    Ok(origin)
}

#[tauri::command]
fn open_anime_folder(app: tauri::AppHandle, db: tauri::State<Db>, title: String) -> Result<(), String> {
    let folder = db
        .get_anime_folder(&title)
        .map_err(|e| e.to_string())?
        .ok_or_else(|| "No folder matched for this anime yet".to_string())?;
    app.opener().open_path(&folder, None::<&str>).map_err(|e| e.to_string())
}

/// Plays the next unwatched episode using the given `preference_id` — one
/// entry from the user-ordered play_preferences list (see PlayPreference).
/// Result of `play_next_episode` — most of the time it just opens something
/// and there's nothing more for the frontend to do (`Opened`).
/// `ResolutionFailed` is the general failure outcome for the generic
/// provider-resolution engine (see "Provider resolution engine" in
/// CLAUDE.md), rendered by the `ResolutionFailedPrompt` frontend component
/// — but this command itself never constructs it: since every webpage path
/// now falls through to opening *something* (url_template -> cached page ->
/// fresh search, see "Auto-detect webpage play strategy" in CLAUDE.md),
/// `play_next_episode` always returns `Opened` for a webpage preference.
/// A failure only becomes known later, once the extension reports back
/// from inside the opened browser tab (a search that never found anything
/// to click, or a `Verify`-stage check that found the wrong page) — that
/// arrives asynchronously as the `resolution-failed` Tauri event
/// (`ResolutionFailedPayload`, pairing.rs), which the frontend renders
/// through the same `ResolutionFailedPrompt` despite being a distinct Rust
/// type from this enum; they're kept in the same JSON shape deliberately so
/// the frontend can treat both as one outcome. There is no `NeedsManualUrl` automatic outcome any
/// more: a `url_template` derivation that comes up empty now falls through
/// to search automation instead of dead-ending (see "Auto-detect webpage
/// play strategy" in CLAUDE.md) — manual URL pasting is still available,
/// just demoted to an explicit recovery action inside `ResolutionFailedPrompt`
/// (`provide_episode_url` is unchanged, just reached a different way).
#[derive(serde::Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
enum PlayNextEpisodeOutcome {
    Opened,
    // Never constructed by this command itself — kept only to document the
    // JSON shape the async `resolution-failed` event mirrors. See the doc
    // comment above.
    #[allow(dead_code)]
    ResolutionFailed { title: String, display_title: String, episode: u32, preference_id: i64 },
}

/// Checks a constructed or cached URL is actually reachable and plausibly
/// the right page before opening it — a stale cache entry or an over-eager
/// template derivation opening a dead or wrong-anime link would be worse
/// than falling back to asking the user. Deliberately a low bar (2xx status
/// + a case-insensitive title-substring match in the response body, nothing
/// more): this can't confirm full anime/episode identity on its own, only
/// reachability plus plausibility — genuine confidence still comes from
/// accumulated `matched_episode` feedback or an AniList/MAL id-link match
/// reported by the extension (see CLAUDE.md).
async fn verify_url_looks_right(url: &str, title: &str) -> bool {
    let Ok(response) = crate::http::HTTP.get(url).send().await else {
        println!("OtakuMesh: [play] verify_url_looks_right: request failed for {url}");
        return false;
    };
    if !response.status().is_success() {
        println!(
            "OtakuMesh: [play] verify_url_looks_right: non-success status {} for {url}",
            response.status()
        );
        return false;
    }
    let Ok(body) = response.text().await else {
        println!("OtakuMesh: [play] verify_url_looks_right: failed to read response body for {url}");
        return false;
    };
    let ok = body.to_lowercase().contains(&title.to_lowercase());
    println!(
        "OtakuMesh: [play] verify_url_looks_right: {} — title {:?} {} in body of {url}",
        if ok { "PASS" } else { "FAIL" },
        title,
        if ok { "found" } else { "not found" }
    );
    ok
}

/// selected either by a click-action's stored "play_next_episode:<id>"
/// target or the caller explicitly. "local_file": from the matched folder
/// (current `progress + 1`), erroring rather than guessing when the folder
/// isn't matched yet or `library::find_next_episode_file` can't find
/// exactly one candidate file. "webpage": prefers this anime's own
/// auto-detected/manually-set site_origin when known (an anime actually
/// watched before wins over the preference's generic default), else falls
/// back to the preference's own home_url. Nothing about *how* to reach the
/// episode is declared up front any more — see "Auto-detect webpage play
/// strategy" in CLAUDE.md — the engine just tries, in order, the cheapest
/// thing that could work:
/// 1. `url_template::derive_and_apply`, fed by every known title variant's
///    `watch_event_urls_for_title` — pure/synchronous/no-I/O, so it's
///    always safe to attempt unconditionally. A derived URL is checked with
///    `verify_url_looks_right` before opening; success opens it directly
///    with no search step at all and arms `PendingSearchState` straight at
///    the terminal `Verify` stage (see below) so the page that actually
///    loads gets checked.
/// 2. A cached provider anime page (`get_provider_resolution`) from a
///    previous successful search on this (title, preference) pair — opens
///    it directly and arms `PendingSearchState` at the `Episode` stage,
///    skipping the search/click-anime step entirely.
/// 3. A fresh search — opens the site origin and arms `PendingSearchState`
///    at the `Search` stage, passing along whatever search-click strategy
///    (dropdown vs. Enter) was learned from a previous play on this
///    preference as an optional hint only (`preference.webpage_mode`) —
///    content.ts probes for real when the hint is absent or wrong, so nothing
///    here is a hard requirement, just an optimization once one exists.
/// Every one of these paths ends by arming a `Verify`-stage check (directly
/// for #1, or after the click for #2/#3) that confirms the anime title,
/// episode number, and a player actually rendered on the page that loads —
/// see "Real page-arrival verification" in CLAUDE.md.
#[tauri::command]
async fn play_next_episode(
    app: tauri::AppHandle,
    db: tauri::State<'_, Db>,
    pending_search: tauri::State<'_, PendingSearchState>,
    title: String,
    preference_id: i64,
) -> Result<PlayNextEpisodeOutcome, String> {
    println!("OtakuMesh: [play] play_next_episode: title={title:?} preference_id={preference_id}");
    let preference = db
        .get_play_preference(preference_id)
        .map_err(|e| e.to_string())?
        .ok_or_else(|| "That play preference no longer exists — pick another one in Settings.".to_string())?;
    println!(
        "OtakuMesh: [play] preference resolved: kind={:?} home_url={:?} webpage_mode={:?} title_language={:?}",
        preference.kind, preference.home_url, preference.webpage_mode, preference.title_language
    );

    if preference.kind == "webpage" {
        let origin = db
            .get_site_origin(&title)
            .map_err(|e| e.to_string())?
            .or(preference.home_url.clone())
            .ok_or_else(|| "This play preference has no website configured".to_string())?;
        println!("OtakuMesh: [play] resolved origin: {origin}");
        let details = db.get_anime_details(&title).map_err(|e| e.to_string())?;
        let mut titles = vec![title.clone()];
        let mut episode = None;
        if let Some(details) = &details {
            for variant in [&details.title_english, &details.title_romaji] {
                if let Some(variant) = variant {
                    if !titles.contains(variant) {
                        titles.push(variant.clone());
                    }
                }
            }
            episode = Some((details.progress + 1) as u32);
        }

        // A preference can *learn* which title variant its site actually
        // searches under ("english"/"romaji") from a prior successful
        // search — see `set_play_preference_title_language` in db.rs. Move
        // that variant to the front so it's the one `content.ts` tries
        // first (`titles[0]`); every variant still travels in the vector so
        // a genuine no_match still retries the others (see "Auto-detect
        // webpage play strategy" in CLAUDE.md) and click-matching
        // (`collectTitleMatchCandidates`) checks all of them regardless of
        // typing order. No-op when nothing's been learned yet, or the anime
        // has no known value for the learned variant.
        if let Some(lang) = preference.title_language.as_deref() {
            let preferred = details.as_ref().and_then(|d| match lang {
                "english" => d.title_english.clone(),
                "romaji" => d.title_romaji.clone(),
                _ => None,
            });
            if let Some(preferred) = preferred {
                titles.retain(|t| t != &preferred);
                titles.insert(0, preferred);
            }
        }
        println!("OtakuMesh: [play] title variants (search order): {titles:?}, episode={episode:?}");

        let base_episode = episode.unwrap_or(1);
        let display_title = titles.first().cloned().unwrap_or_else(|| title.clone());
        // Purely an optimization hint for content.ts's dropdown-wait timeout
        // (see "Auto-detect webpage play strategy" in CLAUDE.md) — never the
        // sole basis for what happens next, so an absent or stale hint still
        // self-corrects the same play, just costs the wait.
        let search_hint = match preference.webpage_mode.as_deref() {
            Some("enter_click") => Some(SearchMode::EnterClick),
            Some("dropdown") => Some(SearchMode::Dropdown),
            _ => None,
        };

        // A prior resolve→verify cycle (this run or a previous one, via
        // `/resolution-feedback`) may already know how to reach this
        // (title, preference) pair — either a working url_template
        // (`episode_offset` only) or a resolved anime detail page
        // (`provider_anime_key`). `episode_offset` corrects for a provider
        // that numbers episodes differently than Otakumesh's own progress
        // counter (e.g. absolute numbering vs. season-relative) — see
        // `provider_resolution_cache` in db.rs for how it's learned.
        let mut cached = db.get_provider_resolution(&title, preference_id).map_err(|e| e.to_string())?;
        match &cached {
            Some(c) => println!(
                "OtakuMesh: [play] provider_resolution_cache hit: anime_key={:?} episode_offset={:?} confidence={} failure_count={}",
                c.provider_anime_key, c.episode_offset, c.confidence, c.failure_count
            ),
            None => println!("OtakuMesh: [play] provider_resolution_cache: no cached resolution for this (title, preference)"),
        }

        // 1. Always try a url_template derivation first, regardless of any
        // learned search strategy — pure/synchronous/no-I/O, so it's always
        // safe and cheap to just attempt it (see "Auto-detect webpage play
        // strategy" in CLAUDE.md). This subsumes what used to be two
        // separate "mode == url_template" branches into one unconditional
        // check.
        let adjusted_episode = cached
            .as_ref()
            .map(|c| (base_episode as i64 + c.episode_offset.unwrap_or(0)).max(1) as u32)
            .unwrap_or(base_episode);
        let mut samples: Vec<(u32, String, i64)> = Vec::new();
        for variant in &titles {
            samples.extend(db.watch_event_urls_for_title(variant).map_err(|e| e.to_string())?);
        }
        println!(
            "OtakuMesh: [play] step 1/url_template: {} same-origin sample(s), target episode={adjusted_episode}",
            samples.len()
        );
        let derived = url_template::derive_and_apply(&samples, &origin, adjusted_episode);
        println!("OtakuMesh: [play] step 1/url_template: derived={derived:?}");
        if let Some(url) = derived {
            if verify_url_looks_right(&url, &display_title).await {
                println!("OtakuMesh: [play] step 1/url_template: SUCCESS — opening {url} directly");
                // HTTP verification alone only confirms reachability + a
                // title-substring match, not full anime/episode identity —
                // reuse an existing cache's confidence tier when refreshing
                // one, otherwise start at the honest middle tier; the new
                // `Verify` stage below is what can actually earn a stronger
                // one, from a real loaded page.
                let confidence = cached.as_ref().map(|c| c.confidence.clone()).unwrap_or_else(|| "unverified".to_string());
                db.upsert_provider_resolution(
                    &title,
                    preference_id,
                    None,
                    cached.as_ref().and_then(|c| c.episode_offset),
                    &confidence,
                    now_secs(),
                )
                .map_err(|e| e.to_string())?;
                pending_search.set_at_verify_stage(&url, titles, title.clone(), preference_id, adjusted_episode);
                app.opener().open_url(url, None::<&str>).map_err(|e| e.to_string())?;
                return Ok(PlayNextEpisodeOutcome::Opened);
            }
            // Derived template no longer verifies — if this was reusing a
            // previously working mapping, it's stopped working; invalidate
            // and fall through to search automation rather than trust a
            // dead template. A first-ever derivation that fails verification
            // needs no invalidation, since nothing was cached yet.
            if cached.is_some() {
                println!("OtakuMesh: [play] step 1/url_template: derived URL failed verification — invalidating stale cache entry");
                db.invalidate_provider_resolution(&title, preference_id).map_err(|e| e.to_string())?;
                cached = None;
            } else {
                println!("OtakuMesh: [play] step 1/url_template: derived URL failed verification — falling through to search");
            }
        } else {
            println!("OtakuMesh: [play] step 1/url_template: nothing derivable — falling through to step 2");
        }

        // 2. Cached anime page — url_template couldn't derive anything
        // (not enough same-origin samples yet, or this site doesn't encode
        // the episode number in the URL at all) but a previous search
        // already resolved this pair's anime detail page. Skip straight to
        // it instead of the bare origin+search — the episode find/click
        // step still runs (and still reports back via
        // `/resolution-feedback`), it just starts one page hop closer than
        // a fresh search.
        if let Some(cached) = &cached {
            if let Some(anime_key) = cached.provider_anime_key.clone() {
                let adjusted_episode = (base_episode as i64 + cached.episode_offset.unwrap_or(0)).max(1) as u32;
                println!(
                    "OtakuMesh: [play] step 2/cached anime page: SUCCESS — opening {anime_key} directly at Episode stage, target episode={adjusted_episode}"
                );
                pending_search.set_at_episode_stage(
                    anime_key.clone(),
                    titles.clone(),
                    title.clone(),
                    preference_id,
                    adjusted_episode,
                    search_hint,
                    details.as_ref().and_then(|d| d.title_english.clone()),
                    details.as_ref().and_then(|d| d.title_romaji.clone()),
                );
                app.opener().open_url(anime_key, None::<&str>).map_err(|e| e.to_string())?;
                return Ok(PlayNextEpisodeOutcome::Opened);
            }
        }

        // 3. No usable cache at all — arm a fresh search. Already-matched
        // cross-site ids, when known, are passed through so the extension
        // can confirm the anime detail page via an outbound id link instead
        // of relying on text matching alone. Best-effort: absent for a
        // title no site has matched yet, same as everywhere else that
        // consults these lookups.
        //
        // The armed episode must be `adjusted_episode` (already defaulted
        // to 1 for a title with no watch history, via `base_episode`, and
        // offset-corrected when a cache row's `episode_offset` is known),
        // not the raw `episode` — passing a bare `None` through here used
        // to make `take_for_origin` (pairing.rs) treat "unknown progress"
        // as "no episode-click step needed" and abandon the pending-search
        // record right after the Search stage, silently skipping the
        // episode-click step entirely instead of defaulting to episode 1
        // the way steps 1 and 2 above already do.
        let anilist_id = db.find_anilist_id_by_title(&title).map_err(|e| e.to_string())?;
        let mal_id = db.find_mal_id_by_title(&title).map_err(|e| e.to_string())?;
        println!(
            "OtakuMesh: [play] step 3/fresh search: arming search at origin={origin} search_hint={search_hint:?} target episode={adjusted_episode} anilist_id={anilist_id:?} mal_id={mal_id:?}"
        );
        pending_search.set(
            origin.clone(),
            titles,
            Some(adjusted_episode),
            search_hint,
            title.clone(),
            preference_id,
            anilist_id,
            mal_id,
            details.as_ref().and_then(|d| d.title_english.clone()),
            details.as_ref().and_then(|d| d.title_romaji.clone()),
        );
        app.opener().open_url(origin, None::<&str>).map_err(|e| e.to_string())?;
        return Ok(PlayNextEpisodeOutcome::Opened);
    }
    let folder = db
        .get_anime_folder(&title)
        .map_err(|e| e.to_string())?
        .ok_or_else(|| "No folder matched for this anime yet".to_string())?;
    println!("OtakuMesh: [play] local_file: matched folder={folder}");
    let details = db
        .get_anime_details(&title)
        .map_err(|e| e.to_string())?
        .ok_or_else(|| "No details found for this anime".to_string())?;
    let next_episode = (details.progress + 1) as u32;
    println!("OtakuMesh: [play] local_file: looking for episode {next_episode} in {folder}");
    let file = match library::find_next_episode_file(
        std::path::Path::new(&folder),
        &title,
        &details.alternative_titles,
        next_episode,
    ) {
        Ok(file) => file,
        Err(e) => {
            println!("OtakuMesh: [play] local_file: FAILED — {e}");
            return Err(e);
        }
    };
    let file_str = file.to_str().ok_or_else(|| "invalid file path".to_string())?;
    println!("OtakuMesh: [play] local_file: SUCCESS — opening {file_str}");
    app.opener().open_path(file_str, None::<&str>).map_err(|e| e.to_string())?;
    Ok(PlayNextEpisodeOutcome::Opened)
}

/// Called after the user pastes a manual episode URL — either from
/// `EpisodeUrlSeeder`'s proactive bulk-seed form in Settings, or reactively
/// as an `ResolutionFailedPrompt` recovery action for a webpage preference
/// whose automation couldn't reach the episode on its own. Seeds it into
/// `watch_events` at
/// `progress_percent = 0` (see `Db::seed_watch_event_url` — visible to
/// future `derive_and_apply` calls, never counted as "episode watched"),
/// then opens it directly. Resolves to the existing canonical
/// `anime_status.title` first (same norm_title convention as every other
/// write path — see the CLAUDE.md gotcha), falling back to the raw title
/// for a not-yet-tracked anime.
#[tauri::command]
fn provide_episode_url(
    app: tauri::AppHandle,
    db: tauri::State<Db>,
    title: String,
    episode: u32,
    url: String,
) -> Result<(), String> {
    let canonical_title = db
        .get_anime_details(&title)
        .map_err(|e| e.to_string())?
        .map(|details| details.title)
        .unwrap_or(title);
    let now = now_secs();
    db.seed_watch_event_url(&canonical_title, episode, &url, now * 1000, now)
        .map_err(|e| e.to_string())?;
    app.opener().open_url(url, None::<&str>).map_err(|e| e.to_string())
}

/// Proactive counterpart to `provide_episode_url`, called from Settings
/// rather than in reaction to a "Play Next Episode" prompt — lets a user
/// seed several episode URLs for a title in one sitting (e.g. episodes 2,
/// 6, 14) so the "URL Auto Learner" webpage mode has enough same-origin
/// history to derive a template on the very first real play, instead of
/// building it up one manual prompt at a time. Does not open any URL
/// (nothing is being played right now); each entry is seeded the same way
/// `provide_episode_url` seeds one (`progress_percent = 0`, so it's usable
/// as a template sample but never counts as "episode watched").
#[tauri::command]
fn seed_episode_urls(db: tauri::State<Db>, title: String, urls: Vec<(u32, String)>) -> Result<(), String> {
    let canonical_title = db
        .get_anime_details(&title)
        .map_err(|e| e.to_string())?
        .map(|details| details.title)
        .unwrap_or(title);
    let now = now_secs();
    for (episode, url) in urls {
        db.seed_watch_event_url(&canonical_title, episode, &url, now * 1000, now)
            .map_err(|e| e.to_string())?;
    }
    Ok(())
}

/// Resolves whichever of AniList/MAL/Kitsu has a matched id for this title
/// (checked in that order) and opens that site's own anime page.
#[tauri::command]
fn open_anime_page(app: tauri::AppHandle, db: tauri::State<Db>, title: String) -> Result<(), String> {
    if let Some(id) = db.find_anilist_id_by_title(&title).map_err(|e| e.to_string())? {
        return app
            .opener()
            .open_url(format!("https://anilist.co/anime/{id}"), None::<&str>)
            .map_err(|e| e.to_string());
    }
    if let Some(id) = db.find_mal_id_by_title(&title).map_err(|e| e.to_string())? {
        return app
            .opener()
            .open_url(format!("https://myanimelist.net/anime/{id}"), None::<&str>)
            .map_err(|e| e.to_string());
    }
    if let Some(id) = db.find_kitsu_id_by_title(&title).map_err(|e| e.to_string())? {
        return app
            .opener()
            .open_url(format!("https://kitsu.app/anime/{id}"), None::<&str>)
            .map_err(|e| e.to_string());
    }
    Err("No matched site page found for this anime".to_string())
}

/// Opens `url` in a specific browser rather than the OS default handler —
/// used by the Extensions tab so each row's store link opens in the browser
/// that row is actually about, instead of whatever the user's Windows
/// default happens to be. `browser` is the executable name Windows' own
/// `HKCU/HKLM\...\App Paths` registry convention uses (e.g. `"chrome.exe"`)
/// — `tauri_plugin_opener::open_url`'s `with` argument forwards to the
/// `open` crate's `with_detached`, which already resolves a bare `.exe`
/// name through that same registry key (`open::windows::resolve_app_path`)
/// and launches it directly, so no registry lookup needs hand-rolling here.
/// Falls back to the OS default handler when the named browser isn't
/// installed (registry lookup miss) or its launch otherwise fails, rather
/// than leaving the click doing nothing.
#[tauri::command]
fn open_url_in_browser(app: tauri::AppHandle, browser: String, url: String) -> Result<(), String> {
    if app.opener().open_url(&url, Some(browser.as_str())).is_ok() {
        return Ok(());
    }
    app.opener().open_url(url, None::<&str>).map_err(|e| e.to_string())
}

#[derive(serde::Serialize, Clone)]
struct SiteSyncResult {
    site: &'static str,
    ok: bool,
    detail: String,
}

/// Re-syncs every connected site on launch, visibly, so drift caused by
/// edits made while OtakuMesh wasn't running (the motivating bug: MAL
/// showing "watching" while AniList/Kitsu show "Completed") gets caught
/// right away instead of waiting for the next manual "Sync now".
/// Fires an OS-level notification for every title whose next unwatched
/// episode has just aired (see `Db::find_new_available_episodes`), the
/// moment-of-detection complement to the persistent in-app badge
/// (`available_episode` in get_anime_list / AnimeList.tsx's green
/// "Episode N available" row). The DB call itself advances the
/// per-title watermark, so this is naturally idempotent — a title already
/// notified for its current available episode simply won't come back here
/// again until a further episode airs.
fn notify_new_available_episodes(app: &tauri::AppHandle, db: &Db) {
    let newly_available = match db.find_new_available_episodes() {
        Ok(v) => v,
        Err(e) => {
            eprintln!("OtakuMesh: failed to check for newly-available episodes: {e}");
            return;
        }
    };
    for (title, episode) in newly_available {
        if let Err(e) = app
            .notification()
            .builder()
            .title(&title)
            .body(format!("Episode {episode} is now available"))
            .show()
        {
            eprintln!("OtakuMesh: failed to show notification for '{title}': {e}");
        }
    }
}

/// Widens `notify_new_available_episodes` coverage to titles that function
/// can't see at all — anything with no `anilist_media_list` row, whether
/// because AniList isn't connected or because the title was never on the
/// user's own AniList list even though it's tracked via MAL/Kitsu. Runs
/// unconditionally (unlike `notify_new_available_episodes`, gated on a
/// successful AniList sync) since it works from public/unauthenticated
/// AniList queries, not the user's synced snapshot.
///
/// Two-tier fallback per title, from `Db::unresolved_active_titles_with_site_ids`:
///   1. Resolve an AniList id via `id_mappings` (through whichever of
///      MAL/Kitsu id is known) or, failing that, a live unauthenticated
///      title search (`anilist::find_best_match`) — covers any anime that
///      *is* on AniList's database but wasn't cross-referenced or wasn't on
///      the user's own list. Every id resolved this way, across every
///      title, is looked up in one batched `fetch_airing_status_by_ids`
///      call rather than one request per title.
///   2. For a title with no AniList id resolvable at all, fall back to
///      Kitsu's own `next_release` timestamp: once it's in the past, treat
///      the next unwatched episode as available. This can't say how many
///      episodes have aired the way AniList's `nextAiringEpisode` can — only
///      that time has passed since the last known release — so it's used
///      strictly as a last resort when step 1 finds nothing.
/// A title on neither AniList nor Kitsu (or unresolvable on either) still
/// gets no signal — a hard ceiling, not something more matching logic can
/// solve; MAL was ruled out as a data source since its API exposes a total
/// episode count and broadcast day/time, not an aired-so-far count.
async fn notify_unresolved_titles(app: &tauri::AppHandle, db: &Db) {
    let candidates = match db.unresolved_active_titles_with_site_ids() {
        Ok(v) => v,
        Err(e) => {
            eprintln!("OtakuMesh: failed to list unresolved notification candidates: {e}");
            return;
        }
    };
    if candidates.is_empty() {
        return;
    }

    let mut anilist_ids_by_title: std::collections::HashMap<String, i64> = std::collections::HashMap::new();
    for candidate in &candidates {
        let via_id_mappings = candidate
            .mal_id
            .and_then(|id| db.find_anilist_id_by_mal_id(id).ok().flatten())
            .or_else(|| candidate.kitsu_id.and_then(|id| db.find_anilist_id_by_kitsu_id(id).ok().flatten()));
        let resolved = match via_id_mappings {
            Some(id) => Some(id),
            None => anilist::find_best_match(&candidate.title)
                .await
                .ok()
                .flatten()
                .map(|m| m.id),
        };
        if let Some(id) = resolved {
            anilist_ids_by_title.insert(candidate.title.clone(), id);
        }
    }

    let aired_by_anilist_id = if anilist_ids_by_title.is_empty() {
        std::collections::HashMap::new()
    } else {
        let ids: Vec<i64> = anilist_ids_by_title.values().copied().collect();
        match anilist::fetch_airing_status_by_ids(&ids).await {
            Ok(map) => map,
            Err(e) => {
                eprintln!("OtakuMesh: failed to fetch AniList airing status for unresolved titles: {e}");
                std::collections::HashMap::new()
            }
        }
    };

    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0);

    for candidate in &candidates {
        let available = if let Some(anilist_id) = anilist_ids_by_title.get(&candidate.title) {
            let aired_episodes = aired_by_anilist_id.get(anilist_id).copied().flatten();
            db::compute_available_episode(aired_episodes, candidate.progress)
        } else if let Some(next_release) = &candidate.kitsu_next_release {
            match kitsu::parse_iso8601_utc_seconds(next_release) {
                Some(ts) if ts <= now => Some(candidate.progress + 1),
                _ => None,
            }
        } else {
            None
        };

        let Some(available) = available else { continue };
        match db.apply_notification_watermark(&candidate.title, available) {
            Ok(true) => {
                if let Err(e) = app
                    .notification()
                    .builder()
                    .title(&candidate.title)
                    .body(format!("Episode {available} is now available"))
                    .show()
                {
                    eprintln!("OtakuMesh: failed to show notification for '{}': {e}", candidate.title);
                }
            }
            Ok(false) => {}
            Err(e) => eprintln!(
                "OtakuMesh: failed to update notification watermark for '{}': {e}",
                candidate.title
            ),
        }
    }
}

async fn auto_sync_all_connected(app: tauri::AppHandle, db: Db) {
    let _ = app.emit("library-sync-started", ());

    let mut results = Vec::new();

    if db.get_config(ANILIST_ACCESS_TOKEN_KEY).ok().flatten().is_some() {
        let anilist_sync_result = do_sync_anilist(&db).await;
        // Only aired_episodes (populated from AniList's nextAiringEpisode)
        // can tell us a new episode just aired, so this only runs after a
        // successful AniList sync — a stale/failed sync would leave
        // anilist_media_list's aired_episodes untouched anyway.
        if anilist_sync_result.is_ok() {
            notify_new_available_episodes(&app, &db);
        }
        results.push(match anilist_sync_result {
            Ok(count) => SiteSyncResult { site: "anilist", ok: true, detail: format!("{count} entries") },
            Err(e) => SiteSyncResult { site: "anilist", ok: false, detail: e },
        });
    }
    if db.get_config(MAL_ACCESS_TOKEN_KEY).ok().flatten().is_some() {
        results.push(match do_sync_mal(&db).await {
            Ok(count) => SiteSyncResult { site: "mal", ok: true, detail: format!("{count} entries") },
            Err(e) => SiteSyncResult { site: "mal", ok: false, detail: e },
        });
    }
    if db.get_config(KITSU_ACCESS_TOKEN_KEY).ok().flatten().is_some() {
        results.push(match do_sync_kitsu(&db).await {
            Ok(count) => SiteSyncResult { site: "kitsu", ok: true, detail: format!("{count} entries") },
            Err(e) => SiteSyncResult { site: "kitsu", ok: false, detail: e },
        });
    }

    notify_unresolved_titles(&app, &db).await;

    let _ = app.emit("library-sync-finished", results);
}

/// Re-syncs every connected site every 30 minutes while the app stays open —
/// without this, a newly-aired episode (see `aired_episodes` in db.rs) would
/// only ever be picked up on the next app restart or a manual "Sync now",
/// which defeats the point of surfacing it as "available" automatically.
/// The interval's first tick fires immediately on subscribe, which is
/// skipped here since `auto_sync_all_connected` already runs once at launch
/// (see `run()`) — this loop only needs to cover the ticks after that.
async fn periodic_sync_loop(app: tauri::AppHandle, db: Db) {
    let mut interval = tokio::time::interval(std::time::Duration::from_secs(30 * 60));
    interval.tick().await;
    loop {
        interval.tick().await;
        auto_sync_all_connected(app.clone(), db.clone()).await;
    }
}

#[tauri::command]
async fn check_for_update(app: tauri::AppHandle) -> Result<Option<String>, String> {
    use tauri_plugin_updater::UpdaterExt;
    let updater = app.updater_builder().build().map_err(|e| e.to_string())?;
    match updater.check().await.map_err(|e| e.to_string())? {
        Some(update) => Ok(Some(update.version)),
        None => Ok(None),
    }
}

#[tauri::command]
async fn install_update(app: tauri::AppHandle) -> Result<(), String> {
    use tauri_plugin_updater::UpdaterExt;
    let updater = app.updater_builder().build().map_err(|e| e.to_string())?;
    if let Some(update) = updater.check().await.map_err(|e| e.to_string())? {
        update
            .download_and_install(|_, _| {}, || {})
            .await
            .map_err(|e| e.to_string())?;
        app.restart();
    }
    Ok(())
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    tauri::Builder::default()
        .plugin(tauri_plugin_opener::init())
        .plugin(tauri_plugin_dialog::init())
        .plugin(tauri_plugin_notification::init())
        .plugin(tauri_plugin_updater::Builder::new().build())
        .setup(|app| {
            let data_dir = app
                .path()
                .app_data_dir()
                .expect("failed to resolve app data dir");
            let pairing_state = PairingState::load_or_create(&data_dir);
            app.manage(pairing_state.clone());
            let db = Db::init(&data_dir);
            db.migrate_legacy_secrets();
            app.manage(db.clone());
            let mal_pending = MalPendingState::new();
            app.manage(mal_pending.clone());
            let pending_search = PendingSearchState::new();
            app.manage(pending_search.clone());
            let job_queue = JobQueue::new(app.handle().clone(), db.clone());
            app.manage(job_queue.clone());
            let initial_folders = db.list_library_folders().unwrap_or_default();
            let library_watcher = LibraryWatcher::start(app.handle().clone(), db.clone(), initial_folders);
            app.manage(library_watcher);
            let initial_scan_db = db.clone();
            tauri::async_runtime::spawn_blocking(move || library::scan_once(&initial_scan_db));
            let app_state = AppState {
                pairing: pairing_state,
                db: db.clone(),
                app_handle: app.handle().clone(),
                mal_pending: mal_pending.clone(),
                tick_cache: TickMatchCache::new(),
                pending_search: pending_search.clone(),
                jobs: job_queue,
            };
            tauri::async_runtime::spawn(pairing::run_server(app_state));
            let id_map_db = db.clone();
            tauri::async_runtime::spawn(async move { id_map::refresh_if_stale(&id_map_db).await });
            let sync_app_handle = app.handle().clone();
            tauri::async_runtime::spawn(auto_sync_all_connected(sync_app_handle, db.clone()));
            let periodic_sync_app_handle = app.handle().clone();
            tauri::async_runtime::spawn(periodic_sync_loop(periodic_sync_app_handle, db));
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            start_pairing_mode,
            get_connection_status,
            refresh_id_map,
            get_id_map_status,
            get_anilist_season,
            get_anime_list,
            set_anime_status,
            add_anime_tag,
            remove_anime_tag,
            get_all_tags,
            create_tag,
            delete_tag,
            discard_pending_anime,
            get_anilist_connection_status,
            sync_anilist_list,
            disconnect_anilist,
            start_mal_pairing,
            get_mal_connection_status,
            sync_mal_list,
            disconnect_mal,
            connect_kitsu,
            get_kitsu_connection_status,
            sync_kitsu_list,
            disconnect_kitsu,
            get_sync_conflicts,
            resolve_sync_conflict,
            get_anime_details,
            search_anime,
            save_anime_details,
            undo_episode_mark,
            list_jobs,
            get_anime_list_prefs,
            set_anime_list_prefs,
            get_episode_complete_threshold,
            set_episode_complete_threshold,
            list_library_folders,
            add_library_folder,
            remove_library_folder,
            rescan_library,
            set_anime_folder,
            set_anime_alternative_titles,
            set_anime_website,
            list_play_preferences,
            add_play_preference,
            remove_play_preference,
            reset_play_preference_detection,
            open_play_preference_home,
            open_anime_folder,
            play_next_episode,
            provide_episode_url,
            seed_episode_urls,
            open_anime_page,
            open_url_in_browser,
            check_for_update,
            install_update
        ])
        .run(tauri::generate_context!())
        .expect("error while running tauri application");
}

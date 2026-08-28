mod anilist;
mod db;
mod http;
mod id_map;
mod kitsu;
mod mal;
mod pairing;

use anilist::AnilistMedia;
use db::{
    AnimeDetails, AnimeListEntry, Db, SyncConflictEntry, ANILIST_ACCESS_TOKEN_KEY,
    ANILIST_SCORE_FORMAT_KEY, ANILIST_TOKEN_EXPIRES_AT_KEY, ANILIST_USERNAME_KEY, ANILIST_USER_ID_KEY,
    KITSU_ACCESS_TOKEN_KEY, KITSU_REFRESH_TOKEN_KEY, KITSU_TOKEN_EXPIRES_AT_KEY, KITSU_USERNAME_KEY,
    KITSU_USER_ID_KEY, MAL_ACCESS_TOKEN_KEY, MAL_CLIENT_ID_KEY, MAL_REFRESH_TOKEN_KEY,
    MAL_TOKEN_EXPIRES_AT_KEY, MAL_USERNAME_KEY,
};
use pairing::{AppState, MalPendingAuth, MalPendingState, PairingState};
use std::time::{SystemTime, UNIX_EPOCH};
use tauri::{Emitter, Manager};
use uuid::Uuid;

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

/// Pushes the chosen source's status+progress out to local and to every
/// other connected, matched site — the "Overwrite" action on the Sync
/// Issues tab. Unlike `set_anime_status` (a passive dropdown change that
/// only logs push failures), this is a deliberate correction the user just
/// asked for, so failures are collected and returned instead of swallowed.
#[tauri::command]
async fn resolve_sync_conflict(
    db: tauri::State<'_, Db>,
    title: String,
    status: String,
    progress: i64,
) -> Result<Vec<String>, String> {
    if !VALID_STATUSES.contains(&status.as_str()) {
        return Err(format!("invalid status: {status}"));
    }

    let mut warnings = Vec::new();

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

    if let Some(anilist_status) = anilist::to_anilist_status(&status) {
        let access_token = db.get_config(ANILIST_ACCESS_TOKEN_KEY).map_err(|e| e.to_string())?;
        let media_id = db.find_anilist_id_by_title(&title).map_err(|e| e.to_string())?;
        if let (Some(access_token), Some(media_id)) = (access_token, media_id) {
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

    if let Some(mal_status) = mal::to_mal_status(&status) {
        let mal_id = db.find_mal_id_by_title(&title).map_err(|e| e.to_string())?;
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
        let entry_id = db.find_kitsu_entry_by_title(&title).map_err(|e| e.to_string())?;
        if let Some(entry_id) = entry_id {
            let kitsu_progress = if is_completing { kitsu_total.unwrap_or(progress) } else { progress };
            match get_valid_kitsu_access_token(&db).await {
                Ok(access_token) => {
                    match kitsu::update_list_status(&access_token, entry_id, kitsu_status, Some(kitsu_progress), None, None, None, None, None, None).await {
                        Ok(()) => {
                            let sync_result = do_sync_kitsu(&db).await;
                            verify_push(&db, "Kitsu", kitsu_status, kitsu_progress, sync_result, |db| db.get_kitsu_snapshot(&title), &mut warnings);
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

/// Saves the full Search/Edit dialog — status, progress, rewatch state,
/// score, notes, and dates — locally and out to every connected site that
/// can be resolved for this title. Shares `resolve_sync_conflict`'s
/// warnings-returned pattern since this is also a deliberate, user-triggered
/// save rather than a passive dropdown change. `anilist_id`/`mal_id`/
/// `kitsu_id` are populated when called from a Search result that already
/// knows them; left `None` from Anime List "Edit", where ids are instead
/// resolved by title exactly like every other edit path.
#[allow(clippy::too_many_arguments)]
#[tauri::command]
async fn save_anime_details(
    db: tauri::State<'_, Db>,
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
    if !VALID_STATUSES.contains(&status.as_str()) {
        return Err(format!("invalid status: {status}"));
    }

    let mut warnings = Vec::new();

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
        now_secs(),
    )
    .map_err(|e| e.to_string())?;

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

    if let Some(kitsu_status) = kitsu::to_kitsu_status(&status) {
        let kitsu_rating_twenty = score.map(|s| (s / 5.0).round() as i64);
        let existing_entry_id = db.find_kitsu_entry_by_title(&title).map_err(|e| e.to_string())?;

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
                        // find_kitsu_entry_by_title already matched this entry by title
                        // to get here, so a title-based re-check is safe.
                        verify_push(&db, "Kitsu", kitsu_status, progress, sync_result, |db| db.get_kitsu_snapshot(&title), &mut warnings);
                    }
                    Err(e) => warnings.push(format!("Failed to update Kitsu: {e}")),
                },
                Err(e) => warnings.push(format!("Failed to update Kitsu: {e}")),
            },
            None => {
                let media_id = match kitsu_id {
                    Some(id) => Some(id),
                    None => match anilist_id {
                        Some(a_id) => db.find_kitsu_id_by_anilist_id(a_id).map_err(|e| e.to_string())?,
                        None => match mal_id {
                            Some(m_id) => db.find_kitsu_id_by_mal_id(m_id).map_err(|e| e.to_string())?,
                            None => None,
                        },
                    },
                };
                if let Some(media_id) = media_id {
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

    Ok(warnings)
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
async fn auto_sync_all_connected(app: tauri::AppHandle, db: Db) {
    let _ = app.emit("library-sync-started", ());

    let mut results = Vec::new();

    if db.get_config(ANILIST_ACCESS_TOKEN_KEY).ok().flatten().is_some() {
        results.push(match do_sync_anilist(&db).await {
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

    let _ = app.emit("library-sync-finished", results);
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    tauri::Builder::default()
        .plugin(tauri_plugin_opener::init())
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
            let app_state = AppState {
                pairing: pairing_state,
                db: db.clone(),
                app_handle: app.handle().clone(),
                mal_pending: mal_pending.clone(),
            };
            tauri::async_runtime::spawn(pairing::run_server(app_state));
            let id_map_db = db.clone();
            tauri::async_runtime::spawn(async move { id_map::refresh_if_stale(&id_map_db).await });
            let sync_app_handle = app.handle().clone();
            tauri::async_runtime::spawn(auto_sync_all_connected(sync_app_handle, db));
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
            save_anime_details
        ])
        .run(tauri::generate_context!())
        .expect("error while running tauri application");
}

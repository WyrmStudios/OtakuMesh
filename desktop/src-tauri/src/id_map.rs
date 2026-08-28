use crate::db::{Db, IdMappingRecord};
use serde::Deserialize;
use std::time::{SystemTime, UNIX_EPOCH};

const FRIBB_URL: &str = "https://raw.githubusercontent.com/Fribb/anime-lists/master/anime-list-full.json";
const REFRESH_INTERVAL_SECS: i64 = 7 * 24 * 60 * 60;

// Upstream rows carry many more fields (anisearch_id, livechart_id, themoviedb_id,
// season, ...) — only the ones OtakuMesh actually links against are pulled out here.
#[derive(Deserialize)]
struct RawEntry {
    anidb_id: Option<i64>,
    anilist_id: Option<i64>,
    mal_id: Option<i64>,
    kitsu_id: Option<i64>,
    tvdb_id: Option<i64>,
    imdb_id: Option<Vec<String>>,
}

fn now_secs() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .expect("system clock before unix epoch")
        .as_secs() as i64
}

/// Refreshes the cached id map only if it's missing or older than a week, then
/// leaves it alone — call on every startup, it's a no-op most of the time.
pub async fn refresh_if_stale(db: &Db) {
    let last_refresh = db.get_id_map_last_refresh().unwrap_or(None);
    let is_stale = match last_refresh {
        Some(ts) => now_secs() - ts > REFRESH_INTERVAL_SECS,
        None => true,
    };

    if !is_stale {
        println!("OtakuMesh: id map cache is fresh, skipping refresh");
        return;
    }

    if let Err(e) = refresh(db).await {
        eprintln!("OtakuMesh: failed to refresh Fribb id map: {e}");
    }
}

/// Unconditional fetch + replace — used for startup refresh and the manual
/// "Refresh Now" settings action.
pub async fn refresh(db: &Db) -> Result<(), String> {
    println!("OtakuMesh: fetching Fribb anime-lists id map...");

    let response = reqwest::get(FRIBB_URL)
        .await
        .map_err(|e| format!("request failed: {e}"))?;
    let raw_entries: Vec<RawEntry> = response
        .json()
        .await
        .map_err(|e| format!("failed to parse response: {e}"))?;

    // ~20% of upstream rows carry none of anidb_id/anilist_id/mal_id (e.g. entries
    // only known to anime-planet or livechart) — useless for matching a detected
    // show to an AniList/MAL entry, so they're dropped rather than cached.
    let records: Vec<IdMappingRecord> = raw_entries
        .into_iter()
        .filter(|e| e.anidb_id.is_some() || e.anilist_id.is_some() || e.mal_id.is_some())
        .map(|e| IdMappingRecord {
            anidb_id: e.anidb_id,
            anilist_id: e.anilist_id,
            mal_id: e.mal_id,
            kitsu_id: e.kitsu_id,
            tvdb_id: e.tvdb_id,
            imdb_id: e.imdb_id.and_then(|ids| ids.into_iter().next()),
        })
        .collect();

    let count = records.len();
    db.replace_id_mappings(&records)
        .map_err(|e| format!("failed to store id map: {e}"))?;
    db.set_id_map_last_refresh(now_secs())
        .map_err(|e| format!("failed to record refresh timestamp: {e}"))?;

    println!("OtakuMesh: cached {count} Fribb id mappings");
    Ok(())
}

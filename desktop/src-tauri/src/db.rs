use rusqlite::{params, Connection, OptionalExtension};
use std::{
    collections::{HashMap, HashSet},
    path::Path,
    sync::{Arc, Mutex},
};

#[derive(Clone)]
pub struct Db {
    conn: Arc<Mutex<Connection>>,
}

pub struct WatchEventRecord {
    pub title: String,
    pub episode: Option<u32>,
    pub progress_percent: u32,
    pub url: String,
    pub detected_at: i64,
}

pub const STATUS_WATCHING: &str = "watching";
pub const STATUS_COMPLETED: &str = "completed";
pub const STATUS_ON_HOLD: &str = "on_hold";
pub const STATUS_DROPPED: &str = "dropped";
pub const STATUS_PLAN_TO_WATCH: &str = "plan_to_watch";
pub const STATUS_IGNORED: &str = "ignored";
/// Internal-only: a title just detected for the first time, awaiting the
/// user's confirmation toast. Never user-selectable (not in VALID_STATUSES),
/// and excluded from every tab in get_anime_list until resolved to a real
/// status via set_anime_status.
pub const STATUS_PENDING: &str = "pending";

pub const ANILIST_ACCESS_TOKEN_KEY: &str = "anilist_access_token";
pub const ANILIST_TOKEN_EXPIRES_AT_KEY: &str = "anilist_token_expires_at";
pub const ANILIST_USER_ID_KEY: &str = "anilist_user_id";
pub const ANILIST_USERNAME_KEY: &str = "anilist_username";
/// Cached result of `anilist::fetch_score_format` — the account's scoring
/// scale (POINT_100/POINT_10_DECIMAL/etc), fetched lazily the first time a
/// score is pushed and reused after that, since it rarely changes.
pub const ANILIST_SCORE_FORMAT_KEY: &str = "anilist_score_format";

pub const MAL_ACCESS_TOKEN_KEY: &str = "mal_access_token";
pub const MAL_REFRESH_TOKEN_KEY: &str = "mal_refresh_token";
pub const MAL_TOKEN_EXPIRES_AT_KEY: &str = "mal_token_expires_at";
pub const MAL_CLIENT_ID_KEY: &str = "mal_client_id";
pub const MAL_USERNAME_KEY: &str = "mal_username";

pub const KITSU_ACCESS_TOKEN_KEY: &str = "kitsu_access_token";
pub const KITSU_REFRESH_TOKEN_KEY: &str = "kitsu_refresh_token";
pub const KITSU_TOKEN_EXPIRES_AT_KEY: &str = "kitsu_token_expires_at";
pub const KITSU_USER_ID_KEY: &str = "kitsu_user_id";
pub const KITSU_USERNAME_KEY: &str = "kitsu_username";

/// Keys whose values are OAuth secrets (access/refresh tokens) rather than
/// plain settings. get_config/set_config/delete_config route these through
/// the OS keychain (Windows Credential Manager / macOS Keychain / Linux
/// Secret Service via the `keyring` crate) instead of the app_config table,
/// so a copy of the sqlite file alone can't be used to impersonate the user
/// on AniList/MAL/Kitsu. Everything else (usernames, ids, expiry timestamps,
/// the MAL client id, which is a public OAuth client identifier, not a
/// secret) stays in app_config as before.
const SECRET_CONFIG_KEYS: &[&str] = &[
    ANILIST_ACCESS_TOKEN_KEY,
    MAL_ACCESS_TOKEN_KEY,
    MAL_REFRESH_TOKEN_KEY,
    KITSU_ACCESS_TOKEN_KEY,
    KITSU_REFRESH_TOKEN_KEY,
];

const KEYRING_SERVICE: &str = "com.jochem.otakumesh";

/// Wraps keyring::Entry::new, which only fails on malformed service/user
/// strings (never happens here — both are static). Callers still handle the
/// Result because the underlying OS keychain call can fail at runtime.
fn keyring_entry(key: &str) -> Result<keyring::Entry, keyring::Error> {
    keyring::Entry::new(KEYRING_SERVICE, key)
}

#[derive(serde::Serialize)]
pub struct AnimeListEntry {
    pub title: String,
    pub last_episode: Option<i64>,
    pub last_progress_percent: i64,
    pub episodes_watched: i64,
    pub episodes_total: Option<i64>,
    pub last_watched_at: Option<i64>,
    pub status: String,
    pub tags: Vec<String>,
    pub anilist_score: Option<f64>,
    pub format: Option<String>,
    pub season_label: Option<String>,
    pub cover_image: Option<String>,
    /// True if this title was found in the last synced AniList list snapshot.
    /// Always false if AniList has never been synced — the frontend is
    /// responsible for only surfacing this as "not matched" when AniList is
    /// actually connected (see get_anilist_connection_status).
    pub anilist_matched: bool,
    /// Same as anilist_matched, but against the last synced MyAnimeList
    /// snapshot.
    pub mal_matched: bool,
    /// MAL's own 1-10 score for this entry (kept separate from anilist_score,
    /// which is on AniList's 0-100 scale).
    pub mal_score: Option<f64>,
    /// Same as anilist_matched, but against the last synced Kitsu snapshot.
    pub kitsu_matched: bool,
    /// Kitsu's own 0.5-10 score for this entry (ratingTwenty / 2).
    pub kitsu_score: Option<f64>,
}

/// One source's status/progress for a single title, as compared across
/// local/AniList/MAL/Kitsu by `get_sync_conflicts`. `status` is already
/// normalized to our internal vocab.
#[derive(serde::Serialize, Clone)]
pub struct SiteEntry {
    pub status: String,
    pub progress: i64,
    pub episodes_total: Option<i64>,
}

/// One title where local/AniList/MAL/Kitsu don't all agree on status and/or
/// progress. A `None` source means that site has no data for this title
/// (not connected, or the title isn't in that site's library) — it's simply
/// excluded from the comparison, not treated as a mismatch on its own.
#[derive(serde::Serialize)]
pub struct SyncConflictEntry {
    pub title: String,
    pub cover_image: Option<String>,
    pub format: Option<String>,
    pub local: Option<SiteEntry>,
    pub anilist: Option<SiteEntry>,
    pub mal: Option<SiteEntry>,
    pub kitsu: Option<SiteEntry>,
}

/// One row as fetched from AniList's MediaListCollection — a snapshot replaced
/// wholesale on every sync. `status` is AniList's raw enum string (CURRENT,
/// PLANNING, etc); it's mapped to our internal status vocab at display time.
pub struct AnilistMediaListRow {
    pub anilist_id: i64,
    pub title: String,
    pub cover_image: Option<String>,
    pub episodes: Option<i64>,
    pub format: Option<String>,
    pub season: Option<String>,
    pub season_year: Option<i64>,
    pub score: Option<f64>,
    pub progress: i64,
    pub status: String,
}

pub struct AnilistTitleMatch {
    pub cover_image: Option<String>,
    pub format: Option<String>,
    pub episodes: Option<i64>,
    pub season_label: Option<String>,
}

/// The local `anime_status` row's editable detail fields, as shown/edited in
/// the Search/Edit dialog. `score` is on AniList's 0-100 scale (same
/// convention `anilist_score` uses elsewhere), converted to each site's own
/// scale only at push time.
#[derive(serde::Serialize)]
pub struct AnimeDetails {
    pub title: String,
    pub status: String,
    pub progress: i64,
    pub is_rewatching: bool,
    pub rewatch_count: i64,
    pub score: Option<f64>,
    pub notes: String,
    pub started_at: Option<String>,
    pub completed_at: Option<String>,
}

/// One row as fetched from MAL's `users/@me/animelist` — a snapshot replaced
/// wholesale on every sync, same rationale as AnilistMediaListRow. `status` is
/// MAL's raw list status string (watching, completed, ...), which already
/// matches our internal vocab, but is still passed through map_mal_status for
/// safety.
pub struct MalMediaListRow {
    pub mal_id: i64,
    pub title: String,
    pub cover_image: Option<String>,
    pub episodes: Option<i64>,
    pub format: Option<String>,
    pub season: Option<String>,
    pub season_year: Option<i64>,
    pub score: Option<f64>,
    pub progress: i64,
    pub status: String,
}

/// One row as fetched from Kitsu's `library-entries` (sideloaded with its
/// related anime resource) — a snapshot replaced wholesale on every sync,
/// same rationale as AnilistMediaListRow. `entry_id` is the libraryEntries
/// resource id (needed to PATCH it later), distinct from `kitsu_id`, the
/// anime resource id used for cross-site matching via id_mappings. Kitsu
/// doesn't expose a season name, only a start date, so there's no `season`
/// field here.
pub struct KitsuMediaListRow {
    pub kitsu_id: i64,
    pub entry_id: i64,
    pub title: String,
    pub cover_image: Option<String>,
    pub episodes: Option<i64>,
    pub format: Option<String>,
    pub season_year: Option<i64>,
    pub score: Option<f64>,
    pub progress: i64,
    pub status: String,
}

fn map_anilist_status(status: &str) -> &'static str {
    match status {
        "CURRENT" | "REPEATING" => STATUS_WATCHING,
        "PLANNING" => STATUS_PLAN_TO_WATCH,
        "COMPLETED" => STATUS_COMPLETED,
        "DROPPED" => STATUS_DROPPED,
        "PAUSED" => STATUS_ON_HOLD,
        _ => STATUS_WATCHING,
    }
}

fn map_mal_status(status: &str) -> &'static str {
    match status {
        "watching" => STATUS_WATCHING,
        "completed" => STATUS_COMPLETED,
        "on_hold" => STATUS_ON_HOLD,
        "dropped" => STATUS_DROPPED,
        "plan_to_watch" => STATUS_PLAN_TO_WATCH,
        _ => STATUS_PLAN_TO_WATCH,
    }
}

fn map_kitsu_status(status: &str) -> &'static str {
    match status {
        "current" => STATUS_WATCHING,
        "completed" => STATUS_COMPLETED,
        "on_hold" => STATUS_ON_HOLD,
        "dropped" => STATUS_DROPPED,
        "planned" => STATUS_PLAN_TO_WATCH,
        _ => STATUS_PLAN_TO_WATCH,
    }
}

fn format_season_label(season: &Option<String>, season_year: Option<i64>) -> Option<String> {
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

fn normalize_title(title: &str) -> String {
    title.trim().to_lowercase()
}

#[derive(Debug, Clone)]
pub struct IdMappingRecord {
    pub anidb_id: Option<i64>,
    pub anilist_id: Option<i64>,
    pub mal_id: Option<i64>,
    pub kitsu_id: Option<i64>,
    pub tvdb_id: Option<i64>,
    pub imdb_id: Option<String>,
}

const ID_MAP_LAST_REFRESH_KEY: &str = "id_map_last_refresh";

impl Db {
    pub fn init(data_dir: &Path) -> Self {
        if let Err(e) = std::fs::create_dir_all(data_dir) {
            eprintln!("OtakuMesh: failed to create data dir: {e}");
        }

        let path = data_dir.join("otakumesh.db");
        let conn = Connection::open(&path).expect("failed to open OtakuMesh database");

        // detected_at is client epoch millis (extension's Date.now()); received_at is server epoch seconds.
        conn.execute(
            "CREATE TABLE IF NOT EXISTS watch_events (
                id               INTEGER PRIMARY KEY AUTOINCREMENT,
                title            TEXT NOT NULL,
                episode          INTEGER,
                progress_percent INTEGER NOT NULL,
                url              TEXT NOT NULL,
                detected_at      INTEGER NOT NULL,
                received_at      INTEGER NOT NULL
            )",
            [],
        )
        .expect("failed to create watch_events table");

        // Fribb's anime-lists cross-service ID map. Most rows are missing at least one
        // of these fields (only ~37% of upstream entries even carry an anidb_id), so
        // nothing here is NOT NULL — `id` is the only real primary key.
        conn.execute(
            "CREATE TABLE IF NOT EXISTS id_mappings (
                id         INTEGER PRIMARY KEY AUTOINCREMENT,
                anidb_id   INTEGER,
                anilist_id INTEGER,
                mal_id     INTEGER,
                kitsu_id   INTEGER,
                tvdb_id    INTEGER,
                imdb_id    TEXT
            )",
            [],
        )
        .expect("failed to create id_mappings table");
        conn.execute(
            "CREATE INDEX IF NOT EXISTS idx_id_mappings_anidb ON id_mappings(anidb_id)",
            [],
        )
        .expect("failed to create id_mappings anidb index");
        conn.execute(
            "CREATE INDEX IF NOT EXISTS idx_id_mappings_anilist ON id_mappings(anilist_id)",
            [],
        )
        .expect("failed to create id_mappings anilist index");
        conn.execute(
            "CREATE INDEX IF NOT EXISTS idx_id_mappings_mal ON id_mappings(mal_id)",
            [],
        )
        .expect("failed to create id_mappings mal index");
        conn.execute(
            "CREATE INDEX IF NOT EXISTS idx_id_mappings_kitsu ON id_mappings(kitsu_id)",
            [],
        )
        .expect("failed to create id_mappings kitsu index");

        conn.execute(
            "CREATE TABLE IF NOT EXISTS id_map_meta (
                key   TEXT PRIMARY KEY,
                value TEXT NOT NULL
            )",
            [],
        )
        .expect("failed to create id_map_meta table");

        // Generic key/value store for small app settings — currently the AniList
        // client id, access token, token expiry, and connected username/id.
        conn.execute(
            "CREATE TABLE IF NOT EXISTS app_config (
                key   TEXT PRIMARY KEY,
                value TEXT NOT NULL
            )",
            [],
        )
        .expect("failed to create app_config table");

        // One row per distinct title ever seen. Auto-created the first time a title
        // is watched (status = watching); "ignored" means the user dismissed the
        // add-toast and it should never resurface.
        conn.execute(
            "CREATE TABLE IF NOT EXISTS anime_status (
                title      TEXT PRIMARY KEY,
                status     TEXT NOT NULL,
                created_at INTEGER NOT NULL,
                updated_at INTEGER NOT NULL
            )",
            [],
        )
        .expect("failed to create anime_status table");

        // Explicit progress correction from a Sync Issues "Use this" resolution.
        // NULL (the default for every pre-existing row) means "derive progress
        // from watch_events as usual" — this only overrides that when the user
        // has deliberately told local to match another site's progress.
        if conn
            .prepare("SELECT progress_override FROM anime_status LIMIT 1")
            .is_err()
        {
            conn.execute("ALTER TABLE anime_status ADD COLUMN progress_override INTEGER", [])
                .expect("failed to add progress_override column");
        }

        // Taiga-style detail fields, editable via the Search/Edit dialog and
        // pushed out to whichever connected sites support them. All nullable
        // or zero-defaulted so every pre-existing row is unaffected.
        if conn.prepare("SELECT score FROM anime_status LIMIT 1").is_err() {
            conn.execute("ALTER TABLE anime_status ADD COLUMN score REAL", [])
                .expect("failed to add score column");
            conn.execute(
                "ALTER TABLE anime_status ADD COLUMN notes TEXT NOT NULL DEFAULT ''",
                [],
            )
            .expect("failed to add notes column");
            conn.execute(
                "ALTER TABLE anime_status ADD COLUMN rewatch_count INTEGER NOT NULL DEFAULT 0",
                [],
            )
            .expect("failed to add rewatch_count column");
            conn.execute(
                "ALTER TABLE anime_status ADD COLUMN is_rewatching INTEGER NOT NULL DEFAULT 0",
                [],
            )
            .expect("failed to add is_rewatching column");
            conn.execute("ALTER TABLE anime_status ADD COLUMN started_at TEXT", [])
                .expect("failed to add started_at column");
            conn.execute("ALTER TABLE anime_status ADD COLUMN completed_at TEXT", [])
                .expect("failed to add completed_at column");
        }

        conn.execute(
            "CREATE TABLE IF NOT EXISTS anime_tags (
                title TEXT NOT NULL,
                tag   TEXT NOT NULL,
                PRIMARY KEY (title, tag)
            )",
            [],
        )
        .expect("failed to create anime_tags table");

        // The registry of tags a user has defined (managed from Settings). anime_tags
        // rows reference these by name but aren't FK-enforced — the UI only ever lets
        // you assign a tag that exists here.
        conn.execute(
            "CREATE TABLE IF NOT EXISTS tags (
                name TEXT PRIMARY KEY
            )",
            [],
        )
        .expect("failed to create tags table");

        // Wholesale snapshot of the connected user's AniList list, replaced on every
        // sync. Merged into get_anime_list by (normalized) title match against
        // locally tracked entries, and used as-is for titles never seen locally.
        conn.execute(
            "CREATE TABLE IF NOT EXISTS anilist_media_list (
                anilist_id  INTEGER PRIMARY KEY,
                title       TEXT NOT NULL,
                cover_image TEXT,
                episodes    INTEGER,
                format      TEXT,
                season      TEXT,
                season_year INTEGER,
                score       REAL,
                progress    INTEGER NOT NULL,
                status      TEXT NOT NULL,
                synced_at   INTEGER NOT NULL
            )",
            [],
        )
        .expect("failed to create anilist_media_list table");

        // Wholesale snapshot of the connected user's MyAnimeList list, replaced on
        // every sync — mirrors anilist_media_list exactly, same merge rationale.
        conn.execute(
            "CREATE TABLE IF NOT EXISTS mal_media_list (
                mal_id      INTEGER PRIMARY KEY,
                title       TEXT NOT NULL,
                cover_image TEXT,
                episodes    INTEGER,
                format      TEXT,
                season      TEXT,
                season_year INTEGER,
                score       REAL,
                progress    INTEGER NOT NULL,
                status      TEXT NOT NULL,
                synced_at   INTEGER NOT NULL
            )",
            [],
        )
        .expect("failed to create mal_media_list table");

        // Wholesale snapshot of the connected user's Kitsu library, replaced on
        // every sync — mirrors mal_media_list, plus entry_id (the libraryEntries
        // resource id, needed to PATCH an entry; kitsu_id is the anime resource
        // id, used for matching). No `season` column — Kitsu doesn't expose one.
        conn.execute(
            "CREATE TABLE IF NOT EXISTS kitsu_media_list (
                kitsu_id    INTEGER PRIMARY KEY,
                entry_id    INTEGER NOT NULL,
                title       TEXT NOT NULL,
                cover_image TEXT,
                episodes    INTEGER,
                format      TEXT,
                season_year INTEGER,
                score       REAL,
                progress    INTEGER NOT NULL,
                status      TEXT NOT NULL,
                synced_at   INTEGER NOT NULL
            )",
            [],
        )
        .expect("failed to create kitsu_media_list table");

        Self {
            conn: Arc::new(Mutex::new(conn)),
        }
    }

    pub fn insert_watch_event(&self, event: &WatchEventRecord, received_at: i64) -> rusqlite::Result<()> {
        let conn = self.conn.lock().expect("db mutex poisoned");
        conn.execute(
            "INSERT INTO watch_events (title, episode, progress_percent, url, detected_at, received_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
            params![
                event.title,
                event.episode,
                event.progress_percent,
                event.url,
                event.detected_at,
                received_at,
            ],
        )?;
        Ok(())
    }

    /// Wipes and reloads the whole id_mappings table from a fresh Fribb fetch — the
    /// upstream file has no stable per-row key we can diff against, so a full
    /// replace inside one transaction is simpler than reconciling.
    pub fn replace_id_mappings(&self, records: &[IdMappingRecord]) -> rusqlite::Result<()> {
        let mut conn = self.conn.lock().expect("db mutex poisoned");
        let tx = conn.transaction()?;
        tx.execute("DELETE FROM id_mappings", [])?;
        {
            let mut stmt = tx.prepare(
                "INSERT INTO id_mappings (anidb_id, anilist_id, mal_id, kitsu_id, tvdb_id, imdb_id)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
            )?;
            for record in records {
                stmt.execute(params![
                    record.anidb_id,
                    record.anilist_id,
                    record.mal_id,
                    record.kitsu_id,
                    record.tvdb_id,
                    record.imdb_id,
                ])?;
            }
        }
        tx.commit()
    }

    pub fn get_id_map_last_refresh(&self) -> rusqlite::Result<Option<i64>> {
        let conn = self.conn.lock().expect("db mutex poisoned");
        conn.query_row(
            "SELECT value FROM id_map_meta WHERE key = ?1",
            params![ID_MAP_LAST_REFRESH_KEY],
            |row| row.get::<_, String>(0),
        )
        .optional()
        .map(|opt| opt.and_then(|s| s.parse::<i64>().ok()))
    }

    pub fn set_id_map_last_refresh(&self, timestamp: i64) -> rusqlite::Result<()> {
        let conn = self.conn.lock().expect("db mutex poisoned");
        conn.execute(
            "INSERT INTO id_map_meta (key, value) VALUES (?1, ?2)
             ON CONFLICT(key) DO UPDATE SET value = excluded.value",
            params![ID_MAP_LAST_REFRESH_KEY, timestamp.to_string()],
        )?;
        Ok(())
    }

    pub fn id_mapping_count(&self) -> rusqlite::Result<i64> {
        let conn = self.conn.lock().expect("db mutex poisoned");
        conn.query_row("SELECT COUNT(*) FROM id_mappings", [], |row| row.get(0))
    }

    /// One row per distinct title tracked locally, merged with the AniList list
    /// snapshot (if connected): AniList's progress/episode-total/score/format/season
    /// enrich matching titles, and AniList entries with no local watch history
    /// (e.g. "plan to watch") are added outright. Titles the user dismissed
    /// (status = ignored) are left out entirely either way.
    pub fn get_anime_list(&self) -> rusqlite::Result<Vec<AnimeListEntry>> {
        let conn = self.conn.lock().expect("db mutex poisoned");

        let mut local_stmt = conn.prepare(
            "SELECT w.title,
                    w.episode,
                    w.progress_percent,
                    w.detected_at,
                    COALESCE(s.progress_override, (SELECT COUNT(DISTINCT w2.episode) FROM watch_events w2 WHERE w2.title = w.title)) AS episodes_watched,
                    COALESCE(s.status, ?1) AS status,
                    COALESCE((SELECT GROUP_CONCAT(t.tag, ',') FROM anime_tags t WHERE t.title = w.title), '') AS tags
             FROM watch_events w
             LEFT JOIN anime_status s ON s.title = w.title
             WHERE w.detected_at = (SELECT MAX(w3.detected_at) FROM watch_events w3 WHERE w3.title = w.title)
               AND COALESCE(s.status, ?1) NOT IN (?2, ?3)
             GROUP BY w.title
             ORDER BY w.detected_at DESC",
        )?;
        let mut entries: Vec<AnimeListEntry> = local_stmt
            .query_map(params![STATUS_WATCHING, STATUS_IGNORED, STATUS_PENDING], |row| {
                let tags_raw: String = row.get(6)?;
                Ok(AnimeListEntry {
                    title: row.get(0)?,
                    last_episode: row.get(1)?,
                    last_progress_percent: row.get(2)?,
                    last_watched_at: Some(row.get::<_, i64>(3)?),
                    episodes_watched: row.get(4)?,
                    episodes_total: None,
                    status: row.get(5)?,
                    tags: if tags_raw.is_empty() {
                        Vec::new()
                    } else {
                        tags_raw.split(',').map(|s| s.to_string()).collect()
                    },
                    anilist_score: None,
                    format: None,
                    season_label: None,
                    cover_image: None,
                    anilist_matched: false,
                    mal_matched: false,
                    mal_score: None,
                    kitsu_matched: false,
                    kitsu_score: None,
                })
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        drop(local_stmt);

        let mut anilist_stmt = conn.prepare(
            "SELECT title, episodes, format, season, season_year, score, progress, status, cover_image, anilist_id FROM anilist_media_list",
        )?;
        struct RawAnilistRow {
            title: String,
            episodes: Option<i64>,
            format: Option<String>,
            season: Option<String>,
            season_year: Option<i64>,
            score: Option<f64>,
            progress: i64,
            status: String,
            cover_image: Option<String>,
            anilist_id: i64,
        }
        let anilist_rows: Vec<RawAnilistRow> = anilist_stmt
            .query_map([], |row| {
                Ok(RawAnilistRow {
                    title: row.get(0)?,
                    episodes: row.get(1)?,
                    format: row.get(2)?,
                    season: row.get(3)?,
                    season_year: row.get(4)?,
                    score: row.get(5)?,
                    progress: row.get(6)?,
                    status: row.get(7)?,
                    cover_image: row.get(8)?,
                    anilist_id: row.get(9)?,
                })
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        drop(anilist_stmt);

        let mut status_stmt = conn.prepare("SELECT title, status FROM anime_status")?;
        let status_map: HashMap<String, String> = status_stmt
            .query_map([], |row| Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?)))?
            .collect::<rusqlite::Result<Vec<_>>>()?
            .into_iter()
            .collect();
        drop(status_stmt);

        let mut tags_stmt = conn.prepare("SELECT title, tag FROM anime_tags")?;
        let mut tags_map: HashMap<String, Vec<String>> = HashMap::new();
        for row in tags_stmt.query_map([], |row| Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?)))? {
            let (title, tag) = row?;
            tags_map.entry(title).or_default().push(tag);
        }
        drop(tags_stmt);

        let mut local_by_norm: HashMap<String, usize> = HashMap::new();
        for (i, entry) in entries.iter().enumerate() {
            local_by_norm.insert(normalize_title(&entry.title), i);
        }

        // Tracks each matched entry's AniList id, so MAL matching can also be
        // resolved via the Fribb id map below — title strings alone are
        // unreliable across sites (MAL's API returns a title in whatever
        // language the viewer's account is set to display, which often isn't
        // the English title AniList and local scraping use).
        let mut entry_anilist_id: HashMap<usize, i64> = HashMap::new();

        for a in &anilist_rows {
            let norm = normalize_title(&a.title);
            let season_label = format_season_label(&a.season, a.season_year);
            if let Some(&idx) = local_by_norm.get(&norm) {
                let entry = &mut entries[idx];
                entry.episodes_watched = a.progress;
                entry.episodes_total = a.episodes;
                entry.anilist_score = a.score.filter(|s| *s > 0.0);
                entry.format = a.format.clone();
                entry.season_label = season_label;
                entry.cover_image = a.cover_image.clone();
                entry.anilist_matched = true;
                entry_anilist_id.insert(idx, a.anilist_id);
            } else {
                let status = status_map
                    .get(&a.title)
                    .cloned()
                    .unwrap_or_else(|| map_anilist_status(&a.status).to_string());
                if status == STATUS_IGNORED {
                    continue;
                }
                entries.push(AnimeListEntry {
                    title: a.title.clone(),
                    last_episode: None,
                    last_progress_percent: 0,
                    last_watched_at: None,
                    episodes_watched: a.progress,
                    episodes_total: a.episodes,
                    status,
                    tags: tags_map.get(&a.title).cloned().unwrap_or_default(),
                    anilist_score: a.score.filter(|s| *s > 0.0),
                    format: a.format.clone(),
                    season_label,
                    cover_image: a.cover_image.clone(),
                    anilist_matched: true,
                    mal_matched: false,
                    mal_score: None,
                    kitsu_matched: false,
                    kitsu_score: None,
                });
                let idx = entries.len() - 1;
                local_by_norm.insert(norm, idx);
                entry_anilist_id.insert(idx, a.anilist_id);
            }
        }

        let mut mal_stmt = conn.prepare(
            "SELECT title, episodes, format, season, season_year, score, progress, status, cover_image, mal_id FROM mal_media_list",
        )?;
        struct RawMalRow {
            title: String,
            episodes: Option<i64>,
            format: Option<String>,
            season: Option<String>,
            season_year: Option<i64>,
            score: Option<f64>,
            progress: i64,
            status: String,
            cover_image: Option<String>,
            mal_id: i64,
        }
        let mal_rows: Vec<RawMalRow> = mal_stmt
            .query_map([], |row| {
                Ok(RawMalRow {
                    title: row.get(0)?,
                    episodes: row.get(1)?,
                    format: row.get(2)?,
                    season: row.get(3)?,
                    season_year: row.get(4)?,
                    score: row.get(5)?,
                    progress: row.get(6)?,
                    status: row.get(7)?,
                    cover_image: row.get(8)?,
                    mal_id: row.get(9)?,
                })
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        drop(mal_stmt);

        // Cross-reference via the Fribb id map first: an AniList-matched entry
        // whose AniList id maps to a MAL id present in the user's synced MAL
        // list is a genuine match even if the two sites' titles don't line up
        // as strings. Consumed MAL rows are skipped in the title-based pass
        // below so they aren't also pushed as a duplicate unmatched entry.
        let mut anilist_to_mal: HashMap<i64, i64> = HashMap::new();
        {
            let mut map_stmt = conn.prepare(
                "SELECT anilist_id, mal_id FROM id_mappings WHERE anilist_id IS NOT NULL AND mal_id IS NOT NULL",
            )?;
            let mut rows = map_stmt.query([])?;
            while let Some(row) = rows.next()? {
                let anilist_id: i64 = row.get(0)?;
                let mal_id: i64 = row.get(1)?;
                anilist_to_mal.insert(anilist_id, mal_id);
            }
        }

        let mal_row_by_id: HashMap<i64, usize> = mal_rows
            .iter()
            .enumerate()
            .map(|(i, m)| (m.mal_id, i))
            .collect();

        // Tracks each matched entry's MAL id, so Kitsu matching below can also
        // cross-reference via the Fribb id map (same rationale as
        // entry_anilist_id above).
        let mut entry_mal_id: HashMap<usize, i64> = HashMap::new();

        let mut consumed_mal_ids: HashSet<i64> = HashSet::new();
        for (&idx, anilist_id) in &entry_anilist_id {
            let Some(&mal_id) = anilist_to_mal.get(anilist_id) else {
                continue;
            };
            let Some(&mal_row_idx) = mal_row_by_id.get(&mal_id) else {
                continue;
            };
            let m = &mal_rows[mal_row_idx];
            let entry = &mut entries[idx];
            entry.mal_matched = true;
            entry.mal_score = m.score.filter(|s| *s > 0.0);
            entry_mal_id.insert(idx, mal_id);
            consumed_mal_ids.insert(mal_id);
        }

        for m in &mal_rows {
            if consumed_mal_ids.contains(&m.mal_id) {
                continue;
            }
            let norm = normalize_title(&m.title);
            let season_label = format_season_label(&m.season, m.season_year);
            if let Some(&idx) = local_by_norm.get(&norm) {
                let entry = &mut entries[idx];
                entry.mal_matched = true;
                entry.mal_score = m.score.filter(|s| *s > 0.0);
                if !entry.anilist_matched {
                    entry.episodes_watched = m.progress;
                    entry.episodes_total = m.episodes;
                    entry.format = m.format.clone();
                    entry.season_label = season_label;
                    entry.cover_image = m.cover_image.clone();
                }
                entry_mal_id.insert(idx, m.mal_id);
            } else {
                let status = status_map
                    .get(&m.title)
                    .cloned()
                    .unwrap_or_else(|| map_mal_status(&m.status).to_string());
                if status == STATUS_IGNORED {
                    continue;
                }
                entries.push(AnimeListEntry {
                    title: m.title.clone(),
                    last_episode: None,
                    last_progress_percent: 0,
                    last_watched_at: None,
                    episodes_watched: m.progress,
                    episodes_total: m.episodes,
                    status,
                    tags: tags_map.get(&m.title).cloned().unwrap_or_default(),
                    anilist_score: None,
                    format: m.format.clone(),
                    season_label,
                    cover_image: m.cover_image.clone(),
                    anilist_matched: false,
                    mal_matched: true,
                    mal_score: m.score.filter(|s| *s > 0.0),
                    kitsu_matched: false,
                    kitsu_score: None,
                });
                let idx = entries.len() - 1;
                local_by_norm.insert(norm, idx);
                entry_mal_id.insert(idx, m.mal_id);
            }
        }

        let mut kitsu_stmt = conn.prepare(
            "SELECT title, episodes, format, season_year, score, progress, status, cover_image, kitsu_id, entry_id FROM kitsu_media_list",
        )?;
        struct RawKitsuRow {
            title: String,
            episodes: Option<i64>,
            format: Option<String>,
            season_year: Option<i64>,
            score: Option<f64>,
            progress: i64,
            status: String,
            cover_image: Option<String>,
            kitsu_id: i64,
        }
        let kitsu_rows: Vec<RawKitsuRow> = kitsu_stmt
            .query_map([], |row| {
                Ok(RawKitsuRow {
                    title: row.get(0)?,
                    episodes: row.get(1)?,
                    format: row.get(2)?,
                    season_year: row.get(3)?,
                    score: row.get(4)?,
                    progress: row.get(5)?,
                    status: row.get(6)?,
                    cover_image: row.get(7)?,
                    kitsu_id: row.get(8)?,
                })
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        drop(kitsu_stmt);

        // Same Fribb cross-reference trick as MAL above, but keyed off either
        // an AniList or a MAL id already resolved for the entry — whichever
        // sync ran and matched it first.
        let mut anilist_to_kitsu: HashMap<i64, i64> = HashMap::new();
        let mut mal_to_kitsu: HashMap<i64, i64> = HashMap::new();
        {
            let mut map_stmt = conn.prepare(
                "SELECT anilist_id, mal_id, kitsu_id FROM id_mappings WHERE kitsu_id IS NOT NULL",
            )?;
            let mut rows = map_stmt.query([])?;
            while let Some(row) = rows.next()? {
                let anilist_id: Option<i64> = row.get(0)?;
                let mal_id: Option<i64> = row.get(1)?;
                let kitsu_id: i64 = row.get(2)?;
                if let Some(anilist_id) = anilist_id {
                    anilist_to_kitsu.insert(anilist_id, kitsu_id);
                }
                if let Some(mal_id) = mal_id {
                    mal_to_kitsu.insert(mal_id, kitsu_id);
                }
            }
        }

        let kitsu_row_by_id: HashMap<i64, usize> = kitsu_rows
            .iter()
            .enumerate()
            .map(|(i, k)| (k.kitsu_id, i))
            .collect();

        let mut consumed_kitsu_ids: HashSet<i64> = HashSet::new();
        let match_kitsu = |idx: usize, kitsu_id: i64, entries: &mut Vec<AnimeListEntry>, consumed: &mut HashSet<i64>| {
            if consumed.contains(&kitsu_id) {
                return;
            }
            let Some(&kitsu_row_idx) = kitsu_row_by_id.get(&kitsu_id) else {
                return;
            };
            let k = &kitsu_rows[kitsu_row_idx];
            let entry = &mut entries[idx];
            entry.kitsu_matched = true;
            entry.kitsu_score = k.score.filter(|s| *s > 0.0);
            consumed.insert(kitsu_id);
        };
        for (&idx, anilist_id) in &entry_anilist_id {
            if let Some(&kitsu_id) = anilist_to_kitsu.get(anilist_id) {
                match_kitsu(idx, kitsu_id, &mut entries, &mut consumed_kitsu_ids);
            }
        }
        for (&idx, mal_id) in &entry_mal_id {
            if let Some(&kitsu_id) = mal_to_kitsu.get(mal_id) {
                match_kitsu(idx, kitsu_id, &mut entries, &mut consumed_kitsu_ids);
            }
        }

        for k in &kitsu_rows {
            if consumed_kitsu_ids.contains(&k.kitsu_id) {
                continue;
            }
            let norm = normalize_title(&k.title);
            let season_label = format_season_label(&None, k.season_year);
            if let Some(&idx) = local_by_norm.get(&norm) {
                let entry = &mut entries[idx];
                entry.kitsu_matched = true;
                entry.kitsu_score = k.score.filter(|s| *s > 0.0);
                if !entry.anilist_matched && !entry.mal_matched {
                    entry.episodes_watched = k.progress;
                    entry.episodes_total = k.episodes;
                    entry.format = k.format.clone();
                    entry.season_label = season_label;
                    entry.cover_image = k.cover_image.clone();
                }
            } else {
                let status = status_map
                    .get(&k.title)
                    .cloned()
                    .unwrap_or_else(|| map_kitsu_status(&k.status).to_string());
                if status == STATUS_IGNORED {
                    continue;
                }
                entries.push(AnimeListEntry {
                    title: k.title.clone(),
                    last_episode: None,
                    last_progress_percent: 0,
                    last_watched_at: None,
                    episodes_watched: k.progress,
                    episodes_total: k.episodes,
                    status,
                    tags: tags_map.get(&k.title).cloned().unwrap_or_default(),
                    anilist_score: None,
                    format: k.format.clone(),
                    season_label,
                    cover_image: k.cover_image.clone(),
                    anilist_matched: false,
                    mal_matched: false,
                    mal_score: None,
                    kitsu_matched: true,
                    kitsu_score: k.score.filter(|s| *s > 0.0),
                });
                local_by_norm.insert(norm, entries.len() - 1);
            }
        }

        entries.sort_by(|a, b| match (a.last_watched_at, b.last_watched_at) {
            (Some(x), Some(y)) => y.cmp(&x),
            (Some(_), None) => std::cmp::Ordering::Less,
            (None, Some(_)) => std::cmp::Ordering::Greater,
            (None, None) => a.title.cmp(&b.title),
        });

        Ok(entries)
    }

    /// Finds titles where local/AniList/MAL/Kitsu don't all agree on status
    /// and/or progress. Mirrors get_anime_list's merge passes (local title
    /// index, AniList by title, MAL by title with Fribb id_mappings
    /// cross-reference, Kitsu by title with cross-reference) but keeps each
    /// source's own status/progress instead of collapsing them into one.
    pub fn get_sync_conflicts(&self) -> rusqlite::Result<Vec<SyncConflictEntry>> {
        let conn = self.conn.lock().expect("db mutex poisoned");

        struct Row {
            title: String,
            cover_image: Option<String>,
            format: Option<String>,
            local: Option<SiteEntry>,
            anilist: Option<SiteEntry>,
            mal: Option<SiteEntry>,
            kitsu: Option<SiteEntry>,
        }

        let mut rows: Vec<Row> = Vec::new();
        let mut by_norm: HashMap<String, usize> = HashMap::new();

        // Local pass: every title with a real (non-ignored, non-pending) status.
        // watch_events without an anime_status row shouldn't exist in practice —
        // every scrape triggers ensure_anime_status first — so this table alone
        // is a complete picture of local's opinion.
        let mut local_stmt = conn.prepare(
            "SELECT s.title, s.status,
                    COALESCE(s.progress_override, (SELECT COUNT(DISTINCT w.episode) FROM watch_events w WHERE w.title = s.title)) AS progress
             FROM anime_status s
             WHERE s.status NOT IN (?1, ?2)",
        )?;
        for row in local_stmt.query_map(params![STATUS_IGNORED, STATUS_PENDING], |r| {
            Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?, r.get::<_, i64>(2)?))
        })? {
            let (title, status, progress) = row?;
            let norm = normalize_title(&title);
            by_norm.insert(norm, rows.len());
            rows.push(Row {
                title,
                cover_image: None,
                format: None,
                local: Some(SiteEntry { status, progress, episodes_total: None }),
                anilist: None,
                mal: None,
                kitsu: None,
            });
        }
        drop(local_stmt);

        let mut anilist_stmt = conn.prepare(
            "SELECT title, cover_image, format, episodes, progress, status, anilist_id FROM anilist_media_list",
        )?;
        struct RawAnilist {
            title: String,
            cover_image: Option<String>,
            format: Option<String>,
            episodes: Option<i64>,
            progress: i64,
            status: String,
            anilist_id: i64,
        }
        let anilist_rows: Vec<RawAnilist> = anilist_stmt
            .query_map([], |row| {
                Ok(RawAnilist {
                    title: row.get(0)?,
                    cover_image: row.get(1)?,
                    format: row.get(2)?,
                    episodes: row.get(3)?,
                    progress: row.get(4)?,
                    status: row.get(5)?,
                    anilist_id: row.get(6)?,
                })
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        drop(anilist_stmt);

        let mut entry_anilist_id: HashMap<usize, i64> = HashMap::new();
        for a in &anilist_rows {
            let norm = normalize_title(&a.title);
            let site_entry = Some(SiteEntry {
                status: map_anilist_status(&a.status).to_string(),
                progress: a.progress,
                episodes_total: a.episodes,
            });
            let idx = if let Some(&idx) = by_norm.get(&norm) {
                let row = &mut rows[idx];
                row.anilist = site_entry;
                row.cover_image = row.cover_image.take().or_else(|| a.cover_image.clone());
                row.format = row.format.take().or_else(|| a.format.clone());
                idx
            } else {
                rows.push(Row {
                    title: a.title.clone(),
                    cover_image: a.cover_image.clone(),
                    format: a.format.clone(),
                    local: None,
                    anilist: site_entry,
                    mal: None,
                    kitsu: None,
                });
                let idx = rows.len() - 1;
                by_norm.insert(norm, idx);
                idx
            };
            entry_anilist_id.insert(idx, a.anilist_id);
        }

        let mut mal_stmt = conn.prepare(
            "SELECT title, cover_image, format, episodes, progress, status, mal_id FROM mal_media_list",
        )?;
        struct RawMal {
            title: String,
            cover_image: Option<String>,
            format: Option<String>,
            episodes: Option<i64>,
            progress: i64,
            status: String,
            mal_id: i64,
        }
        let mal_rows: Vec<RawMal> = mal_stmt
            .query_map([], |row| {
                Ok(RawMal {
                    title: row.get(0)?,
                    cover_image: row.get(1)?,
                    format: row.get(2)?,
                    episodes: row.get(3)?,
                    progress: row.get(4)?,
                    status: row.get(5)?,
                    mal_id: row.get(6)?,
                })
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        drop(mal_stmt);

        let mut anilist_to_mal: HashMap<i64, i64> = HashMap::new();
        {
            let mut map_stmt = conn.prepare(
                "SELECT anilist_id, mal_id FROM id_mappings WHERE anilist_id IS NOT NULL AND mal_id IS NOT NULL",
            )?;
            let mut id_rows = map_stmt.query([])?;
            while let Some(row) = id_rows.next()? {
                anilist_to_mal.insert(row.get(0)?, row.get(1)?);
            }
        }
        let mal_row_by_id: HashMap<i64, usize> =
            mal_rows.iter().enumerate().map(|(i, m)| (m.mal_id, i)).collect();

        let mut entry_mal_id: HashMap<usize, i64> = HashMap::new();
        let mut consumed_mal_ids: HashSet<i64> = HashSet::new();
        for (&idx, anilist_id) in &entry_anilist_id {
            let Some(&mal_id) = anilist_to_mal.get(anilist_id) else { continue };
            let Some(&mal_row_idx) = mal_row_by_id.get(&mal_id) else { continue };
            let m = &mal_rows[mal_row_idx];
            let row = &mut rows[idx];
            row.mal = Some(SiteEntry {
                status: map_mal_status(&m.status).to_string(),
                progress: m.progress,
                episodes_total: m.episodes,
            });
            entry_mal_id.insert(idx, mal_id);
            consumed_mal_ids.insert(mal_id);
        }
        for m in &mal_rows {
            if consumed_mal_ids.contains(&m.mal_id) {
                continue;
            }
            let norm = normalize_title(&m.title);
            let site_entry = Some(SiteEntry {
                status: map_mal_status(&m.status).to_string(),
                progress: m.progress,
                episodes_total: m.episodes,
            });
            let idx = if let Some(&idx) = by_norm.get(&norm) {
                let row = &mut rows[idx];
                row.mal = site_entry;
                row.cover_image = row.cover_image.take().or_else(|| m.cover_image.clone());
                row.format = row.format.take().or_else(|| m.format.clone());
                idx
            } else {
                rows.push(Row {
                    title: m.title.clone(),
                    cover_image: m.cover_image.clone(),
                    format: m.format.clone(),
                    local: None,
                    anilist: None,
                    mal: site_entry,
                    kitsu: None,
                });
                let idx = rows.len() - 1;
                by_norm.insert(norm, idx);
                idx
            };
            entry_mal_id.insert(idx, m.mal_id);
        }

        let mut kitsu_stmt = conn.prepare(
            "SELECT title, cover_image, format, episodes, progress, status, kitsu_id FROM kitsu_media_list",
        )?;
        struct RawKitsu {
            title: String,
            cover_image: Option<String>,
            format: Option<String>,
            episodes: Option<i64>,
            progress: i64,
            status: String,
            kitsu_id: i64,
        }
        let kitsu_rows: Vec<RawKitsu> = kitsu_stmt
            .query_map([], |row| {
                Ok(RawKitsu {
                    title: row.get(0)?,
                    cover_image: row.get(1)?,
                    format: row.get(2)?,
                    episodes: row.get(3)?,
                    progress: row.get(4)?,
                    status: row.get(5)?,
                    kitsu_id: row.get(6)?,
                })
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        drop(kitsu_stmt);

        let mut anilist_to_kitsu: HashMap<i64, i64> = HashMap::new();
        let mut mal_to_kitsu: HashMap<i64, i64> = HashMap::new();
        {
            let mut map_stmt =
                conn.prepare("SELECT anilist_id, mal_id, kitsu_id FROM id_mappings WHERE kitsu_id IS NOT NULL")?;
            let mut id_rows = map_stmt.query([])?;
            while let Some(row) = id_rows.next()? {
                let anilist_id: Option<i64> = row.get(0)?;
                let mal_id: Option<i64> = row.get(1)?;
                let kitsu_id: i64 = row.get(2)?;
                if let Some(anilist_id) = anilist_id {
                    anilist_to_kitsu.insert(anilist_id, kitsu_id);
                }
                if let Some(mal_id) = mal_id {
                    mal_to_kitsu.insert(mal_id, kitsu_id);
                }
            }
        }
        let kitsu_row_by_id: HashMap<i64, usize> =
            kitsu_rows.iter().enumerate().map(|(i, k)| (k.kitsu_id, i)).collect();

        let mut consumed_kitsu_ids: HashSet<i64> = HashSet::new();
        let match_kitsu = |idx: usize, kitsu_id: i64, rows: &mut Vec<Row>, consumed: &mut HashSet<i64>| {
            if consumed.contains(&kitsu_id) {
                return;
            }
            let Some(&kitsu_row_idx) = kitsu_row_by_id.get(&kitsu_id) else { return };
            let k = &kitsu_rows[kitsu_row_idx];
            let row = &mut rows[idx];
            row.kitsu = Some(SiteEntry {
                status: map_kitsu_status(&k.status).to_string(),
                progress: k.progress,
                episodes_total: k.episodes,
            });
            consumed.insert(kitsu_id);
        };
        for (&idx, anilist_id) in &entry_anilist_id {
            if let Some(&kitsu_id) = anilist_to_kitsu.get(anilist_id) {
                match_kitsu(idx, kitsu_id, &mut rows, &mut consumed_kitsu_ids);
            }
        }
        for (&idx, mal_id) in &entry_mal_id {
            if let Some(&kitsu_id) = mal_to_kitsu.get(mal_id) {
                match_kitsu(idx, kitsu_id, &mut rows, &mut consumed_kitsu_ids);
            }
        }
        for k in &kitsu_rows {
            if consumed_kitsu_ids.contains(&k.kitsu_id) {
                continue;
            }
            let norm = normalize_title(&k.title);
            let site_entry = Some(SiteEntry {
                status: map_kitsu_status(&k.status).to_string(),
                progress: k.progress,
                episodes_total: k.episodes,
            });
            if let Some(&idx) = by_norm.get(&norm) {
                let row = &mut rows[idx];
                row.kitsu = site_entry;
                row.cover_image = row.cover_image.take().or_else(|| k.cover_image.clone());
                row.format = row.format.take().or_else(|| k.format.clone());
            } else {
                rows.push(Row {
                    title: k.title.clone(),
                    cover_image: k.cover_image.clone(),
                    format: k.format.clone(),
                    local: None,
                    anilist: None,
                    mal: None,
                    kitsu: site_entry,
                });
                by_norm.insert(norm, rows.len() - 1);
            }
        }

        let conflicts = rows
            .into_iter()
            .filter_map(|row| {
                let present: Vec<&SiteEntry> = [&row.local, &row.anilist, &row.mal, &row.kitsu]
                    .into_iter()
                    .filter_map(|s| s.as_ref())
                    .collect();
                if present.len() < 2 {
                    return None;
                }
                let first = present[0];
                let mismatched = present
                    .iter()
                    .any(|s| s.status != first.status || s.progress != first.progress);
                if !mismatched {
                    return None;
                }
                Some(SyncConflictEntry {
                    title: row.title,
                    cover_image: row.cover_image,
                    format: row.format,
                    local: row.local,
                    anilist: row.anilist,
                    mal: row.mal,
                    kitsu: row.kitsu,
                })
            })
            .collect();

        Ok(conflicts)
    }

    /// Same rationale as get_anilist_snapshot_by_id, for the Kitsu snapshot,
    /// used only where the entry was already matched by title beforehand
    /// (see get_kitsu_snapshot_by_id's doc comment for why title alone isn't
    /// reliable in general).
    pub fn get_kitsu_snapshot(&self, title: &str) -> rusqlite::Result<Option<(String, i64)>> {
        let conn = self.conn.lock().expect("db mutex poisoned");
        conn.query_row(
            "SELECT status, progress FROM kitsu_media_list WHERE LOWER(TRIM(title)) = ?1",
            params![normalize_title(title)],
            |row| Ok((row.get::<_, String>(0)?, row.get::<_, i64>(1)?)),
        )
        .optional()
    }

    /// Same as get_anilist_snapshot, but keyed by AniList's own numeric id
    /// instead of title text. Needed for titles just added via Search: the
    /// title shown in our UI comes from whichever site's search hit seeded
    /// the merge, which frequently differs from another site's own title
    /// string for the same anime (romaji vs. English, alternate spellings),
    /// so a text match against a freshly-synced row can miss even though the
    /// write succeeded — matching by id sidesteps that entirely.
    pub fn get_anilist_snapshot_by_id(&self, anilist_id: i64) -> rusqlite::Result<Option<(String, i64)>> {
        let conn = self.conn.lock().expect("db mutex poisoned");
        conn.query_row(
            "SELECT status, progress FROM anilist_media_list WHERE anilist_id = ?1",
            params![anilist_id],
            |row| Ok((row.get::<_, String>(0)?, row.get::<_, i64>(1)?)),
        )
        .optional()
    }

    /// Same rationale as get_anilist_snapshot_by_id, for MAL.
    pub fn get_mal_snapshot_by_id(&self, mal_id: i64) -> rusqlite::Result<Option<(String, i64)>> {
        let conn = self.conn.lock().expect("db mutex poisoned");
        conn.query_row(
            "SELECT status, progress FROM mal_media_list WHERE mal_id = ?1",
            params![mal_id],
            |row| Ok((row.get::<_, String>(0)?, row.get::<_, i64>(1)?)),
        )
        .optional()
    }

    /// Same rationale as get_anilist_snapshot_by_id, for Kitsu. `kitsu_id`
    /// here is the anime's media id (the primary key of kitsu_media_list),
    /// not the library entry id.
    pub fn get_kitsu_snapshot_by_id(&self, kitsu_id: i64) -> rusqlite::Result<Option<(String, i64)>> {
        let conn = self.conn.lock().expect("db mutex poisoned");
        conn.query_row(
            "SELECT status, progress FROM kitsu_media_list WHERE kitsu_id = ?1",
            params![kitsu_id],
            |row| Ok((row.get::<_, String>(0)?, row.get::<_, i64>(1)?)),
        )
        .optional()
    }

    /// Wipes and reloads the AniList list snapshot — same full-replace rationale
    /// as `replace_id_mappings`, since AniList doesn't give us a cheap diff.
    pub fn replace_anilist_media_list(&self, rows: &[AnilistMediaListRow], now: i64) -> rusqlite::Result<()> {
        let mut conn = self.conn.lock().expect("db mutex poisoned");
        let tx = conn.transaction()?;
        tx.execute("DELETE FROM anilist_media_list", [])?;
        {
            let mut stmt = tx.prepare(
                "INSERT INTO anilist_media_list
                    (anilist_id, title, cover_image, episodes, format, season, season_year, score, progress, status, synced_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11)",
            )?;
            for row in rows {
                stmt.execute(params![
                    row.anilist_id,
                    row.title,
                    row.cover_image,
                    row.episodes,
                    row.format,
                    row.season,
                    row.season_year,
                    row.score,
                    row.progress,
                    row.status,
                    now,
                ])?;
            }
        }
        tx.commit()
    }

    /// Wipes and reloads the MyAnimeList list snapshot — mirrors
    /// `replace_anilist_media_list` exactly, same full-replace rationale.
    pub fn replace_mal_media_list(&self, rows: &[MalMediaListRow], now: i64) -> rusqlite::Result<()> {
        let mut conn = self.conn.lock().expect("db mutex poisoned");
        let tx = conn.transaction()?;
        tx.execute("DELETE FROM mal_media_list", [])?;
        {
            let mut stmt = tx.prepare(
                "INSERT INTO mal_media_list
                    (mal_id, title, cover_image, episodes, format, season, season_year, score, progress, status, synced_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11)",
            )?;
            for row in rows {
                stmt.execute(params![
                    row.mal_id,
                    row.title,
                    row.cover_image,
                    row.episodes,
                    row.format,
                    row.season,
                    row.season_year,
                    row.score,
                    row.progress,
                    row.status,
                    now,
                ])?;
            }
        }
        tx.commit()
    }

    /// Looks up the MAL media id for a title (same normalized exact-match
    /// rule used elsewhere), so a local status change can be pushed upstream.
    pub fn find_mal_id_by_title(&self, title: &str) -> rusqlite::Result<Option<i64>> {
        let conn = self.conn.lock().expect("db mutex poisoned");
        conn.query_row(
            "SELECT mal_id FROM mal_media_list WHERE LOWER(TRIM(title)) = ?1",
            params![normalize_title(title)],
            |row| row.get(0),
        )
        .optional()
    }

    /// Wipes and reloads the Kitsu library snapshot — mirrors
    /// `replace_mal_media_list` exactly, same full-replace rationale.
    pub fn replace_kitsu_media_list(&self, rows: &[KitsuMediaListRow], now: i64) -> rusqlite::Result<()> {
        let mut conn = self.conn.lock().expect("db mutex poisoned");
        let tx = conn.transaction()?;
        tx.execute("DELETE FROM kitsu_media_list", [])?;
        {
            let mut stmt = tx.prepare(
                "INSERT INTO kitsu_media_list
                    (kitsu_id, entry_id, title, cover_image, episodes, format, season_year, score, progress, status, synced_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11)",
            )?;
            for row in rows {
                stmt.execute(params![
                    row.kitsu_id,
                    row.entry_id,
                    row.title,
                    row.cover_image,
                    row.episodes,
                    row.format,
                    row.season_year,
                    row.score,
                    row.progress,
                    row.status,
                    now,
                ])?;
            }
        }
        tx.commit()
    }

    /// Looks up the Kitsu library-entry id for a title (same normalized
    /// exact-match rule used elsewhere), so a local status change can be
    /// pushed upstream. This app only ever PATCHes an entry that already
    /// exists in the user's Kitsu library from a prior sync — it never
    /// creates new ones, so titles absent from the last sync are skipped.
    pub fn find_kitsu_entry_by_title(&self, title: &str) -> rusqlite::Result<Option<i64>> {
        let conn = self.conn.lock().expect("db mutex poisoned");
        conn.query_row(
            "SELECT entry_id FROM kitsu_media_list WHERE LOWER(TRIM(title)) = ?1",
            params![normalize_title(title)],
            |row| row.get(0),
        )
        .optional()
    }

    /// Creates a `pending` status row for a title the first time it's seen —
    /// held out of every tab until the user confirms it via the toast (which
    /// calls set_anime_status to resolve it to `watching` or `ignored`).
    /// Returns true if this call actually created it (vs. already existing),
    /// which the caller uses to decide whether to fire the confirmation toast.
    pub fn ensure_anime_status(&self, title: &str, now: i64) -> rusqlite::Result<bool> {
        let conn = self.conn.lock().expect("db mutex poisoned");
        let changed = conn.execute(
            "INSERT INTO anime_status (title, status, created_at, updated_at)
             VALUES (?1, ?2, ?3, ?3)
             ON CONFLICT(title) DO NOTHING",
            params![title, STATUS_PENDING, now],
        )?;
        Ok(changed > 0)
    }

    /// Best-effort lookup of a synced AniList entry matching this title
    /// (same normalized exact-match rule used elsewhere), for enriching the
    /// new-title confirmation toast with a cover/format/season if available.
    pub fn find_anilist_media_by_title(&self, title: &str) -> rusqlite::Result<Option<AnilistTitleMatch>> {
        let conn = self.conn.lock().expect("db mutex poisoned");
        conn.query_row(
            "SELECT cover_image, format, episodes, season, season_year
             FROM anilist_media_list WHERE LOWER(TRIM(title)) = ?1",
            params![normalize_title(title)],
            |row| {
                let season: Option<String> = row.get(3)?;
                let season_year: Option<i64> = row.get(4)?;
                Ok(AnilistTitleMatch {
                    cover_image: row.get(0)?,
                    format: row.get(1)?,
                    episodes: row.get(2)?,
                    season_label: format_season_label(&season, season_year),
                })
            },
        )
        .optional()
    }

    /// Looks up the AniList media id for a title (same normalized exact-match
    /// rule used elsewhere), so a local status change can be pushed upstream.
    pub fn find_anilist_id_by_title(&self, title: &str) -> rusqlite::Result<Option<i64>> {
        let conn = self.conn.lock().expect("db mutex poisoned");
        conn.query_row(
            "SELECT anilist_id FROM anilist_media_list WHERE LOWER(TRIM(title)) = ?1",
            params![normalize_title(title)],
            |row| row.get(0),
        )
        .optional()
    }

    /// A site's own cached episode-count total for a title, used by
    /// `resolve_sync_conflict` to push "completed" as progress == that site's
    /// total rather than blindly copying another site's progress number —
    /// sites can disagree on how many episodes a show has.
    pub fn find_anilist_episodes_total(&self, title: &str) -> rusqlite::Result<Option<i64>> {
        let conn = self.conn.lock().expect("db mutex poisoned");
        conn.query_row(
            "SELECT episodes FROM anilist_media_list WHERE LOWER(TRIM(title)) = ?1",
            params![normalize_title(title)],
            |row| row.get(0),
        )
        .optional()
        .map(|v: Option<Option<i64>>| v.flatten())
    }

    pub fn find_mal_episodes_total(&self, title: &str) -> rusqlite::Result<Option<i64>> {
        let conn = self.conn.lock().expect("db mutex poisoned");
        conn.query_row(
            "SELECT episodes FROM mal_media_list WHERE LOWER(TRIM(title)) = ?1",
            params![normalize_title(title)],
            |row| row.get(0),
        )
        .optional()
        .map(|v: Option<Option<i64>>| v.flatten())
    }

    pub fn find_kitsu_episodes_total(&self, title: &str) -> rusqlite::Result<Option<i64>> {
        let conn = self.conn.lock().expect("db mutex poisoned");
        conn.query_row(
            "SELECT episodes FROM kitsu_media_list WHERE LOWER(TRIM(title)) = ?1",
            params![normalize_title(title)],
            |row| row.get(0),
        )
        .optional()
        .map(|v: Option<Option<i64>>| v.flatten())
    }

    /// Single-row id_mappings cross-reference lookups (Fribb dataset), used
    /// both by the Search results merge and by `save_anime_details` to
    /// resolve one site's id from another site's id when the caller only
    /// knows one of them.
    pub fn find_mal_id_by_anilist_id(&self, anilist_id: i64) -> rusqlite::Result<Option<i64>> {
        let conn = self.conn.lock().expect("db mutex poisoned");
        conn.query_row(
            "SELECT mal_id FROM id_mappings WHERE anilist_id = ?1 AND mal_id IS NOT NULL",
            params![anilist_id],
            |row| row.get(0),
        )
        .optional()
    }

    pub fn find_kitsu_id_by_anilist_id(&self, anilist_id: i64) -> rusqlite::Result<Option<i64>> {
        let conn = self.conn.lock().expect("db mutex poisoned");
        conn.query_row(
            "SELECT kitsu_id FROM id_mappings WHERE anilist_id = ?1 AND kitsu_id IS NOT NULL",
            params![anilist_id],
            |row| row.get(0),
        )
        .optional()
    }

    pub fn find_kitsu_id_by_mal_id(&self, mal_id: i64) -> rusqlite::Result<Option<i64>> {
        let conn = self.conn.lock().expect("db mutex poisoned");
        conn.query_row(
            "SELECT kitsu_id FROM id_mappings WHERE mal_id = ?1 AND kitsu_id IS NOT NULL",
            params![mal_id],
            |row| row.get(0),
        )
        .optional()
    }

    pub fn find_anilist_id_by_mal_id(&self, mal_id: i64) -> rusqlite::Result<Option<i64>> {
        let conn = self.conn.lock().expect("db mutex poisoned");
        conn.query_row(
            "SELECT anilist_id FROM id_mappings WHERE mal_id = ?1 AND anilist_id IS NOT NULL",
            params![mal_id],
            |row| row.get(0),
        )
        .optional()
    }

    pub fn find_anilist_id_by_kitsu_id(&self, kitsu_id: i64) -> rusqlite::Result<Option<i64>> {
        let conn = self.conn.lock().expect("db mutex poisoned");
        conn.query_row(
            "SELECT anilist_id FROM id_mappings WHERE kitsu_id = ?1 AND anilist_id IS NOT NULL",
            params![kitsu_id],
            |row| row.get(0),
        )
        .optional()
    }

    pub fn find_mal_id_by_kitsu_id(&self, kitsu_id: i64) -> rusqlite::Result<Option<i64>> {
        let conn = self.conn.lock().expect("db mutex poisoned");
        conn.query_row(
            "SELECT mal_id FROM id_mappings WHERE kitsu_id = ?1 AND mal_id IS NOT NULL",
            params![kitsu_id],
            |row| row.get(0),
        )
        .optional()
    }

    pub fn set_anime_status(&self, title: &str, status: &str, now: i64) -> rusqlite::Result<()> {
        let conn = self.conn.lock().expect("db mutex poisoned");
        conn.execute(
            "INSERT INTO anime_status (title, status, created_at, updated_at)
             VALUES (?1, ?2, ?3, ?3)
             ON CONFLICT(title) DO UPDATE SET status = excluded.status, updated_at = excluded.updated_at",
            params![title, status, now],
        )?;
        Ok(())
    }

    /// Same as `set_anime_status`, but also pins local's progress to an
    /// explicit value instead of leaving it derived from watch_events — used
    /// by `resolve_sync_conflict` so picking a site's progress during a Sync
    /// Issues resolution actually corrects local too, rather than leaving it
    /// at whatever watch_events happens to count (often 0, since local may
    /// have never seen a watch event for a title added directly on a site).
    pub fn set_anime_status_with_progress(
        &self,
        title: &str,
        status: &str,
        progress: i64,
        now: i64,
    ) -> rusqlite::Result<()> {
        let conn = self.conn.lock().expect("db mutex poisoned");
        conn.execute(
            "INSERT INTO anime_status (title, status, progress_override, created_at, updated_at)
             VALUES (?1, ?2, ?3, ?4, ?4)
             ON CONFLICT(title) DO UPDATE SET
                 status = excluded.status,
                 progress_override = excluded.progress_override,
                 updated_at = excluded.updated_at",
            params![title, status, progress, now],
        )?;
        Ok(())
    }

    /// Full upsert from the Search/Edit dialog — sets every editable detail
    /// field at once, including pinning local progress the same way
    /// `set_anime_status_with_progress` does (so an edit that lowers/raises
    /// progress isn't silently overwritten by watch_events' own count).
    #[allow(clippy::too_many_arguments)]
    pub fn set_anime_details(
        &self,
        title: &str,
        status: &str,
        progress: i64,
        is_rewatching: bool,
        rewatch_count: i64,
        score: Option<f64>,
        notes: &str,
        started_at: Option<&str>,
        completed_at: Option<&str>,
        now: i64,
    ) -> rusqlite::Result<()> {
        let conn = self.conn.lock().expect("db mutex poisoned");
        conn.execute(
            "INSERT INTO anime_status
                (title, status, progress_override, is_rewatching, rewatch_count, score, notes, started_at, completed_at, created_at, updated_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?10)
             ON CONFLICT(title) DO UPDATE SET
                 status = excluded.status,
                 progress_override = excluded.progress_override,
                 is_rewatching = excluded.is_rewatching,
                 rewatch_count = excluded.rewatch_count,
                 score = excluded.score,
                 notes = excluded.notes,
                 started_at = excluded.started_at,
                 completed_at = excluded.completed_at,
                 updated_at = excluded.updated_at",
            params![
                title,
                status,
                progress,
                is_rewatching as i64,
                rewatch_count,
                score,
                notes,
                started_at,
                completed_at,
                now
            ],
        )?;
        Ok(())
    }

    /// Reads back the local detail row for prefilling the Edit dialog.
    /// `progress` is derived the same way `get_anime_list` computes it
    /// (progress_override if set, else the watch_events count) so the dialog
    /// shows exactly what the rest of the app already displays as "local".
    pub fn get_anime_details(&self, title: &str) -> rusqlite::Result<Option<AnimeDetails>> {
        let conn = self.conn.lock().expect("db mutex poisoned");
        conn.query_row(
            "SELECT
                s.status,
                COALESCE(s.progress_override, (SELECT COUNT(DISTINCT w.episode) FROM watch_events w WHERE w.title = s.title)),
                s.is_rewatching,
                s.rewatch_count,
                s.score,
                s.notes,
                s.started_at,
                s.completed_at
             FROM anime_status s
             WHERE s.title = ?1",
            params![title],
            |row| {
                Ok(AnimeDetails {
                    title: title.to_string(),
                    status: row.get(0)?,
                    progress: row.get(1)?,
                    is_rewatching: row.get::<_, i64>(2)? != 0,
                    rewatch_count: row.get(3)?,
                    score: row.get(4)?,
                    notes: row.get(5)?,
                    started_at: row.get(6)?,
                    completed_at: row.get(7)?,
                })
            },
        )
        .optional()
    }

    pub fn add_anime_tag(&self, title: &str, tag: &str) -> rusqlite::Result<()> {
        let conn = self.conn.lock().expect("db mutex poisoned");
        conn.execute(
            "INSERT OR IGNORE INTO anime_tags (title, tag) VALUES (?1, ?2)",
            params![title, tag],
        )?;
        Ok(())
    }

    pub fn remove_anime_tag(&self, title: &str, tag: &str) -> rusqlite::Result<()> {
        let conn = self.conn.lock().expect("db mutex poisoned");
        conn.execute(
            "DELETE FROM anime_tags WHERE title = ?1 AND tag = ?2",
            params![title, tag],
        )?;
        Ok(())
    }

    pub fn create_tag(&self, name: &str) -> rusqlite::Result<()> {
        let conn = self.conn.lock().expect("db mutex poisoned");
        conn.execute("INSERT OR IGNORE INTO tags (name) VALUES (?1)", params![name])?;
        Ok(())
    }

    pub fn delete_tag(&self, name: &str) -> rusqlite::Result<()> {
        let mut conn = self.conn.lock().expect("db mutex poisoned");
        let tx = conn.transaction()?;
        tx.execute("DELETE FROM anime_tags WHERE tag = ?1", params![name])?;
        tx.execute("DELETE FROM tags WHERE name = ?1", params![name])?;
        tx.commit()
    }

    pub fn get_all_tags(&self) -> rusqlite::Result<Vec<String>> {
        let conn = self.conn.lock().expect("db mutex poisoned");
        let mut stmt = conn.prepare("SELECT name FROM tags ORDER BY name")?;
        let rows = stmt.query_map([], |row| row.get::<_, String>(0))?;
        rows.collect()
    }

    pub fn get_config(&self, key: &str) -> rusqlite::Result<Option<String>> {
        if SECRET_CONFIG_KEYS.contains(&key) {
            return self.get_secret_config(key);
        }
        let conn = self.conn.lock().expect("db mutex poisoned");
        conn.query_row(
            "SELECT value FROM app_config WHERE key = ?1",
            params![key],
            |row| row.get::<_, String>(0),
        )
        .optional()
    }

    pub fn set_config(&self, key: &str, value: &str) -> rusqlite::Result<()> {
        if SECRET_CONFIG_KEYS.contains(&key) {
            return self.set_secret_config(key, value);
        }
        let conn = self.conn.lock().expect("db mutex poisoned");
        conn.execute(
            "INSERT INTO app_config (key, value) VALUES (?1, ?2)
             ON CONFLICT(key) DO UPDATE SET value = excluded.value",
            params![key, value],
        )?;
        Ok(())
    }

    pub fn delete_config(&self, key: &str) -> rusqlite::Result<()> {
        if SECRET_CONFIG_KEYS.contains(&key) {
            return self.delete_secret_config(key);
        }
        let conn = self.conn.lock().expect("db mutex poisoned");
        conn.execute("DELETE FROM app_config WHERE key = ?1", params![key])?;
        Ok(())
    }

    /// Removes a plaintext row left over from before secrets moved to the OS
    /// keychain (or from a keychain-unavailable fallback write). Best-effort:
    /// errors are swallowed since this is just cleanup, never a source of truth.
    fn clear_plaintext_secret_row(&self, key: &str) {
        let conn = self.conn.lock().expect("db mutex poisoned");
        let _ = conn.execute("DELETE FROM app_config WHERE key = ?1", params![key]);
    }

    fn read_plaintext_secret_row(&self, key: &str) -> rusqlite::Result<Option<String>> {
        let conn = self.conn.lock().expect("db mutex poisoned");
        conn.query_row(
            "SELECT value FROM app_config WHERE key = ?1",
            params![key],
            |row| row.get::<_, String>(0),
        )
        .optional()
    }

    /// Reads a secret from the OS keychain. If the keychain has nothing but a
    /// plaintext row exists from before this feature shipped, migrates it
    /// into the keychain and deletes the plaintext copy, then returns it.
    fn get_secret_config(&self, key: &str) -> rusqlite::Result<Option<String>> {
        match keyring_entry(key).and_then(|e| e.get_password()) {
            Ok(value) => {
                self.clear_plaintext_secret_row(key);
                Ok(Some(value))
            }
            Err(keyring::Error::NoEntry) => {
                let Some(legacy) = self.read_plaintext_secret_row(key)? else {
                    return Ok(None);
                };
                if let Ok(entry) = keyring_entry(key) {
                    if entry.set_password(&legacy).is_ok() {
                        self.clear_plaintext_secret_row(key);
                    }
                }
                Ok(Some(legacy))
            }
            Err(e) => {
                eprintln!("OtakuMesh: OS keychain unavailable ({e}), falling back to local storage for {key}");
                self.read_plaintext_secret_row(key)
            }
        }
    }

    /// Writes a secret to the OS keychain. Falls back to a plaintext
    /// app_config row only if the keychain itself is unavailable, so
    /// connecting a site still works in that environment.
    fn set_secret_config(&self, key: &str, value: &str) -> rusqlite::Result<()> {
        match keyring_entry(key).and_then(|e| e.set_password(value)) {
            Ok(()) => {
                self.clear_plaintext_secret_row(key);
                Ok(())
            }
            Err(e) => {
                eprintln!("OtakuMesh: OS keychain unavailable ({e}), falling back to local storage for {key}");
                let conn = self.conn.lock().expect("db mutex poisoned");
                conn.execute(
                    "INSERT INTO app_config (key, value) VALUES (?1, ?2)
                     ON CONFLICT(key) DO UPDATE SET value = excluded.value",
                    params![key, value],
                )?;
                Ok(())
            }
        }
    }

    fn delete_secret_config(&self, key: &str) -> rusqlite::Result<()> {
        if let Ok(entry) = keyring_entry(key) {
            match entry.delete_credential() {
                Ok(()) | Err(keyring::Error::NoEntry) => {}
                Err(e) => eprintln!("OtakuMesh: failed to delete {key} from OS keychain: {e}"),
            }
        }
        self.clear_plaintext_secret_row(key);
        Ok(())
    }

    /// Eagerly migrates every secret key still sitting in plaintext (from
    /// before this app version) into the OS keychain. get_secret_config
    /// already migrates lazily on first read, but a token that's never read
    /// until it needs refreshing (e.g. a refresh token, untouched for as
    /// long as its access token stays valid) could otherwise sit in
    /// plaintext for weeks. Called once on startup so nothing lingers.
    pub fn migrate_legacy_secrets(&self) {
        for &key in SECRET_CONFIG_KEYS {
            let _ = self.get_config(key);
        }
    }
}

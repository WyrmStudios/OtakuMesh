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

/// Raw (string/JSON) persisted form of a `jobs::Job` — see `Db::upsert_job`.
pub struct JobRecord {
    pub id: i64,
    pub kind: String,
    pub title: String,
    pub status: String,
    pub warnings_json: String,
    pub error: Option<String>,
    pub created_at: i64,
    pub finished_at: Option<i64>,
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

/// How far into an episode (percent of duration) a watch event must report
/// before that episode counts toward local progress — see
/// `Db::episode_complete_threshold`. User-configurable from Settings.
pub const EPISODE_COMPLETE_THRESHOLD_KEY: &str = "episode_complete_threshold_percent";
pub const DEFAULT_EPISODE_COMPLETE_THRESHOLD: i64 = 85;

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
    /// The English/Romaji title variants known for this entry, used by the
    /// frontend's "Language Preference" setting to pick what to display
    /// instead of `title` (which stays fixed as the matching/PK identity).
    /// `None` when the variant isn't known (e.g. a MAL/Kitsu-only match, or
    /// an AniList-matched entry not yet re-synced since this field was
    /// added) — the frontend falls back to `title` in that case.
    pub title_english: Option<String>,
    pub title_romaji: Option<String>,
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
    /// The next unwatched episode number, but only set once that episode has
    /// actually aired (per AniList's `aired_episodes` snapshot) — e.g. `Some(10)`
    /// means episode 10 is out and still unwatched. `None` either because
    /// everything aired so far is already watched, or because airing data
    /// isn't known for this title (not AniList-matched, or AniList hasn't
    /// published a schedule for it yet).
    pub available_episode: Option<i64>,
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
    pub title_english: Option<String>,
    pub title_romaji: Option<String>,
    pub cover_image: Option<String>,
    pub episodes: Option<i64>,
    pub format: Option<String>,
    pub season: Option<String>,
    pub season_year: Option<i64>,
    pub score: Option<f64>,
    pub progress: i64,
    pub status: String,
    /// Episodes aired so far, per `nextAiringEpisode`/media `status` — see
    /// the `aired_episodes` column migration above. `None` when unknown.
    pub aired_episodes: Option<i64>,
}

/// One entry in the user-ordered "how to play the next episode" list — see
/// the `play_preferences` table migration for the full rationale.
#[derive(serde::Serialize)]
pub struct PlayPreference {
    pub id: i64,
    pub kind: String,
    pub home_url: Option<String>,
    /// Only meaningful when `kind == "webpage"`: `"dropdown"` |
    /// `"enter_click"` | `NULL`. **Learned, not declared** — never set at
    /// add-preference time; `play_next_episode` (lib.rs) always tries a
    /// `url_template` derivation first regardless of this field (that's no
    /// longer a "mode" at all, just something attempted opportunistically
    /// for every webpage preference — see "Website Play Method" in
    /// CLAUDE.md), and this column instead records which *search-click*
    /// strategy actually worked the first time search automation was
    /// needed, via `set_play_preference_search_method` (called from
    /// `resolution_feedback_handler` in pairing.rs on a `matched_anime`
    /// report). `NULL` (never learned yet, or manually cleared via
    /// `reset_play_preference_detection`) means "probe fresh" — content.ts
    /// tries the dropdown-wait path first and falls back to Enter, same as
    /// the very first play on any new preference.
    pub webpage_mode: Option<String>,
    /// Only meaningful when `kind == "webpage"`: `"english"` | `"romaji"` |
    /// `NULL`. **Learned, not declared** — which title variant this site's
    /// own search box actually indexes under, discovered the same way as
    /// `webpage_mode` above (some sites list anime only by their English
    /// name, others only by Romaji, and typing the wrong one into the
    /// search box returns nothing to click). `NULL` means "not learned yet"
    /// — `play_next_episode` (lib.rs) tries the canonical title first, then
    /// falls back to the next known variant on a genuine `no_match`. Not
    /// consulted when a `url_template` derivation succeeds, which never
    /// types anything into a search box.
    pub title_language: Option<String>,
    /// Purely a user-facing label ("AnimePahe") for identifying this
    /// preference in UI (e.g. the resolution-failure prompt's "Choose
    /// Another Preference" list) — never interpreted by any code path.
    /// `NULL` falls back to a derived-from-`home_url` display client-side.
    pub name: Option<String>,
}

/// A cached provider-specific resolution for one (title, preference) pair —
/// see `provider_resolution_cache` in `Db::init` for the full rationale.
/// Never trusted forever: `failure_count` governs whether a read treats the
/// row as still valid (see `get_provider_resolution`).
#[derive(Debug, Clone, serde::Serialize)]
pub struct ProviderResolution {
    pub provider_anime_key: Option<String>,
    pub episode_offset: Option<i64>,
    pub confidence: String,
    pub last_verified_at: Option<i64>,
    pub failure_count: i64,
}

/// Past this many consecutive `no_match`/failed-verification outcomes, a
/// cached resolution is treated as stale on read and full resolution runs
/// again instead of retrying a mapping that's stopped working.
pub const RESOLUTION_FAILURE_THRESHOLD: i64 = 3;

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
    /// The locally matched (or manually overridden) library folder, if any —
    /// see library.rs. Read-only from the edit dialog's perspective; changed
    /// only via set_anime_folder, never through save_anime_details.
    pub folder_path: Option<String>,
    /// Semicolon-separated fallback names tried during library matching.
    pub alternative_titles: String,
    /// The last known streaming-site origin (scheme+host) for this anime,
    /// auto-refreshed from watch events or manually set — see
    /// `set_site_origin`. Read-only from the edit dialog's perspective
    /// except through that dedicated setter, same as `folder_path`.
    pub site_origin: Option<String>,
    /// AniList's English/Romaji title split, when known — see
    /// "Title-language display" in CLAUDE.md. Used by `play_next_episode`'s
    /// webpage branch to give the extension multiple name variants to match
    /// a search result against, since a site's own listing may use either.
    pub title_english: Option<String>,
    pub title_romaji: Option<String>,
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
    /// ISO-8601 UTC timestamp of the next episode's air date (Kitsu's
    /// `nextRelease` attribute), or `None`. See kitsu.rs's doc comment on the
    /// same field for why this is only a coarse fallback signal.
    pub next_release: Option<String>,
}

/// A per-site snapshot row already matching a raw scraped title, found by
/// `Db::find_synced_title_match` — lets `event_handler` recognize a title
/// the user already has on one of their real lists (e.g. already Currently
/// Watching on AniList from before Otakumesh ever saw it) without going
/// through the new-title confirmation toast.
pub struct SyncedTitleMatch {
    pub title: String,
    pub status: &'static str,
    pub progress: i64,
}

/// The next unwatched episode number, but only when it's actually aired —
/// `None` if either nothing unwatched has aired yet, or `aired_episodes`
/// itself is unknown (see the `aired_episodes` column doc comment).
pub(crate) fn compute_available_episode(aired_episodes: Option<i64>, episodes_watched: i64) -> Option<i64> {
    aired_episodes.filter(|&aired| aired > episodes_watched).map(|_| episodes_watched + 1)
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

/// Folds Unicode punctuation lookalikes that different sites/scrapes render
/// differently for the *same* title (typographic quotes/dashes vs. their
/// plain-ASCII equivalents) before the usual trim+lowercase. Without this, a
/// title stored with a curly apostrophe (e.g. copied from a site that HTML-
/// decodes `&rsquo;` to U+2019) would never normalized-match a fresh scrape
/// of the same title using a straight ASCII apostrophe — silently treated as
/// a different anime by every check that relies on this function (already-
/// tracked/synced-snapshot lookups included), producing a spurious "new
/// anime?" prompt for a title already tracked. Also collapses runs of
/// whitespace, for the same reason.
fn normalize_title(title: &str) -> String {
    let folded: String = title
        .chars()
        .map(|c| match c {
            '\u{2018}' | '\u{2019}' | '\u{201A}' | '\u{201B}' | '\u{02BC}' | '\u{00B4}' | '\u{0060}' => '\'',
            '\u{201C}' | '\u{201D}' | '\u{201E}' | '\u{201F}' => '"',
            '\u{2010}' | '\u{2011}' | '\u{2012}' | '\u{2013}' | '\u{2014}' | '\u{2212}' => '-',
            other => other,
        })
        .collect();
    // Trailing periods are frequently inconsistent noise rather than a real
    // part of the title — a streaming site's <title> tag commonly drops
    // sentence-ending punctuation a canonical AniList/MAL/Kitsu title keeps
    // (or vice versa), which previously made otherwise-identical titles
    // normalize differently and get treated as two distinct anime (new stub
    // row created, watch progress/tags silently orphaned under the other
    // variant). Stripped after whitespace-collapse so a real mid-title
    // period (e.g. "Ms.") is untouched.
    folded
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .trim_end_matches('.')
        .to_lowercase()
}

/// An actively-tracked title with no `anilist_media_list` match at all (so
/// `find_new_available_episodes` has no `aired_episodes` to check for it) —
/// carries whatever site ids/signals *are* known so the caller (lib.rs) can
/// try to resolve an AniList id itself (via `id_mappings` or a live search)
/// before falling back to Kitsu's own `next_release` timestamp. See
/// `Db::unresolved_active_titles_with_site_ids`.
pub struct UnresolvedNotificationCandidate {
    pub title: String,
    pub mal_id: Option<i64>,
    pub kitsu_id: Option<i64>,
    pub kitsu_next_release: Option<String>,
    pub progress: i64,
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

        // Exposes `normalize_title` to SQL as `norm_title(...)` so every
        // `WHERE norm_title(title) = ?` comparison folds the same
        // typographic-punctuation lookalikes the Rust-side callers already
        // normalize their bound parameter through — without this, the SQL
        // side's raw column value and the Rust-normalized parameter would
        // silently stop matching for a title containing e.g. a curly vs.
        // straight apostrophe (see normalize_title's doc comment).
        conn.create_scalar_function(
            "norm_title",
            1,
            rusqlite::functions::FunctionFlags::SQLITE_UTF8 | rusqlite::functions::FunctionFlags::SQLITE_DETERMINISTIC,
            |ctx| {
                let title: String = ctx.get(0)?;
                Ok(normalize_title(&title))
            },
        )
        .expect("failed to register norm_title SQL function");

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
        // Composite expression index: get_anime_list()'s base query filters/groups by
        // norm_title(title) and needs MAX(detected_at) per title. watch_events has no
        // pruning and grows unbounded (one row per ~15s tick), so without this the
        // norm_title() rewrite of those comparisons (necessary to fix title-drift bugs,
        // see the edit-dialog gotcha in CLAUDE.md) turns an already-full-scan query into
        // a full scan that also re-runs normalize_title() per row on every comparison —
        // this index lets SQLite seek straight to one title's rows instead of scanning
        // the whole table, and satisfy the MAX(detected_at) grouping from the index itself.
        conn.execute(
            "CREATE INDEX IF NOT EXISTS idx_watch_events_norm_title_detected
             ON watch_events(norm_title(title), detected_at)",
            [],
        )
        .expect("failed to create watch_events norm_title index");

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

        // One-time (but cheap/idempotent, so just run every startup) cleanup
        // for duplicate tag rows created by a since-fixed bug: `add_anime_tag`
        // used to key off the raw, un-normalized title, so the same tag
        // could get inserted twice for the same anime under two differently
        // -cased/whitespaced literal title spellings — both of which
        // `get_anime_list`'s normalized tags lookup would then surface
        // together as a visible duplicate tag. Tags carry no data besides
        // their own presence, so collapsing to one row per (normalized
        // title, tag) pair is always safe.
        conn.execute(
            "DELETE FROM anime_tags
             WHERE rowid NOT IN (
                 SELECT MIN(rowid) FROM anime_tags GROUP BY norm_title(title), tag
             )",
            [],
        )
        .expect("failed to deduplicate anime_tags");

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

        // Preserves both title variants alongside the already-collapsed `title`
        // column (still whichever of english/romaji `fetch_media_list_collection`
        // picked, unchanged, so existing matching logic keeps working) — lets
        // `get_anime_list` honor the title-language preference for AniList-
        // matched entries. Nullable since only AniList exposes a clean split;
        // repopulated on the next full sync (`replace_anilist_media_list` does a
        // full delete+reinsert), no backfill needed for pre-existing rows.
        if conn
            .prepare("SELECT title_english FROM anilist_media_list LIMIT 1")
            .is_err()
        {
            conn.execute("ALTER TABLE anilist_media_list ADD COLUMN title_english TEXT", [])
                .expect("failed to add title_english column");
            conn.execute("ALTER TABLE anilist_media_list ADD COLUMN title_romaji TEXT", [])
                .expect("failed to add title_romaji column");
        }

        // How many episodes have actually aired so far, per AniList's own
        // `nextAiringEpisode`/`status` (computed once in anilist.rs at sync
        // time — see `fetch_media_list_collection`), used by get_anime_list
        // to flag an aired-but-unwatched episode. Nullable: unknown for a
        // show with no airing schedule yet (NOT_YET_RELEASED) and for any
        // title only matched via MAL/Kitsu, which don't expose this.
        if conn
            .prepare("SELECT aired_episodes FROM anilist_media_list LIMIT 1")
            .is_err()
        {
            conn.execute("ALTER TABLE anilist_media_list ADD COLUMN aired_episodes INTEGER", [])
                .expect("failed to add aired_episodes column");
        }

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

        // Coarse fallback signal for the "episode aired" notification when a
        // title has no AniList match at all (so `anilist_media_list.
        // aired_episodes` is never available for it) — see
        // `unresolved_active_titles_with_site_ids` in this file and
        // `notify_new_available_episodes` in lib.rs. Unlike AniList's
        // nextAiringEpisode, this is just a date with no episode number
        // attached, so it can only ever answer "has time passed the last
        // known release", not "which episode is out".
        if conn.prepare("SELECT next_release FROM kitsu_media_list LIMIT 1").is_err() {
            conn.execute("ALTER TABLE kitsu_media_list ADD COLUMN next_release TEXT", [])
                .expect("failed to add next_release column");
        }

        conn.execute(
            "CREATE TABLE IF NOT EXISTS jobs (
                id          INTEGER PRIMARY KEY,
                kind        TEXT NOT NULL,
                title       TEXT NOT NULL,
                status      TEXT NOT NULL,
                warnings    TEXT NOT NULL,
                error       TEXT,
                created_at  INTEGER NOT NULL,
                finished_at INTEGER
            )",
            [],
        )
        .expect("failed to create jobs table");

        // User-configured local directories to scan/watch for anime folders or
        // loose video files, matched against anime_status.title/alternative_titles
        // by library.rs. added_at just orders the list in Settings.
        conn.execute(
            "CREATE TABLE IF NOT EXISTS library_folders (
                id        INTEGER PRIMARY KEY AUTOINCREMENT,
                path      TEXT NOT NULL UNIQUE,
                added_at  INTEGER NOT NULL
            )",
            [],
        )
        .expect("failed to create library_folders table");

        // folder_path: the local directory library.rs matched (or the user
        // manually set) for this title — NULL until matched, and once set,
        // scan_once skips this row (matches stay "remembered" the way Taiga's
        // own library folder matching behaves). alternative_titles: semicolon-
        // separated user-entered fallback names tried during matching when the
        // on-disk name doesn't resemble anime_status.title closely enough.
        if conn.prepare("SELECT folder_path FROM anime_status LIMIT 1").is_err() {
            conn.execute("ALTER TABLE anime_status ADD COLUMN folder_path TEXT", [])
                .expect("failed to add folder_path column");
            conn.execute(
                "ALTER TABLE anime_status ADD COLUMN alternative_titles TEXT NOT NULL DEFAULT ''",
                [],
            )
            .expect("failed to add alternative_titles column");
        }

        // title_english/title_romaji: the specific title variants known for
        // this row (from the live AniList match at new-title-confirm time, or
        // backfilled from an AniList sync's own split via get_anime_list) —
        // separate from `title`, which stays the case-sensitive matching/PK
        // column and must never be repurposed for display (see the
        // case-sensitive-PK gotcha). NULL until known; the Anime List falls
        // back to `title` itself when the preferred language isn't known for
        // a row (e.g. MAL/Kitsu-only matches, which don't expose a split).
        if conn.prepare("SELECT title_english FROM anime_status LIMIT 1").is_err() {
            conn.execute("ALTER TABLE anime_status ADD COLUMN title_english TEXT", [])
                .expect("failed to add title_english column");
            conn.execute("ALTER TABLE anime_status ADD COLUMN title_romaji TEXT", [])
                .expect("failed to add title_romaji column");
        }

        // site_origin: the stable scheme+host (e.g. "https://animepahe.pw")
        // of the last streaming site this anime was watched on — NOT the
        // full page URL, since per-episode/session paths on many sites
        // rotate under DDoS/anti-bot protection and would go stale. Kept
        // fresh automatically on every /event (see pairing.rs's
        // event_handler), and settable manually from the Edit dialog for
        // bootstrapping a title that hasn't been auto-detected yet. Powers
        // the "website" Play Method — see play_next_episode in lib.rs.
        if conn.prepare("SELECT site_origin FROM anime_status LIMIT 1").is_err() {
            conn.execute("ALTER TABLE anime_status ADD COLUMN site_origin TEXT", [])
                .expect("failed to add site_origin column");
        }

        // Watermark for the "episode aired but unwatched" OS notification —
        // the last available_episode number (see compute_available_episode)
        // this title was already notified for, so the periodic background
        // sync doesn't re-fire the same notification every 30 minutes.
        if conn
            .prepare("SELECT last_notified_episode FROM anime_status LIMIT 1")
            .is_err()
        {
            conn.execute("ALTER TABLE anime_status ADD COLUMN last_notified_episode INTEGER", [])
                .expect("failed to add last_notified_episode column");
        }

        // User-configured, ordered list of "how to play the next episode"
        // options — replaces the old single global anime_list_play_method
        // setting. Each row is either kind = "local_file" (uses the
        // library.rs folder match, same as before) or "webpage" (opens
        // home_url, or the anime's own auto-detected site_origin when
        // known, and fills its search box — see the "Website Play Method"
        // section in CLAUDE.md). Ordered by id (insertion order); a click
        // action targets one by id (`play_next_episode:<id>`), so removing
        // an earlier preference never renumbers/retargets the rest.
        conn.execute(
            "CREATE TABLE IF NOT EXISTS play_preferences (
                id          INTEGER PRIMARY KEY AUTOINCREMENT,
                kind        TEXT NOT NULL,
                home_url    TEXT,
                created_at  INTEGER NOT NULL
            )",
            [],
        )
        .expect("failed to create play_preferences table");

        // Which client-side flow a "webpage" preference uses — dropdown /
        // enter_click / url_template, chosen explicitly per-preference in
        // Settings. See "Website Play Method" in CLAUDE.md. NULL (every
        // preference created before this column existed) is treated as
        // "dropdown" at read call sites, not rewritten here.
        if conn
            .prepare("SELECT webpage_mode FROM play_preferences LIMIT 1")
            .is_err()
        {
            conn.execute("ALTER TABLE play_preferences ADD COLUMN webpage_mode TEXT", [])
                .expect("failed to add webpage_mode column");
        }

        // Which title variant a "webpage" preference's own site indexes
        // under — see the `title_language` doc comment on `PlayPreference`.
        // NULL for every preference created before this column existed.
        if conn
            .prepare("SELECT title_language FROM play_preferences LIMIT 1")
            .is_err()
        {
            conn.execute("ALTER TABLE play_preferences ADD COLUMN title_language TEXT", [])
                .expect("failed to add title_language column");
        }

        // Purely a user-facing label ("AnimePahe", "my aniwaves mirror") for
        // identifying a preference in the resolution-failure UI — never
        // interpreted by any code path (see the generic-provider-engine
        // design in CLAUDE.md's "Provider resolution engine" section: a
        // provider is whatever the user configures, never a hardcoded site
        // name). NULL falls back to a derived-from-home_url display at the
        // read call site.
        if conn.prepare("SELECT name FROM play_preferences LIMIT 1").is_err() {
            conn.execute("ALTER TABLE play_preferences ADD COLUMN name TEXT", [])
                .expect("failed to add name column");
        }

        // The generic provider-resolution cache — see "Provider resolution
        // engine" in CLAUDE.md. Keyed by (normalized title, preference_id):
        // a resolved provider-specific anime identity is a shortcut, never
        // permanent truth, so every read validates `failure_count` before
        // trusting the row (see `get_provider_resolution`). `episode_offset`
        // is the empirically-learned difference between a provider's own
        // on-page episode numbering and Otakumesh's own progress-based
        // target — never guessed, only ever set from confirmed extension
        // feedback (`/resolution-feedback`'s `matched_episode` outcome) —
        // this is the whole season/absolute-numbering mechanism for v1,
        // deliberately derived from real observed data rather than a
        // fetched season/cour metadata model Otakumesh has no source for.
        conn.execute(
            "CREATE TABLE IF NOT EXISTS provider_resolution_cache (
                title              TEXT NOT NULL,
                preference_id      INTEGER NOT NULL,
                provider_anime_key TEXT,
                episode_offset     INTEGER,
                confidence         TEXT NOT NULL,
                last_verified_at   INTEGER,
                failure_count      INTEGER NOT NULL DEFAULT 0,
                PRIMARY KEY (title, preference_id)
            )",
            [],
        )
        .expect("failed to create provider_resolution_cache table");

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

    /// One `(episode, url, detected_at)` row per distinct episode ever
    /// watched under this normalized title, latest `url` per episode by
    /// `detected_at`, ordered most-recently-detected first — feeds the
    /// "URL Auto Learner" webpage play mode (`url_template::derive_and_apply`
    /// picks its base pair from the first two distinct-episode rows). Covered
    /// by `idx_watch_events_norm_title_detected` since it's pre-filtered to
    /// one title before ranking.
    pub fn watch_event_urls_for_title(&self, title: &str) -> rusqlite::Result<Vec<(u32, String, i64)>> {
        let conn = self.conn.lock().expect("db mutex poisoned");
        let mut stmt = conn.prepare(
            "SELECT w.episode, w.url, w.detected_at
             FROM watch_events w
             WHERE norm_title(w.title) = norm_title(?1)
               AND w.episode IS NOT NULL
               AND w.detected_at = (
                   SELECT MAX(w2.detected_at) FROM watch_events w2
                   WHERE norm_title(w2.title) = norm_title(w.title) AND w2.episode = w.episode
               )
             ORDER BY w.detected_at DESC",
        )?;
        let rows = stmt.query_map(params![title], |row| {
            let episode: i64 = row.get(0)?;
            Ok((episode as u32, row.get::<_, String>(1)?, row.get::<_, i64>(2)?))
        })?;
        rows.collect()
    }

    /// Seeds a manually-provided episode URL (the "URL Auto Learner" mode's
    /// bootstrap prompt, when there isn't yet enough watch history to derive
    /// a template) as a `watch_events` row with `progress_percent = 0` —
    /// deliberate: visible to `watch_event_urls_for_title` (filters only on
    /// `episode IS NOT NULL`) but never counts toward "episode watched" in
    /// `get_anime_list`/`get_anime_details` (which require `MAX(progress_percent)
    /// >= episode_complete_threshold`), so providing a URL can never falsely
    /// mark an episode as watched.
    pub fn seed_watch_event_url(
        &self,
        title: &str,
        episode: u32,
        url: &str,
        detected_at: i64,
        received_at: i64,
    ) -> rusqlite::Result<()> {
        self.insert_watch_event(
            &WatchEventRecord {
                title: title.to_string(),
                episode: Some(episode),
                progress_percent: 0,
                url: url.to_string(),
                detected_at,
            },
            received_at,
        )
    }

    /// Raw persisted form of a background job — `jobs.rs` owns the typed
    /// `Job`/`JobKind`/`JobStatus` representation and converts to/from this;
    /// kept string/JSON-based here so db.rs doesn't need to depend on jobs.rs.
    pub fn upsert_job(&self, job: &JobRecord) -> rusqlite::Result<()> {
        let conn = self.conn.lock().expect("db mutex poisoned");
        conn.execute(
            "INSERT INTO jobs (id, kind, title, status, warnings, error, created_at, finished_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)
             ON CONFLICT(id) DO UPDATE SET
                status = excluded.status,
                warnings = excluded.warnings,
                error = excluded.error,
                finished_at = excluded.finished_at",
            params![
                job.id,
                job.kind,
                job.title,
                job.status,
                job.warnings_json,
                job.error,
                job.created_at,
                job.finished_at,
            ],
        )?;
        Ok(())
    }

    pub fn recent_jobs(&self, since: i64) -> rusqlite::Result<Vec<JobRecord>> {
        let conn = self.conn.lock().expect("db mutex poisoned");
        let mut stmt = conn.prepare(
            "SELECT id, kind, title, status, warnings, error, created_at, finished_at
             FROM jobs WHERE created_at >= ?1 ORDER BY created_at DESC, id DESC",
        )?;
        let rows = stmt.query_map(params![since], |row| {
            Ok(JobRecord {
                id: row.get(0)?,
                kind: row.get(1)?,
                title: row.get(2)?,
                status: row.get(3)?,
                warnings_json: row.get(4)?,
                error: row.get(5)?,
                created_at: row.get(6)?,
                finished_at: row.get(7)?,
            })
        })?;
        rows.collect()
    }

    pub fn prune_jobs_before(&self, cutoff: i64) -> rusqlite::Result<()> {
        let conn = self.conn.lock().expect("db mutex poisoned");
        conn.execute("DELETE FROM jobs WHERE created_at < ?1", params![cutoff])?;
        Ok(())
    }

    pub fn max_job_id(&self) -> rusqlite::Result<i64> {
        let conn = self.conn.lock().expect("db mutex poisoned");
        conn.query_row("SELECT COALESCE(MAX(id), 0) FROM jobs", [], |row| row.get(0))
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
        let threshold = self.episode_complete_threshold()?;
        let conn = self.conn.lock().expect("db mutex poisoned");

        // Every title comparison below is normalized (`norm_title`), not raw
        // string equality — including the self-joins against watch_events
        // (`w2`/`w3`) and the `GROUP BY`. A raw comparison here used to let
        // two differently-cased/whitespaced scrapes of the *same* anime
        // (e.g. watched on two different sites, or a site's rendering
        // varying between page loads) form two separate groups/rows: the
        // same anime would then appear twice in the Anime List, each half
        // computing its own `episodes_watched` from only the watch_events
        // rows matching its own literal spelling. Editing whichever
        // duplicate happened to be on-screen then wrote through a `title`
        // that didn't match `anime_status`'s canonical stored row either
        // (see `set_anime_details`), forking local state further — this is
        // the root cause of edits appearing to intermittently not "stick".
        let mut local_stmt = conn.prepare(
            "SELECT w.title,
                    w.episode,
                    w.progress_percent,
                    w.detected_at,
                    COALESCE(s.progress_override, (SELECT COUNT(*) FROM (SELECT w2.episode FROM watch_events w2 WHERE norm_title(w2.title) = norm_title(w.title) GROUP BY w2.episode HAVING MAX(w2.progress_percent) >= ?4))) AS episodes_watched,
                    COALESCE(s.status, ?1) AS status,
                    COALESCE((SELECT GROUP_CONCAT(t.tag, ',') FROM anime_tags t WHERE norm_title(t.title) = norm_title(w.title)), '') AS tags,
                    s.title_english,
                    s.title_romaji,
                    s.progress_override IS NOT NULL AS has_override
             FROM watch_events w
             LEFT JOIN anime_status s ON norm_title(s.title) = norm_title(w.title)
             WHERE w.detected_at = (SELECT MAX(w3.detected_at) FROM watch_events w3 WHERE norm_title(w3.title) = norm_title(w.title))
               AND COALESCE(s.status, ?1) NOT IN (?2, ?3)
             GROUP BY norm_title(w.title)
             ORDER BY w.detected_at DESC",
        )?;
        // Paired 1:1 with `entries` by index: whether that entry's
        // episodes_watched came from an explicit local `progress_override`
        // (an Edit-dialog save) rather than the watch_events-derived count.
        // A manual override must win over every site snapshot's own progress
        // below — otherwise saving an edit doesn't visibly change the list
        // until the background push job re-syncs that site's snapshot and
        // finally agrees with what was just saved (previously: AniList's
        // pass overwrote episodes_watched unconditionally).
        let mut has_override: Vec<bool> = Vec::new();
        let mut entries: Vec<AnimeListEntry> = local_stmt
            .query_map(params![STATUS_WATCHING, STATUS_IGNORED, STATUS_PENDING, threshold], |row| {
                let tags_raw: String = row.get(6)?;
                Ok((
                    AnimeListEntry {
                        title: row.get(0)?,
                        title_english: row.get(7)?,
                        title_romaji: row.get(8)?,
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
                        available_episode: None,
                    },
                    row.get::<_, bool>(9)?,
                ))
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?
            .into_iter()
            .map(|(entry, overridden)| {
                has_override.push(overridden);
                entry
            })
            .collect();
        drop(local_stmt);

        let mut anilist_stmt = conn.prepare(
            "SELECT title, episodes, format, season, season_year, score, progress, status, cover_image, anilist_id, title_english, title_romaji, aired_episodes FROM anilist_media_list",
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
            title_english: Option<String>,
            title_romaji: Option<String>,
            aired_episodes: Option<i64>,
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
                    title_english: row.get(10)?,
                    title_romaji: row.get(11)?,
                    aired_episodes: row.get(12)?,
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
                if !has_override[idx] {
                    entry.episodes_watched = a.progress;
                }
                entry.episodes_total = a.episodes;
                entry.anilist_score = a.score.filter(|s| *s > 0.0);
                entry.format = a.format.clone();
                entry.season_label = season_label;
                entry.cover_image = a.cover_image.clone();
                entry.anilist_matched = true;
                entry.title_english = a.title_english.clone().or_else(|| entry.title_english.clone());
                entry.title_romaji = a.title_romaji.clone().or_else(|| entry.title_romaji.clone());
                entry.available_episode = compute_available_episode(a.aired_episodes, entry.episodes_watched);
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
                    title_english: a.title_english.clone(),
                    title_romaji: a.title_romaji.clone(),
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
                    available_episode: compute_available_episode(a.aired_episodes, a.progress),
                });
                has_override.push(false);
                let idx = entries.len() - 1;
                local_by_norm.insert(norm, idx);
                entry_anilist_id.insert(idx, a.anilist_id);
            }
        }

        // Also index by each entry's known English/Romaji title variant, so
        // the MAL/Kitsu title-fallback passes below can still line up an
        // entry even when the local/AniList canonical title is stored in a
        // different language than MAL/Kitsu's own title field. Confirmed
        // real case: AniList's English title "The Frontier Lord Begins with
        // Zero Subjects" vs. MAL's/Kitsu's Romaji-only "Ryoumin 0-Nin Start
        // no Henkyou Ryoushu-sama", with no id_mappings row bridging the two
        // (a Fribb coverage gap for this anime's AniList id). Only inserted
        // when vacant so a genuine title collision between two different
        // anime is never silently overwritten.
        for (i, entry) in entries.iter().enumerate() {
            if let Some(t) = &entry.title_english {
                local_by_norm.entry(normalize_title(t)).or_insert(i);
            }
            if let Some(t) = &entry.title_romaji {
                local_by_norm.entry(normalize_title(t)).or_insert(i);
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
            // A higher-priority site (AniList) matching first doesn't mean it
            // actually knows the total — e.g. a currently-airing show often
            // has episodes: null on AniList until the season wraps, even
            // when MAL/Kitsu already have it. Backfill rather than leaving
            // the total stuck on whichever site matched first.
            entry.episodes_total = entry.episodes_total.or(m.episodes);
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
                    if !has_override[idx] {
                        entry.episodes_watched = m.progress;
                    }
                    entry.format = m.format.clone();
                    entry.season_label = season_label;
                    entry.cover_image = m.cover_image.clone();
                }
                // See the id-cross-reference pass above for why this is a
                // plain backfill rather than gated on `!entry.anilist_matched`.
                entry.episodes_total = entry.episodes_total.or(m.episodes);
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
                    title_english: None,
                    title_romaji: None,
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
                    available_episode: None,
                });
                has_override.push(false);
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
            // See the MAL id-cross-reference pass above for why this is a
            // plain backfill rather than gated on the other sites matching.
            entry.episodes_total = entry.episodes_total.or(k.episodes);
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
                    if !has_override[idx] {
                        entry.episodes_watched = k.progress;
                    }
                    entry.format = k.format.clone();
                    entry.season_label = season_label;
                    entry.cover_image = k.cover_image.clone();
                }
                // See the MAL id-cross-reference pass above for why this is a
                // plain backfill rather than gated on the other sites matching.
                entry.episodes_total = entry.episodes_total.or(k.episodes);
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
                    title_english: None,
                    title_romaji: None,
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
                    available_episode: None,
                });
                has_override.push(false);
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
    /// Returns (title, episode) for every AniList-matched, non-pending/
    /// ignored title whose newly-computed available_episode (see
    /// compute_available_episode) has advanced past whatever was last
    /// notified for it — and, in the same transaction, persists that number
    /// as the new watermark so the next periodic sync doesn't re-fire the
    /// same notification. Has a side effect (the watermark write) baked in
    /// by design — only ever called from the periodic background sync loop
    /// (lib.rs), never from a UI-triggered read like get_anime_list.
    pub fn find_new_available_episodes(&self) -> rusqlite::Result<Vec<(String, i64)>> {
        let threshold = self.episode_complete_threshold()?;
        let mut conn = self.conn.lock().expect("db mutex poisoned");
        let tx = conn.transaction()?;
        let mut newly_available = Vec::new();
        {
            let mut stmt = tx.prepare(
                "SELECT s.title, s.last_notified_episode, a.aired_episodes,
                        COALESCE(s.progress_override, (SELECT COUNT(*) FROM (SELECT w.episode FROM watch_events w WHERE norm_title(w.title) = norm_title(s.title) GROUP BY w.episode HAVING MAX(w.progress_percent) >=?1)))
                 FROM anime_status s
                 JOIN anilist_media_list a ON norm_title(s.title) = norm_title(a.title)
                 WHERE s.status NOT IN (?2, ?3) AND a.aired_episodes IS NOT NULL",
            )?;
            let rows: Vec<(String, Option<i64>, Option<i64>, i64)> = stmt
                .query_map(params![threshold, STATUS_PENDING, STATUS_IGNORED], |row| {
                    Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?))
                })?
                .collect::<rusqlite::Result<Vec<_>>>()?;
            drop(stmt);
            for (title, last_notified, aired_episodes, progress) in rows {
                let Some(available) = compute_available_episode(aired_episodes, progress) else { continue };
                if last_notified.map_or(true, |n| n < available) {
                    tx.execute(
                        "UPDATE anime_status SET last_notified_episode = ?1 WHERE title = ?2",
                        params![available, title],
                    )?;
                    newly_available.push((title, available));
                }
            }
        }
        tx.commit()?;
        Ok(newly_available)
    }

    /// Actively-tracked titles `find_new_available_episodes` can't cover at
    /// all, because they have no `anilist_media_list` row to read
    /// `aired_episodes` from — either AniList isn't connected, or the title
    /// was never on the user's own AniList list even though it's tracked via
    /// MAL/Kitsu. Returns each one's own MAL/Kitsu ids (for id_mappings
    /// resolution) and Kitsu's `next_release` (for the coarser fallback when
    /// no AniList id can be found at all), so lib.rs's
    /// `notify_new_available_episodes` can widen coverage beyond a single
    /// site. Read-only — unlike `find_new_available_episodes`, resolving an
    /// id or hitting the fallback still needs a network call before any
    /// watermark can be checked, so that step is a separate call
    /// (`apply_notification_watermark`) made only for titles this turns up
    /// something for.
    pub fn unresolved_active_titles_with_site_ids(
        &self,
    ) -> rusqlite::Result<Vec<UnresolvedNotificationCandidate>> {
        let threshold = self.episode_complete_threshold()?;
        let conn = self.conn.lock().expect("db mutex poisoned");
        let mut stmt = conn.prepare(
            "SELECT s.title,
                    (SELECT mal_id FROM mal_media_list m WHERE norm_title(m.title) = norm_title(s.title) LIMIT 1),
                    (SELECT kitsu_id FROM kitsu_media_list k WHERE norm_title(k.title) = norm_title(s.title) LIMIT 1),
                    (SELECT next_release FROM kitsu_media_list k WHERE norm_title(k.title) = norm_title(s.title) LIMIT 1),
                    COALESCE(s.progress_override, (SELECT COUNT(*) FROM (SELECT w.episode FROM watch_events w WHERE norm_title(w.title) = norm_title(s.title) GROUP BY w.episode HAVING MAX(w.progress_percent) >=?1)))
             FROM anime_status s
             WHERE s.status NOT IN (?2, ?3)
               AND NOT EXISTS (SELECT 1 FROM anilist_media_list a WHERE norm_title(a.title) = norm_title(s.title))",
        )?;
        let rows = stmt
            .query_map(params![threshold, STATUS_PENDING, STATUS_IGNORED], |row| {
                Ok(UnresolvedNotificationCandidate {
                    title: row.get(0)?,
                    mal_id: row.get(1)?,
                    kitsu_id: row.get(2)?,
                    kitsu_next_release: row.get(3)?,
                    progress: row.get(4)?,
                })
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        Ok(rows)
    }

    /// Compares `available` against `title`'s `last_notified_episode`
    /// watermark and, if it's new, persists it and returns `true`. Standalone
    /// counterpart to the watermark check baked into
    /// `find_new_available_episodes`'s transaction — used for the titles
    /// `unresolved_active_titles_with_site_ids` turns up, where the
    /// `available` value itself can only be computed after an async network
    /// call lib.rs makes in between, so it can't share that method's single
    /// transaction.
    pub fn apply_notification_watermark(&self, title: &str, available: i64) -> rusqlite::Result<bool> {
        let conn = self.conn.lock().expect("db mutex poisoned");
        let last_notified: Option<i64> = conn
            .query_row(
                "SELECT last_notified_episode FROM anime_status WHERE title = ?1",
                params![title],
                |row| row.get(0),
            )
            .optional()?
            .flatten();
        if last_notified.map_or(true, |n| n < available) {
            conn.execute(
                "UPDATE anime_status SET last_notified_episode = ?1 WHERE title = ?2",
                params![available, title],
            )?;
            Ok(true)
        } else {
            Ok(false)
        }
    }

    pub fn get_sync_conflicts(&self) -> rusqlite::Result<Vec<SyncConflictEntry>> {
        let threshold = self.episode_complete_threshold()?;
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
                    COALESCE(s.progress_override, (SELECT COUNT(*) FROM (SELECT w.episode FROM watch_events w WHERE norm_title(w.title) = norm_title(s.title) GROUP BY w.episode HAVING MAX(w.progress_percent) >=?3))) AS progress
             FROM anime_status s
             WHERE s.status NOT IN (?1, ?2)",
        )?;
        for row in local_stmt.query_map(params![STATUS_IGNORED, STATUS_PENDING, threshold], |r| {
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
                // Episode-total disagreements between AniList/MAL/Kitsu (e.g. one
                // site counting a recap/OVA the others don't) are a real, permanent
                // metadata difference between their catalogs, not something a local
                // resolution can fix — each site's own progress already equals its
                // own total once every source agrees the title is Completed, so
                // only a genuine status disagreement counts as a conflict then.
                let all_completed = present.iter().all(|s| s.status == STATUS_COMPLETED);
                let mismatched = present.iter().any(|s| s.status != first.status)
                    || (!all_completed && present.iter().any(|s| s.progress != first.progress));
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
            "SELECT status, progress FROM kitsu_media_list WHERE norm_title(title) = ?1",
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
                    (anilist_id, title, title_english, title_romaji, cover_image, episodes, format, season, season_year, score, progress, status, aired_episodes, synced_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14)",
            )?;
            for row in rows {
                stmt.execute(params![
                    row.anilist_id,
                    row.title,
                    row.title_english,
                    row.title_romaji,
                    row.cover_image,
                    row.episodes,
                    row.format,
                    row.season,
                    row.season_year,
                    row.score,
                    row.progress,
                    row.status,
                    row.aired_episodes,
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
            "SELECT mal_id FROM mal_media_list WHERE norm_title(title) = ?1",
            params![normalize_title(title)],
            |row| row.get(0),
        )
        .optional()
    }

    /// Looks up the Kitsu *media* id (not the library-entry id — see
    /// find_kitsu_entry_by_title) for a title, used for building a
    /// kitsu.app/anime/{id} link from "View Anime Page".
    pub fn find_kitsu_id_by_title(&self, title: &str) -> rusqlite::Result<Option<i64>> {
        let conn = self.conn.lock().expect("db mutex poisoned");
        conn.query_row(
            "SELECT kitsu_id FROM kitsu_media_list WHERE norm_title(title) = ?1",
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
                    (kitsu_id, entry_id, title, cover_image, episodes, format, season_year, score, progress, status, synced_at, next_release)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12)",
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
                    row.next_release,
                ])?;
            }
        }
        tx.commit()
    }

    /// Looks up the Kitsu library-entry id for a title (same normalized
    /// exact-match rule used elsewhere), so a local status change can be
    /// pushed upstream. Prefer `find_kitsu_entry_by_media_id` when a Kitsu
    /// media id is available — titles from Search can come from whichever
    /// site's hit seeded the merge, which doesn't always match Kitsu's own
    /// title string for the same anime, so a title-only lookup can miss an
    /// entry that already exists in the library.
    pub fn find_kitsu_entry_by_title(&self, title: &str) -> rusqlite::Result<Option<i64>> {
        let conn = self.conn.lock().expect("db mutex poisoned");
        conn.query_row(
            "SELECT entry_id FROM kitsu_media_list WHERE norm_title(title) = ?1",
            params![normalize_title(title)],
            |row| row.get(0),
        )
        .optional()
    }

    /// Looks up the Kitsu library-entry id by Kitsu's own media id, so a
    /// local status change can be matched to an existing library entry
    /// without relying on title text agreeing across sites — see
    /// `find_kitsu_entry_by_title` for why that can miss a real match.
    pub fn find_kitsu_entry_by_media_id(&self, kitsu_id: i64) -> rusqlite::Result<Option<i64>> {
        let conn = self.conn.lock().expect("db mutex poisoned");
        conn.query_row(
            "SELECT entry_id FROM kitsu_media_list WHERE kitsu_id = ?1",
            params![kitsu_id],
            |row| row.get(0),
        )
        .optional()
    }

    /// Creates a `pending` status row for a title the first time it's seen —
    /// held out of every tab until the user confirms it via the toast (which
    /// calls set_anime_status to resolve it to `watching` or `ignored`).
    /// Returns true if this call actually created it (vs. already existing),
    /// which the caller uses to decide whether to fire the confirmation toast.
    ///
    /// Existence is checked by normalized title (`norm_title(title)`), not
    /// the raw `title` primary key — the PK is case-sensitive, so a
    /// differently-cased/whitespaced scrape of an already-tracked title
    /// would otherwise slip past `ON CONFLICT(title) DO NOTHING`, insert a
    /// second row, and re-fire the confirmation toast for an anime already
    /// resolved (e.g. already Currently Watching). `title_is_tracked`
    /// (used by `/tick`) already normalizes the same way, so this keeps the
    /// two checks consistent.
    pub fn ensure_anime_status(&self, title: &str, now: i64) -> rusqlite::Result<bool> {
        let conn = self.conn.lock().expect("db mutex poisoned");
        let exists: i64 = conn.query_row(
            "SELECT COUNT(*) FROM anime_status WHERE norm_title(title) = ?1",
            params![normalize_title(title)],
            |row| row.get(0),
        )?;
        if exists > 0 {
            return Ok(false);
        }
        let changed = conn.execute(
            "INSERT INTO anime_status (title, status, created_at, updated_at)
             VALUES (?1, ?2, ?3, ?3)
             ON CONFLICT(title) DO NOTHING",
            params![title, STATUS_PENDING, now],
        )?;
        Ok(changed > 0)
    }

    /// True if this title already has a *resolved* (non-`pending`) local
    /// row — i.e. the user has already confirmed it, so no live AniList
    /// search is needed to know it's a recognized title. Used by the watch
    /// detection tick handler.
    pub fn title_is_tracked(&self, title: &str) -> rusqlite::Result<bool> {
        let conn = self.conn.lock().expect("db mutex poisoned");
        let count: i64 = conn.query_row(
            "SELECT COUNT(*) FROM anime_status WHERE norm_title(title) = ?1 AND status != ?2",
            params![normalize_title(title), STATUS_PENDING],
            |row| row.get(0),
        )?;
        Ok(count > 0)
    }

    /// Looks up an already-synced per-site snapshot row matching this raw
    /// scraped title, checked AniList -> MAL -> Kitsu, same normalized
    /// (`norm_title(title)`) matching rule `title_is_tracked` uses. A title
    /// that already exists on one of the user's real lists shouldn't need a
    /// "new anime" confirmation just because Otakumesh's own `anime_status`
    /// table has never seen it before.
    pub fn find_synced_title_match(&self, title: &str) -> rusqlite::Result<Option<SyncedTitleMatch>> {
        let conn = self.conn.lock().expect("db mutex poisoned");
        let normalized = normalize_title(title);

        let anilist_row = conn
            .query_row(
                "SELECT title, status, progress FROM anilist_media_list WHERE norm_title(title) = ?1",
                params![normalized],
                |row| Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?, row.get::<_, i64>(2)?)),
            )
            .optional()?;
        if let Some((title, status, progress)) = anilist_row {
            return Ok(Some(SyncedTitleMatch {
                title,
                status: map_anilist_status(&status),
                progress,
            }));
        }

        let mal_row = conn
            .query_row(
                "SELECT title, status, progress FROM mal_media_list WHERE norm_title(title) = ?1",
                params![normalized],
                |row| Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?, row.get::<_, i64>(2)?)),
            )
            .optional()?;
        if let Some((title, status, progress)) = mal_row {
            return Ok(Some(SyncedTitleMatch {
                title,
                status: map_mal_status(&status),
                progress,
            }));
        }

        let kitsu_row = conn
            .query_row(
                "SELECT title, status, progress FROM kitsu_media_list WHERE norm_title(title) = ?1",
                params![normalized],
                |row| Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?, row.get::<_, i64>(2)?)),
            )
            .optional()?;
        if let Some((title, status, progress)) = kitsu_row {
            return Ok(Some(SyncedTitleMatch {
                title,
                status: map_kitsu_status(&status),
                progress,
            }));
        }

        Ok(None)
    }

    /// Same idea as `find_synced_title_match`, but keyed by the sites' own
    /// numeric ids rather than normalized title string — catches the case
    /// where a live AniList search (`event_handler`'s no-synced-match
    /// fallback) resolves a scraped title to a media entry the user already
    /// has on a real list, but the *title strings* don't line up closely
    /// enough for `norm_title()` to have caught it (e.g. a site's scraped
    /// "Show II" vs. AniList's own "Show Season 2" for the same sequel —
    /// different words, same anime). An id is authoritative in a way a
    /// title string never is, so this is checked whenever a live-searched
    /// id is available, same AniList -> MAL -> Kitsu priority order as
    /// `find_synced_title_match`. Any of the three ids may be `None`.
    pub fn find_synced_title_by_ids(
        &self,
        anilist_id: Option<i64>,
        mal_id: Option<i64>,
        kitsu_id: Option<i64>,
    ) -> rusqlite::Result<Option<SyncedTitleMatch>> {
        let conn = self.conn.lock().expect("db mutex poisoned");

        if let Some(id) = anilist_id {
            let row = conn
                .query_row(
                    "SELECT title, status, progress FROM anilist_media_list WHERE anilist_id = ?1",
                    params![id],
                    |row| Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?, row.get::<_, i64>(2)?)),
                )
                .optional()?;
            if let Some((title, status, progress)) = row {
                return Ok(Some(SyncedTitleMatch {
                    title,
                    status: map_anilist_status(&status),
                    progress,
                }));
            }
        }

        if let Some(id) = mal_id {
            let row = conn
                .query_row(
                    "SELECT title, status, progress FROM mal_media_list WHERE mal_id = ?1",
                    params![id],
                    |row| Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?, row.get::<_, i64>(2)?)),
                )
                .optional()?;
            if let Some((title, status, progress)) = row {
                return Ok(Some(SyncedTitleMatch {
                    title,
                    status: map_mal_status(&status),
                    progress,
                }));
            }
        }

        if let Some(id) = kitsu_id {
            let row = conn
                .query_row(
                    "SELECT title, status, progress FROM kitsu_media_list WHERE kitsu_id = ?1",
                    params![id],
                    |row| Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?, row.get::<_, i64>(2)?)),
                )
                .optional()?;
            if let Some((title, status, progress)) = row {
                return Ok(Some(SyncedTitleMatch {
                    title,
                    status: map_kitsu_status(&status),
                    progress,
                }));
            }
        }

        Ok(None)
    }

    /// Deletes the local stub row for a title if it's still `pending` — used
    /// after the new-title toast is confirmed under a different (matched)
    /// title, so the raw scraped-title stub `ensure_anime_status` created
    /// doesn't stick around as an orphaned pending row forever. The status
    /// guard means this is a no-op if the row was already resolved some
    /// other way in the meantime.
    pub fn discard_pending_anime(&self, title: &str) -> rusqlite::Result<()> {
        let conn = self.conn.lock().expect("db mutex poisoned");
        conn.execute(
            "DELETE FROM anime_status WHERE title = ?1 AND status = ?2",
            params![title, STATUS_PENDING],
        )?;
        Ok(())
    }

    /// Looks up the AniList media id for a title (same normalized exact-match
    /// rule used elsewhere), so a local status change can be pushed upstream.
    pub fn find_anilist_id_by_title(&self, title: &str) -> rusqlite::Result<Option<i64>> {
        let conn = self.conn.lock().expect("db mutex poisoned");
        conn.query_row(
            "SELECT anilist_id FROM anilist_media_list WHERE norm_title(title) = ?1",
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
            "SELECT episodes FROM anilist_media_list WHERE norm_title(title) = ?1",
            params![normalize_title(title)],
            |row| row.get(0),
        )
        .optional()
        .map(|v: Option<Option<i64>>| v.flatten())
    }

    pub fn find_mal_episodes_total(&self, title: &str) -> rusqlite::Result<Option<i64>> {
        let conn = self.conn.lock().expect("db mutex poisoned");
        conn.query_row(
            "SELECT episodes FROM mal_media_list WHERE norm_title(title) = ?1",
            params![normalize_title(title)],
            |row| row.get(0),
        )
        .optional()
        .map(|v: Option<Option<i64>>| v.flatten())
    }

    pub fn find_kitsu_episodes_total(&self, title: &str) -> rusqlite::Result<Option<i64>> {
        let conn = self.conn.lock().expect("db mutex poisoned");
        conn.query_row(
            "SELECT episodes FROM kitsu_media_list WHERE norm_title(title) = ?1",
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
    ///
    /// `title_english`/`title_romaji` are `None` from a plain Edit-dialog save
    /// (which doesn't know them) and `Some` only from the new-title
    /// confirmation toast (which does, from the live AniList match) — the
    /// `COALESCE` in the `ON CONFLICT` clause means a `None` here never
    /// clobbers a value already known from an earlier confirm/sync.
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
        title_english: Option<&str>,
        title_romaji: Option<&str>,
        now: i64,
    ) -> rusqlite::Result<()> {
        let conn = self.conn.lock().expect("db mutex poisoned");
        // Resolve to whatever title is already stored for this anime (by
        // normalized match) before writing, same rationale as
        // `ensure_anime_status`: the caller's `title` here is whatever the
        // Edit dialog had on hand, which can be a differently-cased/
        // whitespaced scrape than the canonical `anime_status.title` row
        // for the same anime. Writing under the raw PK directly would
        // `ON CONFLICT(title)` miss that existing row and silently INSERT a
        // second, forked `anime_status` row for the same anime instead of
        // updating it — which then made status/progress/tags look like
        // they randomly changed or vanished, since later reads matching by
        // `norm_title` would join against whichever of the two rows won.
        let canonical_title: Option<String> = conn
            .query_row(
                "SELECT title FROM anime_status WHERE norm_title(title) = ?1",
                params![normalize_title(title)],
                |row| row.get(0),
            )
            .optional()?;
        let title = canonical_title.as_deref().unwrap_or(title);
        conn.execute(
            "INSERT INTO anime_status
                (title, status, progress_override, is_rewatching, rewatch_count, score, notes, started_at, completed_at, title_english, title_romaji, created_at, updated_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?12)
             ON CONFLICT(title) DO UPDATE SET
                 status = excluded.status,
                 progress_override = excluded.progress_override,
                 is_rewatching = excluded.is_rewatching,
                 rewatch_count = excluded.rewatch_count,
                 score = excluded.score,
                 notes = excluded.notes,
                 started_at = excluded.started_at,
                 completed_at = excluded.completed_at,
                 title_english = COALESCE(excluded.title_english, anime_status.title_english),
                 title_romaji = COALESCE(excluded.title_romaji, anime_status.title_romaji),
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
                title_english,
                title_romaji,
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
        let threshold = self.episode_complete_threshold()?;
        let conn = self.conn.lock().expect("db mutex poisoned");
        // Matched by normalized title, like every other existence/lookup
        // check in this file (see `ensure_anime_status`) — the Edit
        // dialog's `title` prop is whatever `get_anime_list` last returned
        // for this row, which can differ from the canonical stored
        // `anime_status.title` by case/whitespace/punctuation. An exact
        // match here used to silently return `None` (showing the dialog's
        // hard-coded defaults instead of the anime's real current state)
        // whenever that drift happened. The row's own canonical `s.title`
        // is returned rather than echoing back the caller's `title`, so a
        // subsequent `set_anime_details` call keyed off this result writes
        // to the same row instead of forking a new one.
        conn.query_row(
            "SELECT
                s.title,
                s.status,
                COALESCE(s.progress_override, (SELECT COUNT(*) FROM (SELECT w.episode FROM watch_events w WHERE norm_title(w.title) = norm_title(s.title) GROUP BY w.episode HAVING MAX(w.progress_percent) >=?2))),
                s.is_rewatching,
                s.rewatch_count,
                s.score,
                s.notes,
                s.started_at,
                s.completed_at,
                s.folder_path,
                s.alternative_titles,
                s.site_origin,
                s.title_english,
                s.title_romaji
             FROM anime_status s
             WHERE norm_title(s.title) = norm_title(?1)",
            params![title, threshold],
            |row| {
                Ok(AnimeDetails {
                    title: row.get(0)?,
                    status: row.get(1)?,
                    progress: row.get(2)?,
                    is_rewatching: row.get::<_, i64>(3)? != 0,
                    rewatch_count: row.get(4)?,
                    score: row.get(5)?,
                    notes: row.get(6)?,
                    started_at: row.get(7)?,
                    completed_at: row.get(8)?,
                    folder_path: row.get(9)?,
                    alternative_titles: row.get(10)?,
                    site_origin: row.get(11)?,
                    title_english: row.get(12)?,
                    title_romaji: row.get(13)?,
                })
            },
        )
        .optional()
    }

    /// Same as `get_anime_details`, but matched via `norm_title` against
    /// whatever raw/scraped title variant is on hand (e.g. a `/event`'s raw
    /// title, which can differ from `anime_status.title`'s canonical form by
    /// case/whitespace/punctuation) rather than requiring an exact match —
    /// used by the auto-watch-progress push to look up an already-tracked
    /// title's full detail row under its *actual* stored title.
    pub fn find_tracked_details(&self, title_hint: &str) -> rusqlite::Result<Option<AnimeDetails>> {
        let threshold = self.episode_complete_threshold()?;
        let conn = self.conn.lock().expect("db mutex poisoned");
        conn.query_row(
            "SELECT
                s.title,
                s.status,
                COALESCE(s.progress_override, (SELECT COUNT(*) FROM (SELECT w.episode FROM watch_events w WHERE norm_title(w.title) = norm_title(s.title) GROUP BY w.episode HAVING MAX(w.progress_percent) >=?2))),
                s.is_rewatching,
                s.rewatch_count,
                s.score,
                s.notes,
                s.started_at,
                s.completed_at,
                s.folder_path,
                s.alternative_titles,
                s.site_origin,
                s.title_english,
                s.title_romaji
             FROM anime_status s
             WHERE norm_title(s.title) = norm_title(?1)",
            params![title_hint, threshold],
            |row| {
                Ok(AnimeDetails {
                    title: row.get(0)?,
                    status: row.get(1)?,
                    progress: row.get(2)?,
                    is_rewatching: row.get::<_, i64>(3)? != 0,
                    rewatch_count: row.get(4)?,
                    score: row.get(5)?,
                    notes: row.get(6)?,
                    started_at: row.get(7)?,
                    completed_at: row.get(8)?,
                    folder_path: row.get(9)?,
                    alternative_titles: row.get(10)?,
                    site_origin: row.get(11)?,
                    title_english: row.get(12)?,
                    title_romaji: row.get(13)?,
                })
            },
        )
        .optional()
    }

    /// Library folders configured in Settings (add_library_folder /
    /// remove_library_folder / list_library_folders), scanned/watched by
    /// library.rs.
    pub fn add_library_folder(&self, path: &str, now: i64) -> rusqlite::Result<()> {
        let conn = self.conn.lock().expect("db mutex poisoned");
        conn.execute(
            "INSERT OR IGNORE INTO library_folders (path, added_at) VALUES (?1, ?2)",
            params![path, now],
        )?;
        Ok(())
    }

    pub fn remove_library_folder(&self, path: &str) -> rusqlite::Result<()> {
        let conn = self.conn.lock().expect("db mutex poisoned");
        conn.execute("DELETE FROM library_folders WHERE path = ?1", params![path])?;
        Ok(())
    }

    pub fn list_library_folders(&self) -> rusqlite::Result<Vec<String>> {
        let conn = self.conn.lock().expect("db mutex poisoned");
        let mut stmt = conn.prepare("SELECT path FROM library_folders ORDER BY added_at")?;
        let rows = stmt.query_map([], |row| row.get::<_, String>(0))?;
        rows.collect()
    }

    /// Sets (or clears, with None) the matched local folder for a title —
    /// used both by library.rs's matcher and by a manual "Change…" override
    /// from the edit dialog.
    pub fn set_anime_folder(&self, title: &str, folder_path: Option<&str>) -> rusqlite::Result<()> {
        let conn = self.conn.lock().expect("db mutex poisoned");
        conn.execute(
            "UPDATE anime_status SET folder_path = ?1 WHERE title = ?2",
            params![folder_path, title],
        )?;
        Ok(())
    }

    pub fn set_anime_alternative_titles(&self, title: &str, value: &str) -> rusqlite::Result<()> {
        let conn = self.conn.lock().expect("db mutex poisoned");
        conn.execute(
            "UPDATE anime_status SET alternative_titles = ?1 WHERE title = ?2",
            params![value, title],
        )?;
        Ok(())
    }

    /// (title, alternative_titles) for every row without a matched folder yet
    /// — feeds library::scan_once. Pending stub rows are excluded since they
    /// haven't been confirmed as tracked anime yet.
    pub fn unmatched_anime_titles(&self) -> rusqlite::Result<Vec<(String, String)>> {
        let conn = self.conn.lock().expect("db mutex poisoned");
        let mut stmt = conn.prepare(
            "SELECT title, alternative_titles FROM anime_status
             WHERE folder_path IS NULL AND status != ?1",
        )?;
        let rows = stmt.query_map(params![STATUS_PENDING], |row| {
            Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
        })?;
        rows.collect()
    }

    /// The matched folder + alternative titles for a single title, used by
    /// open_anime_folder/play_next_episode without needing the full
    /// AnimeDetails payload.
    pub fn get_anime_folder(&self, title: &str) -> rusqlite::Result<Option<String>> {
        let conn = self.conn.lock().expect("db mutex poisoned");
        conn.query_row(
            "SELECT folder_path FROM anime_status WHERE title = ?1",
            params![title],
            |row| row.get::<_, Option<String>>(0),
        )
        .optional()
        .map(|opt| opt.flatten())
    }

    /// Auto-refresh path: called from `/event` with the origin of the page
    /// that was just detected. Matched via normalized title (see the
    /// case-sensitive-PK gotcha) since the caller only has the raw scraped
    /// title or a synced snapshot's title, either of which can differ from
    /// the row's exact stored casing.
    pub fn update_site_origin(&self, title: &str, origin: &str) -> rusqlite::Result<()> {
        let conn = self.conn.lock().expect("db mutex poisoned");
        conn.execute(
            "UPDATE anime_status SET site_origin = ?1 WHERE norm_title(title) = norm_title(?2)",
            params![origin, title],
        )?;
        Ok(())
    }

    /// Manual override/bootstrap from the Edit dialog — exact-match, same as
    /// `set_anime_folder`, since callers here always pass an already-known
    /// row's exact title.
    pub fn set_site_origin(&self, title: &str, origin: Option<&str>) -> rusqlite::Result<()> {
        let conn = self.conn.lock().expect("db mutex poisoned");
        conn.execute(
            "UPDATE anime_status SET site_origin = ?1 WHERE title = ?2",
            params![origin, title],
        )?;
        Ok(())
    }

    /// The last known streaming-site origin for a single title, used by
    /// play_next_episode's "website" branch without needing the full
    /// AnimeDetails payload.
    pub fn get_site_origin(&self, title: &str) -> rusqlite::Result<Option<String>> {
        let conn = self.conn.lock().expect("db mutex poisoned");
        conn.query_row(
            "SELECT site_origin FROM anime_status WHERE title = ?1",
            params![title],
            |row| row.get::<_, Option<String>>(0),
        )
        .optional()
        .map(|opt| opt.flatten())
    }

    pub fn list_play_preferences(&self) -> rusqlite::Result<Vec<PlayPreference>> {
        let conn = self.conn.lock().expect("db mutex poisoned");
        let mut stmt = conn.prepare(
            "SELECT id, kind, home_url, webpage_mode, title_language, name FROM play_preferences ORDER BY id ASC",
        )?;
        let rows = stmt.query_map([], |row| {
            Ok(PlayPreference {
                id: row.get(0)?,
                kind: row.get(1)?,
                home_url: row.get(2)?,
                webpage_mode: row.get(3)?,
                title_language: row.get(4)?,
                name: row.get(5)?,
            })
        })?;
        rows.collect()
    }

    pub fn get_play_preference(&self, id: i64) -> rusqlite::Result<Option<PlayPreference>> {
        let conn = self.conn.lock().expect("db mutex poisoned");
        conn.query_row(
            "SELECT id, kind, home_url, webpage_mode, title_language, name FROM play_preferences WHERE id = ?1",
            params![id],
            |row| {
                Ok(PlayPreference {
                    id: row.get(0)?,
                    kind: row.get(1)?,
                    home_url: row.get(2)?,
                    webpage_mode: row.get(3)?,
                    title_language: row.get(4)?,
                    name: row.get(5)?,
                })
            },
        )
        .optional()
    }

    pub fn add_play_preference(
        &self,
        kind: &str,
        home_url: Option<&str>,
        webpage_mode: Option<&str>,
        title_language: Option<&str>,
        name: Option<&str>,
        created_at: i64,
    ) -> rusqlite::Result<i64> {
        let conn = self.conn.lock().expect("db mutex poisoned");
        conn.execute(
            "INSERT INTO play_preferences (kind, home_url, webpage_mode, title_language, name, created_at) VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
            params![kind, home_url, webpage_mode, title_language, name, created_at],
        )?;
        Ok(conn.last_insert_rowid())
    }

    pub fn remove_play_preference(&self, id: i64) -> rusqlite::Result<()> {
        let conn = self.conn.lock().expect("db mutex poisoned");
        conn.execute("DELETE FROM play_preferences WHERE id = ?1", params![id])?;
        conn.execute(
            "DELETE FROM provider_resolution_cache WHERE preference_id = ?1",
            params![id],
        )?;
        Ok(())
    }

    /// Records which search strategy actually worked for this preference
    /// (a dropdown click vs. an Enter-submit results-page click), learned
    /// from a real `matched_anime` resolution-feedback report rather than
    /// declared up front — see "Website Play Method" in CLAUDE.md. Site-
    /// level, not per-title: once learned it's reused for every anime
    /// played through this preference.
    pub fn set_play_preference_search_method(&self, id: i64, method: &str) -> rusqlite::Result<()> {
        let conn = self.conn.lock().expect("db mutex poisoned");
        conn.execute(
            "UPDATE play_preferences SET webpage_mode = ?2 WHERE id = ?1",
            params![id, method],
        )?;
        Ok(())
    }

    /// Records which title variant (canonical/English/Romaji) this
    /// preference's site actually recognizes in search, learned the same
    /// way as `set_play_preference_search_method` above.
    pub fn set_play_preference_title_language(&self, id: i64, language: &str) -> rusqlite::Result<()> {
        let conn = self.conn.lock().expect("db mutex poisoned");
        conn.execute(
            "UPDATE play_preferences SET title_language = ?2 WHERE id = ?1",
            params![id, language],
        )?;
        Ok(())
    }

    /// Manual escape hatch for both learned facts above — clears them back
    /// to `NULL` so the next play re-probes from scratch (e.g. after a
    /// site's search UI changes and the learned strategy stops working).
    pub fn reset_play_preference_detection(&self, id: i64) -> rusqlite::Result<()> {
        let conn = self.conn.lock().expect("db mutex poisoned");
        conn.execute(
            "UPDATE play_preferences SET webpage_mode = NULL, title_language = NULL WHERE id = ?1",
            params![id],
        )?;
        Ok(())
    }

    /// Reads a cached provider resolution for (title, preference), resolving
    /// to the canonical `anime_status.title` first (same normalized-lookup
    /// pattern as every other title-keyed read in this file). Returns `None`
    /// both when nothing is cached and when the row has failed
    /// `RESOLUTION_FAILURE_THRESHOLD` times in a row — either way, the
    /// caller should run full resolution rather than trust it.
    pub fn get_provider_resolution(
        &self,
        title: &str,
        preference_id: i64,
    ) -> rusqlite::Result<Option<ProviderResolution>> {
        let conn = self.conn.lock().expect("db mutex poisoned");
        let canonical = Self::resolve_canonical_title(&conn, title)?;
        conn.query_row(
            "SELECT provider_anime_key, episode_offset, confidence, last_verified_at, failure_count
             FROM provider_resolution_cache
             WHERE norm_title(title) = ?1 AND preference_id = ?2",
            params![normalize_title(&canonical), preference_id],
            |row| {
                Ok(ProviderResolution {
                    provider_anime_key: row.get(0)?,
                    episode_offset: row.get(1)?,
                    confidence: row.get(2)?,
                    last_verified_at: row.get(3)?,
                    failure_count: row.get(4)?,
                })
            },
        )
        .optional()
        .map(|opt| opt.filter(|r| r.failure_count < RESOLUTION_FAILURE_THRESHOLD))
    }

    /// Upserts a resolved (or re-verified) provider resolution, resetting
    /// `failure_count` — a successful resolution/verification always clears
    /// prior failures. Fields left `None` don't overwrite an existing
    /// non-null value for that column (a `matched_episode` feedback event,
    /// for instance, only knows `episode_offset`, not `provider_anime_key`).
    pub fn upsert_provider_resolution(
        &self,
        title: &str,
        preference_id: i64,
        provider_anime_key: Option<&str>,
        episode_offset: Option<i64>,
        confidence: &str,
        now: i64,
    ) -> rusqlite::Result<()> {
        let conn = self.conn.lock().expect("db mutex poisoned");
        let canonical = Self::resolve_canonical_title(&conn, title)?;
        conn.execute(
            "INSERT INTO provider_resolution_cache
                (title, preference_id, provider_anime_key, episode_offset, confidence, last_verified_at, failure_count)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, 0)
             ON CONFLICT(title, preference_id) DO UPDATE SET
                provider_anime_key = COALESCE(excluded.provider_anime_key, provider_resolution_cache.provider_anime_key),
                episode_offset = COALESCE(excluded.episode_offset, provider_resolution_cache.episode_offset),
                confidence = excluded.confidence,
                last_verified_at = excluded.last_verified_at,
                failure_count = 0",
            params![canonical, preference_id, provider_anime_key, episode_offset, confidence, now],
        )?;
        Ok(())
    }

    /// Marks a cached resolution invalid immediately (e.g. failed HTTP
    /// verification) rather than waiting for the failure threshold — used
    /// when the caller already knows for certain the cached mapping is dead.
    pub fn invalidate_provider_resolution(&self, title: &str, preference_id: i64) -> rusqlite::Result<()> {
        let conn = self.conn.lock().expect("db mutex poisoned");
        let canonical = Self::resolve_canonical_title(&conn, title)?;
        conn.execute(
            "UPDATE provider_resolution_cache SET failure_count = ?3
             WHERE norm_title(title) = ?1 AND preference_id = ?2",
            params![normalize_title(&canonical), preference_id, RESOLUTION_FAILURE_THRESHOLD],
        )?;
        Ok(())
    }

    /// Bumps a resolution's failure count by one (a `no_match` feedback
    /// event) — past `RESOLUTION_FAILURE_THRESHOLD`, subsequent reads treat
    /// the row as stale. Creates a fresh row (`failure_count = 1`,
    /// `confidence = 'unverified'`) when this is the very first failure for
    /// this (title, preference) pair — a plain `UPDATE` would silently match
    /// nothing here, dropping the failure instead of counting it, since a
    /// pair that has never succeeded has no cache row yet. Returns the new
    /// failure count so the caller can tell whether *this* call is the one
    /// that just crossed the threshold — `get_provider_resolution` alone
    /// can't answer that, since it returns `None` uniformly for both
    /// "nothing cached" and "cached but stale", collapsing the distinction
    /// the caller needs here.
    pub fn bump_resolution_failure(&self, title: &str, preference_id: i64) -> rusqlite::Result<i64> {
        let conn = self.conn.lock().expect("db mutex poisoned");
        let canonical = Self::resolve_canonical_title(&conn, title)?;
        conn.query_row(
            "INSERT INTO provider_resolution_cache
                (title, preference_id, provider_anime_key, episode_offset, confidence, last_verified_at, failure_count)
             VALUES (?1, ?2, NULL, NULL, 'unverified', NULL, 1)
             ON CONFLICT(title, preference_id) DO UPDATE SET
                failure_count = provider_resolution_cache.failure_count + 1
             RETURNING failure_count",
            params![canonical, preference_id],
            |row| row.get(0),
        )
    }

    /// Shared canonical-title resolution: falls back to the raw input title
    /// when no `anime_status` row matches yet (mirrors `canonical_tag_title`
    /// above) — a resolution can be written before the anime's own status
    /// row is fully settled (e.g. still `pending`).
    fn resolve_canonical_title(conn: &Connection, title: &str) -> rusqlite::Result<String> {
        let canonical: Option<String> = conn
            .query_row(
                "SELECT title FROM anime_status WHERE norm_title(title) = ?1",
                params![normalize_title(title)],
                |row| row.get(0),
            )
            .optional()?;
        Ok(canonical.unwrap_or_else(|| title.to_string()))
    }

    /// `anime_tags`' primary key is `(title, tag)` on the *raw* title, not a
    /// normalized one — so resolve to the canonical `anime_status.title`
    /// (same normalized-lookup pattern as `set_anime_details`/
    /// `ensure_anime_status`) before writing. Otherwise the same anime, if
    /// `add_anime_tag` were ever called with two differently-cased/
    /// whitespaced title strings (e.g. because the Anime List row's title
    /// drifted between reloads), could accumulate the *same* tag twice
    /// under two literal title spellings — both of which the normalized
    /// read in `get_anime_list` would then surface together, showing as a
    /// duplicate tag.
    fn canonical_tag_title(conn: &Connection, title: &str) -> rusqlite::Result<String> {
        let canonical: Option<String> = conn
            .query_row(
                "SELECT title FROM anime_status WHERE norm_title(title) = ?1",
                params![normalize_title(title)],
                |row| row.get(0),
            )
            .optional()?;
        Ok(canonical.unwrap_or_else(|| title.to_string()))
    }

    pub fn add_anime_tag(&self, title: &str, tag: &str) -> rusqlite::Result<()> {
        let conn = self.conn.lock().expect("db mutex poisoned");
        let title = Self::canonical_tag_title(&conn, title)?;
        conn.execute(
            "INSERT OR IGNORE INTO anime_tags (title, tag) VALUES (?1, ?2)",
            params![title, tag],
        )?;
        Ok(())
    }

    pub fn remove_anime_tag(&self, title: &str, tag: &str) -> rusqlite::Result<()> {
        let conn = self.conn.lock().expect("db mutex poisoned");
        // Matched by norm_title, deliberately removing *every* literal-title
        // spelling's copy of this tag for the anime rather than just the one
        // spelling the caller happens to have — that's what "remove this
        // tag" means from the user's perspective, and it also self-heals
        // any duplicate rows a pre-fix `add_anime_tag` call already created
        // under a different literal spelling.
        conn.execute(
            "DELETE FROM anime_tags WHERE norm_title(title) = norm_title(?1) AND tag = ?2",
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

    /// Reads `EPISODE_COMPLETE_THRESHOLD_KEY`, defaulting to
    /// `DEFAULT_EPISODE_COMPLETE_THRESHOLD` when unset. Called before
    /// locking `self.conn` in the progress-counting queries below (std
    /// `Mutex` isn't reentrant, and `get_config` takes its own lock).
    fn episode_complete_threshold(&self) -> rusqlite::Result<i64> {
        Ok(self
            .get_config(EPISODE_COMPLETE_THRESHOLD_KEY)?
            .and_then(|v| v.parse::<i64>().ok())
            .unwrap_or(DEFAULT_EPISODE_COMPLETE_THRESHOLD))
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

#[cfg(test)]
mod tests {
    use super::*;

    struct TempDb {
        db: Db,
        dir: std::path::PathBuf,
    }

    impl Drop for TempDb {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.dir);
        }
    }

    fn test_db() -> TempDb {
        let dir = std::env::temp_dir().join(format!("otakumesh-test-{}", uuid::Uuid::new_v4()));
        let db = Db::init(&dir);
        TempDb { db, dir }
    }

    fn insert_anilist_row(db: &Db, anilist_id: i64, title: &str, status: &str, progress: i64, episodes: Option<i64>) {
        let conn = db.conn.lock().unwrap();
        conn.execute(
            "INSERT INTO anilist_media_list (anilist_id, title, episodes, progress, status, synced_at)
             VALUES (?1, ?2, ?3, ?4, ?5, 0)",
            params![anilist_id, title, episodes, progress, status],
        )
        .unwrap();
    }

    fn insert_id_mapping(db: &Db, anilist_id: Option<i64>, mal_id: Option<i64>, kitsu_id: Option<i64>) {
        let conn = db.conn.lock().unwrap();
        conn.execute(
            "INSERT INTO id_mappings (anilist_id, mal_id, kitsu_id) VALUES (?1, ?2, ?3)",
            params![anilist_id, mal_id, kitsu_id],
        )
        .unwrap();
    }

    fn insert_mal_row(db: &Db, mal_id: i64, title: &str, status: &str, progress: i64, episodes: Option<i64>) {
        let conn = db.conn.lock().unwrap();
        conn.execute(
            "INSERT INTO mal_media_list (mal_id, title, episodes, progress, status, synced_at)
             VALUES (?1, ?2, ?3, ?4, ?5, 0)",
            params![mal_id, title, episodes, progress, status],
        )
        .unwrap();
    }

    fn insert_kitsu_row(
        db: &Db,
        kitsu_id: i64,
        entry_id: i64,
        title: &str,
        status: &str,
        progress: i64,
        episodes: Option<i64>,
    ) {
        let conn = db.conn.lock().unwrap();
        conn.execute(
            "INSERT INTO kitsu_media_list (kitsu_id, entry_id, title, episodes, progress, status, synced_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, 0)",
            params![kitsu_id, entry_id, title, episodes, progress, status],
        )
        .unwrap();
    }

    // Regression test for the false-positive "Sync Issues" bug: three sites
    // that all agree the title is Completed used to still get flagged as a
    // conflict purely because their cached episode totals disagreed (e.g.
    // 12/12 vs 11/11), which isn't something a local resolution can fix.
    #[test]
    fn sync_conflicts_ignores_episode_total_mismatch_when_all_completed() {
        let t = test_db();
        t.db
            .set_anime_status_with_progress("Dies Irae", STATUS_COMPLETED, 12, 0)
            .unwrap();
        insert_anilist_row(&t.db, 1, "Dies Irae", "COMPLETED", 12, Some(12));
        insert_mal_row(&t.db, 1, "Dies Irae", "completed", 11, Some(11));
        insert_kitsu_row(&t.db, 1, 100, "Dies Irae", "completed", 11, Some(11));

        let conflicts = t.db.get_sync_conflicts().unwrap();
        assert!(
            conflicts.is_empty(),
            "expected no conflict, got {} conflict(s)",
            conflicts.len()
        );
    }

    // A genuine status disagreement (not just a Completed/Completed episode
    // total quirk) must still be caught.
    #[test]
    fn sync_conflicts_flags_real_status_mismatch() {
        let t = test_db();
        t.db
            .set_anime_status_with_progress("Mushoku Tensei", STATUS_COMPLETED, 12, 0)
            .unwrap();
        insert_anilist_row(&t.db, 2, "Mushoku Tensei", "COMPLETED", 12, Some(12));
        insert_mal_row(&t.db, 2, "Mushoku Tensei", "watching", 11, Some(12));

        let conflicts = t.db.get_sync_conflicts().unwrap();
        assert_eq!(conflicts.len(), 1);
        assert_eq!(conflicts[0].title, "Mushoku Tensei");
    }

    // A real, non-Completed progress disagreement must still be caught too
    // (the all_completed carve-out must not swallow this case).
    #[test]
    fn sync_conflicts_flags_progress_mismatch_when_not_completed() {
        let t = test_db();
        t.db
            .set_anime_status_with_progress("High School DxD HERO", STATUS_WATCHING, 5, 0)
            .unwrap();
        insert_anilist_row(&t.db, 3, "High School DxD HERO", "CURRENT", 8, Some(12));

        let conflicts = t.db.get_sync_conflicts().unwrap();
        assert_eq!(conflicts.len(), 1);
    }

    // Regression test: a title matched on AniList (which takes display
    // priority) but whose episode total is unknown there (e.g. still
    // airing, AniList hasn't published a final count) must still show the
    // total from a lower-priority site (MAL here, matched only via the
    // Fribb id_mappings cross-reference, not by title text) instead of
    // being stuck showing "?" forever.
    #[test]
    fn get_anime_list_backfills_episodes_total_from_lower_priority_site() {
        let t = test_db();
        insert_anilist_row(&t.db, 10, "Test Show", "CURRENT", 9, None);
        insert_mal_row(&t.db, 20, "Totally Different MAL Title", "watching", 9, Some(24));
        insert_id_mapping(&t.db, Some(10), Some(20), None);

        let list = t.db.get_anime_list().unwrap();
        let entry = list.iter().find(|e| e.title == "Test Show").expect("entry present");
        assert_eq!(entry.episodes_total, Some(24));
    }

    // Regression test: a title whose Fribb id_mappings row has no MAL/Kitsu
    // cross-reference (a real coverage gap, confirmed for a real anime) used
    // to show as unmatched on MAL/Kitsu even when it genuinely was on both
    // real lists, because the title-fallback pass compared MAL's/Kitsu's
    // Romaji-only title string against the local/AniList English title —
    // strings normalize_title() can't bridge since it only folds
    // case/whitespace/punctuation, not translate between languages.
    // get_anime_list must also index by the AniList-known Romaji variant
    // (already stored on the entry via anilist_media_list.title_romaji) so
    // this still matches.
    #[test]
    fn get_anime_list_matches_mal_and_kitsu_via_romaji_title_when_id_mapping_missing() {
        let t = test_db();
        {
            let conn = t.db.conn.lock().unwrap();
            conn.execute(
                "INSERT INTO anilist_media_list (anilist_id, title, title_romaji, progress, status, synced_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, 0)",
                params![
                    196218,
                    "The Frontier Lord Begins with Zero Subjects",
                    "Ryoumin 0-Nin Start no Henkyou Ryoushu-sama",
                    8,
                    "CURRENT",
                ],
            )
            .unwrap();
        }
        insert_mal_row(&t.db, 62078, "Ryoumin 0-nin Start no Henkyou Ryoushu-sama", "watching", 9, None);
        insert_kitsu_row(&t.db, 50049, 1, "Ryoumin 0-Nin Start no Henkyou Ryoushu-sama", "current", 9, None);
        // Deliberately no insert_id_mapping call — this is the coverage gap.

        let list = t.db.get_anime_list().unwrap();
        assert_eq!(list.len(), 1, "MAL/Kitsu rows must merge into the one AniList entry, not create duplicates");
        let entry = &list[0];
        assert_eq!(entry.title, "The Frontier Lord Begins with Zero Subjects");
        assert!(entry.mal_matched, "expected MAL to match via the Romaji title fallback");
        assert!(entry.kitsu_matched, "expected Kitsu to match via the Romaji title fallback");
    }

    // Regression test: get_anime_list's primary pass reads status/tags for a
    // watch_events row by joining against anime_status by title — a tag
    // added under the canonical (e.g. AniList-matched) title previously went
    // missing from the list view whenever that title differed even slightly
    // (trailing period, case) from what the extension actually scraped into
    // watch_events, since the join used a raw string comparison instead of
    // `norm_title()`. The tag was never actually deleted, just silently
    // unjoined — this is the "tags get removed" symptom reported by the
    // user.
    #[test]
    fn get_anime_list_finds_tags_and_status_despite_title_punctuation_mismatch() {
        let t = test_db();
        t.db.set_anime_status("Tagged Show.", STATUS_WATCHING, 0).unwrap();
        t.db.add_anime_tag("Tagged Show.", "WatchV1").unwrap();

        t.db
            .insert_watch_event(
                &WatchEventRecord {
                    title: "Tagged Show".to_string(),
                    episode: Some(1),
                    progress_percent: 50,
                    url: "https://example.com".to_string(),
                    detected_at: 0,
                },
                0,
            )
            .unwrap();

        let list = t.db.get_anime_list().unwrap();
        let entry = list.iter().find(|e| e.title == "Tagged Show").expect("entry present");
        assert_eq!(entry.status, STATUS_WATCHING);
        assert_eq!(entry.tags, vec!["WatchV1".to_string()]);
    }

    // Regression test: an Edit-dialog save (progress_override) must be
    // reflected in get_anime_list immediately, even for a title matched to a
    // stale AniList snapshot — previously the AniList merge pass overwrote
    // episodes_watched unconditionally, so an edit only became visible after
    // the background push job re-synced AniList's own snapshot.
    #[test]
    fn get_anime_list_prefers_local_override_over_stale_anilist_snapshot() {
        let t = test_db();
        t.db
            .insert_watch_event(
                &WatchEventRecord {
                    title: "Override Show".to_string(),
                    episode: Some(1),
                    progress_percent: 90,
                    url: "https://example.com".to_string(),
                    detected_at: 0,
                },
                0,
            )
            .unwrap();
        t.db
            .replace_anilist_media_list(
                &[AnilistMediaListRow {
                    anilist_id: 1,
                    title: "Override Show".to_string(),
                    title_english: None,
                    title_romaji: None,
                    cover_image: None,
                    episodes: Some(24),
                    format: None,
                    season: None,
                    season_year: None,
                    score: None,
                    progress: 3,
                    status: STATUS_WATCHING.to_string(),
                    aired_episodes: None,
                }],
                0,
            )
            .unwrap();

        t.db
            .set_anime_details(
                "Override Show",
                STATUS_WATCHING,
                10,
                false,
                0,
                None,
                "",
                None,
                None,
                None,
                None,
                0,
            )
            .unwrap();

        let list = t.db.get_anime_list().unwrap();
        let entry = list.iter().find(|e| e.title == "Override Show").expect("entry present");
        assert_eq!(entry.episodes_watched, 10);
        assert!(entry.anilist_matched);
    }

    // Regression test for the Kitsu duplicate-entry bug: an entry already in
    // the library must be found by Kitsu's own media id even when the title
    // text doesn't match (e.g. the local row's title came from AniList's
    // romaji hit), so save_anime_details doesn't attempt to create a second
    // entry and get "already been taken" back from Kitsu.
    #[test]
    fn find_kitsu_entry_by_media_id_matches_regardless_of_title() {
        let t = test_db();
        insert_kitsu_row(&t.db, 42, 999, "Some Kitsu Title", "current", 3, Some(12));

        assert_eq!(t.db.find_kitsu_entry_by_media_id(42).unwrap(), Some(999));
        assert_eq!(t.db.find_kitsu_entry_by_media_id(9999).unwrap(), None);
        // Title-based lookup still works as the fallback path for entries
        // that were never resolved to a Kitsu media id.
        assert_eq!(t.db.find_kitsu_entry_by_title("Some Kitsu Title").unwrap(), Some(999));
    }

    // Regression case: a site's own scraped title ("Show II") and AniList's
    // title for the same sequel ("Show Season 2") can differ too much for
    // norm_title()'s punctuation/whitespace folding to bridge — but the
    // AniList id a live search resolves to is authoritative regardless of
    // title wording, so `find_synced_title_by_ids` must still find the
    // user's already-synced snapshot row by that id alone.
    #[test]
    fn find_synced_title_by_ids_matches_despite_title_wording_drift() {
        let t = test_db();
        insert_anilist_row(&t.db, 555, "Show Season 2", "CURRENT", 7, Some(12));

        let found = t.db.find_synced_title_by_ids(Some(555), None, None).unwrap().unwrap();
        assert_eq!(found.title, "Show Season 2");
        assert_eq!(found.progress, 7);

        // No id at all, or an id that matches nothing on any site, is None
        // rather than a false positive.
        assert!(t.db.find_synced_title_by_ids(None, None, None).unwrap().is_none());
        assert!(t.db.find_synced_title_by_ids(Some(9999), None, None).unwrap().is_none());
    }

    #[test]
    fn discard_pending_anime_only_deletes_pending_rows() {
        let t = test_db();
        assert!(t.db.ensure_anime_status("New Show", 0).unwrap());
        t.db.discard_pending_anime("New Show").unwrap();
        assert!(t.db.get_anime_details("New Show").unwrap().is_none());

        // Must not delete a row that's been resolved to a real status in the
        // meantime — the guard is there specifically to avoid destroying
        // real data if this is ever called late.
        t.db.set_anime_status("Confirmed Show", STATUS_WATCHING, 0).unwrap();
        t.db.discard_pending_anime("Confirmed Show").unwrap();
        assert!(t.db.get_anime_details("Confirmed Show").unwrap().is_some());
    }

    // Regression test: a title already tracked as e.g. Currently Watching
    // must not re-trigger the "add this anime?" confirmation just because a
    // fresh scrape rendered a typographic character (curly vs. straight
    // apostrophe) differently than the stored row — see normalize_title's
    // doc comment for the real-world case this came from.
    #[test]
    fn normalize_title_folds_typographic_punctuation() {
        let t = test_db();
        t.db.set_anime_status("Maid\u{2019}s Tale", STATUS_WATCHING, 0).unwrap();

        assert!(!t.db.ensure_anime_status("Maid's Tale", 0).unwrap());
        assert!(t.db.title_is_tracked("Maid's Tale").unwrap());
    }

    // A canonical (e.g. AniList-matched) title ending in a period shouldn't
    // be treated as a different anime than the same title without one — a
    // streaming site's scraped <title> tag commonly drops trailing
    // punctuation a synced snapshot title keeps, or vice versa.
    #[test]
    fn normalize_title_strips_trailing_period() {
        assert_eq!(normalize_title("Anime Title."), normalize_title("Anime Title"));
        assert_eq!(normalize_title("Ms. Robot"), "ms. robot");
    }

    // Regression test: watch_events are always inserted under the raw
    // scraped title, but anime_status.title can end up set to a differently
    // -punctuated canonical title (see `find_synced_title_match` in
    // pairing.rs, which rewrites it to the matched snapshot's own title
    // string). Progress computation joins the two tables by title, so it
    // must tolerate that difference via `norm_title()` rather than a raw
    // string comparison — previously it didn't, silently freezing local
    // progress at 0 for any title whose canonical form diverged even
    // slightly (trailing period, case, etc.) from what the extension
    // actually scraped.
    #[test]
    fn episode_progress_counts_watch_events_despite_title_punctuation_mismatch() {
        let t = test_db();
        t.db.set_anime_status("Anime Title.", STATUS_WATCHING, 0).unwrap();

        t.db
            .insert_watch_event(
                &WatchEventRecord {
                    title: "Anime Title".to_string(),
                    episode: Some(1),
                    progress_percent: 90,
                    url: "https://example.com".to_string(),
                    detected_at: 0,
                },
                0,
            )
            .unwrap();

        let details = t.db.get_anime_details("Anime Title.").unwrap().unwrap();
        assert_eq!(details.progress, 1);
    }

    // An episode should only count toward local progress once a watch event
    // reports playback at or past the configured completion threshold
    // (default 85%) — a handful of early low-percent ticks right after the
    // episode starts shouldn't bump progress immediately.
    #[test]
    fn episode_progress_only_counts_past_completion_threshold() {
        let t = test_db();
        t.db.set_anime_status("Threshold Show", STATUS_WATCHING, 0).unwrap();

        let insert = |episode: u32, percent: u32| {
            t.db
                .insert_watch_event(
                    &WatchEventRecord {
                        title: "Threshold Show".to_string(),
                        episode: Some(episode),
                        progress_percent: percent,
                        url: "https://example.com".to_string(),
                        detected_at: 0,
                    },
                    0,
                )
                .unwrap();
        };

        insert(1, 20);
        insert(1, 90); // episode 1 eventually crosses the threshold
        insert(2, 40); // episode 2 never does

        let details = t.db.get_anime_details("Threshold Show").unwrap().unwrap();
        assert_eq!(details.progress, 1);
    }

    // Regression test for "editing an anime sometimes changes/loses its
    // status": `set_anime_details` used to write via the raw `title` PK's
    // `ON CONFLICT`, so an Edit-dialog save under a title that differed
    // even slightly (case/whitespace) from the canonical `anime_status.title`
    // row forked a brand-new row instead of updating the existing one —
    // leaving two rows for the same anime, whichever the next read joined
    // against effectively "randomly" winning. It must resolve to the
    // existing row by normalized title first.
    #[test]
    fn set_anime_details_updates_existing_row_despite_title_drift() {
        let t = test_db();
        t.db.set_anime_status("Drifted Title.", STATUS_WATCHING, 0).unwrap();

        t.db
            .set_anime_details(
                "drifted title", // different case, no trailing period
                STATUS_COMPLETED,
                12,
                false,
                1,
                Some(90.0),
                "great show",
                None,
                None,
                None,
                None,
                1,
            )
            .unwrap();

        let count: i64 = t
            .db
            .conn
            .lock()
            .unwrap()
            .query_row("SELECT COUNT(*) FROM anime_status", [], |row| row.get(0))
            .unwrap();
        assert_eq!(count, 1, "edit must update the existing row, not fork a second one");

        let details = t.db.get_anime_details("Drifted Title.").unwrap().unwrap();
        assert_eq!(details.status, STATUS_COMPLETED);
        assert_eq!(details.progress, 12);
        assert_eq!(details.notes, "great show");
    }

    // Companion regression test: `get_anime_details` (used to prefill the
    // Edit dialog) must find the real existing row even when called with a
    // title that differs from the canonical stored spelling — previously an
    // exact match silently returned None, which showed the dialog's
    // hard-coded defaults (plan_to_watch, 0 progress, unscored) instead of
    // the anime's actual current state.
    #[test]
    fn get_anime_details_finds_row_despite_title_drift() {
        let t = test_db();
        t.db
            .set_anime_details(
                "Canonical Title",
                STATUS_WATCHING,
                4,
                false,
                0,
                Some(75.0),
                "notes here",
                None,
                None,
                None,
                None,
                0,
            )
            .unwrap();

        let details = t.db.get_anime_details("canonical title ").unwrap();
        assert!(details.is_some(), "must find the row despite case/whitespace drift");
        let details = details.unwrap();
        assert_eq!(details.title, "Canonical Title", "must return the canonical stored title");
        assert_eq!(details.status, STATUS_WATCHING);
        assert_eq!(details.score, Some(75.0));
    }

    // Regression test for "an anime can end up with the same tag twice":
    // `anime_tags`' primary key is (title, tag) on the *raw* title, so
    // adding the same tag under two literal spellings of the same anime
    // (e.g. because the Anime List row's title drifted between reloads)
    // used to create two rows that `get_anime_list`'s norm_title-based tags
    // lookup would then surface together as a visible duplicate. Adding
    // must resolve to whichever spelling is already canonical.
    #[test]
    fn add_anime_tag_does_not_duplicate_across_title_spelling_drift() {
        let t = test_db();
        t.db.set_anime_status("Duplicate Tag Show", STATUS_WATCHING, 0).unwrap();

        t.db.add_anime_tag("Duplicate Tag Show", "Favorite").unwrap();
        t.db.add_anime_tag("duplicate tag show", "Favorite").unwrap(); // drifted spelling

        t.db
            .insert_watch_event(
                &WatchEventRecord {
                    title: "Duplicate Tag Show".to_string(),
                    episode: Some(1),
                    progress_percent: 90,
                    url: "https://example.com".to_string(),
                    detected_at: 0,
                },
                0,
            )
            .unwrap();

        let list = t.db.get_anime_list().unwrap();
        let entry = list
            .iter()
            .find(|e| e.title == "Duplicate Tag Show")
            .expect("entry present");
        assert_eq!(entry.tags, vec!["Favorite".to_string()], "tag must not appear twice");
    }

    // Companion regression test: removing a tag must also match by
    // normalized title, so it actually removes a tag that was added under a
    // differently-spelled (but same-anime) title rather than silently
    // no-op'ing on an exact-match miss.
    #[test]
    fn remove_anime_tag_matches_despite_title_drift() {
        let t = test_db();
        t.db.set_anime_status("Removable Tag Show", STATUS_WATCHING, 0).unwrap();
        t.db.add_anime_tag("Removable Tag Show", "Temp").unwrap();

        t.db.remove_anime_tag("removable tag show", "Temp").unwrap();

        let count: i64 = t
            .db
            .conn
            .lock()
            .unwrap()
            .query_row("SELECT COUNT(*) FROM anime_tags", [], |row| row.get(0))
            .unwrap();
        assert_eq!(count, 0);
    }

    // Regression guard: watch_events has no pruning and grows unbounded (one
    // row per ~15s tick while watching, per its own doc comment above). The
    // norm_title() rewrite of get_anime_list()'s title comparisons (needed to
    // fix the edit-dialog title-drift bug — see
    // get_anime_list_finds_tags_and_status_despite_title_punctuation_mismatch
    // above) replaced a cheap raw `=` with a per-row normalize_title() call in
    // two correlated subqueries plus the GROUP BY; without an index those
    // subqueries are a full scan of the whole table per outer row, so this
    // seeds a realistically large watch_events table (many titles, many
    // ticks each) and asserts get_anime_list() still completes quickly —
    // guards against ever losing the norm_title() expression index below
    // this table's CREATE TABLE, or reintroducing an unindexed full-scan
    // pattern here.
    #[test]
    fn get_anime_list_stays_fast_with_large_watch_events_table() {
        let t = test_db();
        {
            // Batched in one transaction: insert_watch_event's per-call commit
            // is realistic for the real ~15s-interval tick rate but makes a
            // 20,000-row synthetic seed needlessly slow here.
            let mut conn = t.db.conn.lock().unwrap();
            let tx = conn.transaction().unwrap();
            for show in 0..100 {
                let title = format!("Perf Test Show {show}");
                for tick in 0..200i64 {
                    tx.execute(
                        "INSERT INTO watch_events (title, episode, progress_percent, url, detected_at, received_at)
                         VALUES (?1, ?2, ?3, ?4, ?5, 0)",
                        params![title, (tick / 20) + 1, (tick % 20) * 5, "https://example.com", tick],
                    )
                    .unwrap();
                }
            }
            tx.commit().unwrap();
        }

        let started = std::time::Instant::now();
        let list = t.db.get_anime_list().unwrap();
        let elapsed = started.elapsed();

        assert_eq!(list.len(), 100);
        assert!(
            elapsed.as_millis() < 2000,
            "get_anime_list took {elapsed:?} for 20,000 watch_events rows across 100 titles \
             — likely an unindexed full-scan regression in the norm_title() comparisons"
        );
    }

    // watch_event_urls_for_title (feeds the "URL Auto Learner" webpage play
    // mode): one row per distinct episode, latest url by detected_at, and
    // episode-less ticks excluded.
    #[test]
    fn watch_event_urls_for_title_dedups_per_episode_and_picks_latest() {
        let t = test_db();
        for (episode, url, detected_at) in [
            (Some(1), "https://example.com/ep-1-old", 100),
            (Some(1), "https://example.com/ep-1", 200),
            (Some(2), "https://example.com/ep-2", 300),
            (None, "https://example.com/no-episode", 400),
        ] {
            t.db
                .insert_watch_event(
                    &WatchEventRecord {
                        title: "Url Show".to_string(),
                        episode,
                        progress_percent: 50,
                        url: url.to_string(),
                        detected_at,
                    },
                    0,
                )
                .unwrap();
        }

        let mut rows = t.db.watch_event_urls_for_title("Url Show").unwrap();
        rows.sort_by_key(|(ep, _, _)| *ep);
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0], (1, "https://example.com/ep-1".to_string(), 200));
        assert_eq!(rows[1], (2, "https://example.com/ep-2".to_string(), 300));
    }

    #[test]
    fn watch_event_urls_for_title_is_isolated_by_norm_title() {
        let t = test_db();
        t.db
            .insert_watch_event(
                &WatchEventRecord {
                    title: "Show A".to_string(),
                    episode: Some(1),
                    progress_percent: 50,
                    url: "https://example.com/a-1".to_string(),
                    detected_at: 0,
                },
                0,
            )
            .unwrap();
        t.db
            .insert_watch_event(
                &WatchEventRecord {
                    title: "Show B".to_string(),
                    episode: Some(1),
                    progress_percent: 50,
                    url: "https://example.com/b-1".to_string(),
                    detected_at: 0,
                },
                0,
            )
            .unwrap();

        let rows = t.db.watch_event_urls_for_title("Show A").unwrap();
        assert_eq!(rows, vec![(1, "https://example.com/a-1".to_string(), 0)]);
    }

    // seed_watch_event_url's whole reason to exist: progress_percent = 0 must
    // be visible to watch_event_urls_for_title but must never count toward
    // "episode watched" in get_anime_list/get_anime_details.
    #[test]
    fn seed_watch_event_url_is_visible_but_never_counts_as_watched() {
        let t = test_db();
        t.db
            .seed_watch_event_url("Seeded Show", 5, "https://example.com/ep-5", 1000, 1000)
            .unwrap();

        let rows = t.db.watch_event_urls_for_title("Seeded Show").unwrap();
        assert_eq!(rows, vec![(5, "https://example.com/ep-5".to_string(), 1000)]);

        let list = t.db.get_anime_list().unwrap();
        let entry = list.iter().find(|e| e.title == "Seeded Show");
        assert!(
            entry.map(|e| e.episodes_watched).unwrap_or(0) == 0,
            "a manually-seeded URL must not count as a watched episode"
        );
    }

    #[test]
    fn provider_resolution_cache_roundtrips_and_resolves_canonical_title() {
        let t = test_db();
        t.db.set_anime_status("Resolution Show", STATUS_WATCHING, 0).unwrap();

        assert!(t.db.get_provider_resolution("Resolution Show", 1).unwrap().is_none());

        t.db
            .upsert_provider_resolution(
                "resolution show", // drifted spelling, must resolve to canonical row
                1,
                Some("https://example.com/anime/resolution-show"),
                Some(12),
                "exact_title",
                1000,
            )
            .unwrap();

        let cached = t.db.get_provider_resolution("Resolution Show", 1).unwrap().unwrap();
        assert_eq!(cached.provider_anime_key.as_deref(), Some("https://example.com/anime/resolution-show"));
        assert_eq!(cached.episode_offset, Some(12));
        assert_eq!(cached.confidence, "exact_title");
        assert_eq!(cached.failure_count, 0);
    }

    #[test]
    fn provider_resolution_cache_is_isolated_per_title_and_preference() {
        let t = test_db();
        t.db.set_anime_status("Show A", STATUS_WATCHING, 0).unwrap();
        t.db.set_anime_status("Show B", STATUS_WATCHING, 0).unwrap();

        t.db.upsert_provider_resolution("Show A", 1, Some("key-a-1"), None, "exact_title", 1000).unwrap();
        t.db.upsert_provider_resolution("Show A", 2, Some("key-a-2"), None, "exact_title", 1000).unwrap();
        t.db.upsert_provider_resolution("Show B", 1, Some("key-b-1"), None, "exact_title", 1000).unwrap();

        assert_eq!(
            t.db.get_provider_resolution("Show A", 1).unwrap().unwrap().provider_anime_key.as_deref(),
            Some("key-a-1")
        );
        assert_eq!(
            t.db.get_provider_resolution("Show A", 2).unwrap().unwrap().provider_anime_key.as_deref(),
            Some("key-a-2")
        );
        assert_eq!(
            t.db.get_provider_resolution("Show B", 1).unwrap().unwrap().provider_anime_key.as_deref(),
            Some("key-b-1")
        );
    }

    // Past RESOLUTION_FAILURE_THRESHOLD consecutive no_match/failed-verify
    // outcomes, a cached row must stop being trusted so play_next_episode
    // re-resolves instead of retrying a mapping that's stopped working.
    #[test]
    fn provider_resolution_past_failure_threshold_reads_as_none() {
        let t = test_db();
        t.db.set_anime_status("Flaky Show", STATUS_WATCHING, 0).unwrap();
        t.db.upsert_provider_resolution("Flaky Show", 1, Some("key"), None, "exact_title", 1000).unwrap();

        for _ in 0..(RESOLUTION_FAILURE_THRESHOLD - 1) {
            t.db.bump_resolution_failure("Flaky Show", 1).unwrap();
            assert!(
                t.db.get_provider_resolution("Flaky Show", 1).unwrap().is_some(),
                "must stay valid below the failure threshold"
            );
        }
        t.db.bump_resolution_failure("Flaky Show", 1).unwrap();
        assert!(
            t.db.get_provider_resolution("Flaky Show", 1).unwrap().is_none(),
            "must be treated as stale once failures reach the threshold"
        );

        // A fresh successful resolution clears the failure count again.
        t.db.upsert_provider_resolution("Flaky Show", 1, Some("key2"), None, "exact_title", 2000).unwrap();
        assert!(t.db.get_provider_resolution("Flaky Show", 1).unwrap().is_some());
    }

    // A title+preference pair's very first-ever failure has no cache row
    // yet — bump_resolution_failure must create one (failure_count = 1)
    // rather than silently no-op like a plain UPDATE would.
    #[test]
    fn bump_resolution_failure_creates_row_on_first_call() {
        let t = test_db();
        t.db.set_anime_status("Brand New Show", STATUS_WATCHING, 0).unwrap();

        let count = t.db.bump_resolution_failure("Brand New Show", 1).unwrap();
        assert_eq!(count, 1, "first-ever failure must count, not be dropped");

        for _ in 0..(RESOLUTION_FAILURE_THRESHOLD - 1) {
            t.db.bump_resolution_failure("Brand New Show", 1).unwrap();
        }
        assert!(
            t.db.get_provider_resolution("Brand New Show", 1).unwrap().is_none(),
            "must cross the threshold from a cold start, same as a pair with prior history"
        );
    }

    #[test]
    fn play_preference_search_method_and_title_language_round_trip() {
        let t = test_db();
        let id = t
            .db
            .add_play_preference("webpage", Some("https://example.com"), None, None, None, 1000)
            .unwrap();

        t.db.set_play_preference_search_method(id, "enter_click").unwrap();
        t.db.set_play_preference_title_language(id, "english").unwrap();
        let pref = t.db.get_play_preference(id).unwrap().unwrap();
        assert_eq!(pref.webpage_mode.as_deref(), Some("enter_click"));
        assert_eq!(pref.title_language.as_deref(), Some("english"));

        t.db.reset_play_preference_detection(id).unwrap();
        let pref = t.db.get_play_preference(id).unwrap().unwrap();
        assert_eq!(pref.webpage_mode, None);
        assert_eq!(pref.title_language, None);
    }

    #[test]
    fn invalidate_provider_resolution_forces_immediate_staleness() {
        let t = test_db();
        t.db.set_anime_status("Invalidated Show", STATUS_WATCHING, 0).unwrap();
        t.db.upsert_provider_resolution("Invalidated Show", 1, Some("key"), None, "exact_title", 1000).unwrap();
        assert!(t.db.get_provider_resolution("Invalidated Show", 1).unwrap().is_some());

        t.db.invalidate_provider_resolution("Invalidated Show", 1).unwrap();
        assert!(t.db.get_provider_resolution("Invalidated Show", 1).unwrap().is_none());
    }
}

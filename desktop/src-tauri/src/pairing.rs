use crate::anilist;
use crate::db::{
    AnimeDetails, Db, WatchEventRecord, ANILIST_ACCESS_TOKEN_KEY, ANILIST_TOKEN_EXPIRES_AT_KEY,
    ANILIST_USERNAME_KEY, ANILIST_USER_ID_KEY, MAL_ACCESS_TOKEN_KEY, MAL_CLIENT_ID_KEY,
    MAL_REFRESH_TOKEN_KEY, MAL_TOKEN_EXPIRES_AT_KEY, MAL_USERNAME_KEY, STATUS_IGNORED, STATUS_PENDING,
};
use crate::episode_label;
use crate::jobs::{JobKind, JobQueue};
use crate::mal;
use crate::push_anime_details;
use axum::{
    extract::{Query, State},
    http::StatusCode,
    response::{Html, IntoResponse},
    routing::{get, post},
    Json, Router,
};
use serde::{Deserialize, Serialize};
use std::{
    collections::HashMap,
    fs,
    path::Path,
    sync::{
        atomic::{AtomicI64, Ordering},
        Arc, Mutex,
    },
    time::{SystemTime, UNIX_EPOCH},
};
use tauri::{AppHandle, Emitter};
use uuid::Uuid;

#[derive(Clone)]
pub struct AppState {
    pub pairing: PairingState,
    pub db: Db,
    pub app_handle: AppHandle,
    pub mal_pending: MalPendingState,
    pub tick_cache: TickMatchCache,
    pub pending_search: PendingSearchState,
    pub jobs: JobQueue,
}

/// Caches the outcome of a live AniList search triggered by a watch-tick for
/// a not-yet-tracked title, so the sidebar's ~5s ticks don't re-search
/// AniList every time while a new, still-unconfirmed title is playing.
#[derive(Clone)]
pub struct TickMatchCache(Arc<Mutex<HashMap<String, Option<String>>>>);

impl TickMatchCache {
    pub fn new() -> Self {
        Self(Arc::new(Mutex::new(HashMap::new())))
    }

    async fn lookup_or_search(&self, title: &str) -> Option<String> {
        {
            let cache = self.0.lock().expect("tick cache mutex poisoned");
            if let Some(cached) = cache.get(title) {
                return cached.clone();
            }
        }
        let display = anilist::find_best_match(title)
            .await
            .unwrap_or_else(|e| {
                eprintln!("OtakuMesh: live AniList search failed for tick title '{title}': {e}");
                None
            })
            .map(|m| m.english_title.unwrap_or(m.romaji_title));
        self.0
            .lock()
            .expect("tick cache mutex poisoned")
            .insert(title.to_string(), display.clone());
        display
    }
}

/// The client id + PKCE verifier for a MAL authorization request that's in
/// flight, held between `start_mal_pairing` issuing the authorize URL and the
/// `/mal/callback` route redeeming the resulting code.
#[derive(Clone)]
pub struct MalPendingAuth {
    pub client_id: String,
    pub code_verifier: String,
}

#[derive(Clone)]
pub struct MalPendingState(Arc<Mutex<Option<MalPendingAuth>>>);

impl MalPendingState {
    pub fn new() -> Self {
        Self(Arc::new(Mutex::new(None)))
    }

    pub fn set(&self, auth: MalPendingAuth) {
        *self.0.lock().expect("mal pending mutex poisoned") = Some(auth);
    }

    pub fn take(&self) -> Option<MalPendingAuth> {
        self.0.lock().expect("mal pending mutex poisoned").take()
    }
}

/// A single in-flight "website" Play Method request: `play_next_episode`
/// (lib.rs) sets this right before opening the anime's site origin in the
/// user's real browser. Two sequential stages, each consumed by a
/// different page load of the extension's content script (which runs on
/// every page load, any site): stage 1 (`Search`) fires on the homepage
/// load and hands over the title variants to fill/click a search result;
/// if an episode target is known, the record survives that first take
/// (just advances to `Episode`) instead of being cleared, so stage 2 fires
/// on the *next* page load — the anime's detail page the search-result
/// click navigates to — and hands over the target episode number to
/// find/click there. Single-slot and short-lived (see
/// `PENDING_SEARCH_TTL_SECS`) since only one such action is ever in flight
/// at a time; a fresh `set()` simply replaces whatever was pending before.
/// Which client-side flow the extension should run for a "webpage" play
/// preference is no longer chosen up front — it's discovered at runtime by
/// content.ts (dropdown-wait, falling back to Enter-submit when nothing
/// appears in time) and only remembered afterwards as an optional wait-time
/// hint. See "Auto-detect webpage play strategy" in CLAUDE.md.
/// `url_template` opens never touch `PendingSearchState` at all *except* to
/// arm the terminal `Verify` stage directly (see `set_at_verify_stage`),
/// since there's no click involved, but the page that actually loads still
/// needs its title/episode/player confirmed.
#[derive(Clone, Copy, PartialEq, Debug, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SearchMode {
    Dropdown,
    EnterClick,
}

#[derive(Clone, Debug)]
enum PendingSearchStage {
    Search,
    /// Only reached when the extension had to fall back to pressing Enter
    /// (no dropdown suggestion appeared in time): the Enter press navigates
    /// to a results-listing page, which needs its own stage to click the
    /// matching anime before the subsequent detail-page load reaches
    /// `Episode`. A dropdown click happens client-side within the `Search`
    /// page load itself, so that path goes straight from `Search` to
    /// `Episode` on the next navigation — see `take_for_origin`'s use of
    /// the client-reported `after_enter_submit` flag.
    Results,
    Episode,
    /// Terminal stage: confirms the page that actually loaded really shows
    /// the right anime title, episode number, and a player — see "Real page
    /// arrival verification" in CLAUDE.md. Reached either after `Episode`
    /// (the click's resulting navigation) or armed directly for a
    /// `url_template` open, which has no click step at all.
    Verify,
}

#[derive(Clone)]
struct PendingSearch {
    origin: String,
    /// Every known name variant for the anime (canonical title first, then
    /// English/Romaji when known) — the extension types the first one into
    /// the search box but matches a clicked result's text against any of
    /// them, since a site's own listing may use either variant. Also reused
    /// at the `Verify` stage to check the loaded page's text.
    titles: Vec<String>,
    /// The episode to open next (`progress + 1`, offset-corrected against
    /// a cached `episode_offset` when known). `lib.rs`'s `play_next_episode`
    /// always arms this as `Some` — a title with no progress yet still
    /// defaults to episode 1 (`base_episode`), the same default steps 1/2
    /// (url_template / cached anime page) already use — never `None`: the
    /// `Search`-stage handler in `take_for_origin` below only advances to
    /// the `Episode` stage when this is `Some`, so a `None` here would
    /// silently abandon the pending search right after the Search stage
    /// instead of clicking an episode at all (a confirmed real bug, fixed
    /// at the `lib.rs` call site rather than by making `None` a stage-
    /// advancing case here, since a fresh title truly does have a sensible
    /// default — episode 1 — and shouldn't need special-casing downstream).
    episode: Option<u32>,
    /// Purely an optimization hint for content.ts's dropdown-wait timeout —
    /// what worked last time on this preference, if anything has yet. Never
    /// the sole basis for what happens next; an absent or stale hint still
    /// self-corrects via the probe-then-fallback flow, it just costs the
    /// wait. `None` the first time a preference is tried.
    search_hint: Option<SearchMode>,
    stage: PendingSearchStage,
    expires_at: i64,
    /// The canonical `anime_status.title` and originating play preference
    /// id, echoed back on every `/pending-search` response so content.ts
    /// can include them on its own `/resolution-feedback` posts without
    /// needing a second round-trip — by the time a `matched_episode`/
    /// `no_match` outcome is known, `take_for_origin` may have already
    /// cleared this record entirely (the `Episode` stage take is a
    /// single-use consume), so the caller must carry this context forward
    /// itself rather than look it up again later.
    canonical_title: String,
    preference_id: i64,
    /// Known cross-site ids for this title, when any site has already
    /// matched it — echoed through every stage the same way
    /// `canonical_title`/`preference_id` are, so content.ts has them by the
    /// time it reaches the anime detail page. Lets it scan that page for an
    /// outbound `anilist.co/anime/<id>` or `myanimelist.net/anime/<id>` link
    /// and report `match_confidence: "exact_id"` instead of a text-based
    /// tier when one matches — the one "very high confidence" signal beyond
    /// title-text matching.
    anilist_id: Option<i64>,
    mal_id: Option<i64>,
    /// The anime's own English/Romaji titles (when known), echoed alongside
    /// `titles` purely so content.ts can tell *which* of the variants in
    /// `titles` a successful non-primary match actually was — needed to
    /// report `titleVariantUsed` as "english"/"romaji" on `/resolution-
    /// feedback`, since the raw matched text alone doesn't carry that label.
    /// `None` for a title with no known variant on that side.
    title_english: Option<String>,
    title_romaji: Option<String>,
}

// Bumped from the original 45s: the flow now spans two page loads (search
// fill/click, then the anime detail page's episode find/click), each with
// its own few-second polling window while content waits for the page to
// render — 45s cut it closer than intended for that extra hop.
const PENDING_SEARCH_TTL_SECS: i64 = 60;

#[derive(Clone)]
pub struct PendingSearchState(Arc<Mutex<Option<PendingSearch>>>);

/// Result of consuming one stage of a pending search — see `take_for_origin`.
pub(crate) struct PendingSearchTake {
    pub search_hint: Option<SearchMode>,
    /// `"search"` (titles are for typing), `"results"` (titles are for
    /// text-matching a freshly-loaded results page), or `"verify"` (titles/
    /// episode are for confirming the loaded page is really the right one)
    /// — `None` once nothing was pending.
    pub stage: Option<&'static str>,
    pub titles: Option<Vec<String>>,
    pub episode: Option<u32>,
    /// Echoed on every take (not just once) so content.ts always has the
    /// context it needs to report a `/resolution-feedback` outcome, even
    /// from the final take that clears the record.
    pub canonical_title: Option<String>,
    pub preference_id: Option<i64>,
    pub anilist_id: Option<i64>,
    pub mal_id: Option<i64>,
    pub title_english: Option<String>,
    pub title_romaji: Option<String>,
}

impl PendingSearchState {
    pub fn new() -> Self {
        Self(Arc::new(Mutex::new(None)))
    }

    pub fn set(
        &self,
        origin: String,
        titles: Vec<String>,
        episode: Option<u32>,
        search_hint: Option<SearchMode>,
        canonical_title: String,
        preference_id: i64,
        anilist_id: Option<i64>,
        mal_id: Option<i64>,
        title_english: Option<String>,
        title_romaji: Option<String>,
    ) {
        *self.0.lock().expect("pending search mutex poisoned") = Some(PendingSearch {
            origin,
            titles,
            episode,
            search_hint,
            stage: PendingSearchStage::Search,
            expires_at: now_secs() + PENDING_SEARCH_TTL_SECS,
            canonical_title,
            preference_id,
            anilist_id,
            mal_id,
            title_english,
            title_romaji,
        });
    }

    /// Cache-fast-path variant of `set()`: skips straight to the `Episode`
    /// stage, since a cached `provider_anime_key` means the anime detail
    /// page was already resolved on a previous play — the search/click-anime
    /// step (stages `Search`/`Results`) is unnecessary this time, only the
    /// episode find/click step still needs to run (and still reports back
    /// via `/resolution-feedback`, closing the loop the same as a fresh
    /// resolution would). `origin` is derived from `anime_key` itself (its
    /// scheme+host) rather than the preference's home origin, since
    /// `take_for_origin` matches against the page that actually loads —
    /// here, the anime detail page, not the site's homepage. `titles` still
    /// travels along even though no search box gets filled this time,
    /// because the `Verify` stage reached afterward needs them to confirm
    /// the loaded page's title text.
    pub fn set_at_episode_stage(
        &self,
        anime_key: String,
        titles: Vec<String>,
        canonical_title: String,
        preference_id: i64,
        episode: u32,
        search_hint: Option<SearchMode>,
        title_english: Option<String>,
        title_romaji: Option<String>,
    ) {
        let Some(origin) = site_origin(&anime_key) else {
            return;
        };
        *self.0.lock().expect("pending search mutex poisoned") = Some(PendingSearch {
            origin,
            titles,
            episode: Some(episode),
            search_hint,
            stage: PendingSearchStage::Episode,
            expires_at: now_secs() + PENDING_SEARCH_TTL_SECS,
            canonical_title,
            preference_id,
            // The anime detail page is already known (that's what makes this
            // the fast path) — no fresh `matched_anime` confirmation is
            // needed this time, so there's nothing to cross-check an id
            // link against.
            anilist_id: None,
            mal_id: None,
            title_english,
            title_romaji,
        });
    }

    /// Direct-to-`Verify` variant, used for a `url_template` open — there is
    /// no click step at all (the derived URL already points at the episode
    /// page itself), so the very first take on the page that loads should
    /// run the verification check, not a search/click step. `url` is used
    /// only to derive the matching origin; the pending record itself still
    /// only tracks origin, not the full URL.
    pub fn set_at_verify_stage(
        &self,
        url: &str,
        titles: Vec<String>,
        canonical_title: String,
        preference_id: i64,
        episode: u32,
    ) {
        let Some(origin) = site_origin(url) else {
            return;
        };
        *self.0.lock().expect("pending search mutex poisoned") = Some(PendingSearch {
            origin,
            titles,
            episode: Some(episode),
            search_hint: None,
            stage: PendingSearchStage::Verify,
            expires_at: now_secs() + PENDING_SEARCH_TTL_SECS,
            canonical_title,
            preference_id,
            anilist_id: None,
            mal_id: None,
            // No search/click step happens for a url_template open, so
            // there's no matched_anime report at this stage that would need
            // a variant label.
            title_english: None,
            title_romaji: None,
        });
    }

    /// Consumes one stage of the pending search for this origin. `after_enter_submit`
    /// is a client-reported fact (content.ts had to press Enter because no
    /// dropdown suggestion appeared in time — see "Auto-detect webpage play
    /// strategy" in CLAUDE.md) that decides `Search -> Results` vs.
    /// `Search -> Episode`, replacing what used to be a static pre-declared
    /// mode: a dropdown click (no Enter needed) goes straight to `Episode`,
    /// matching what already happened for `dropdown` sites before this
    /// flag existed.
    fn take_for_origin(&self, origin: &str, after_enter_submit: bool) -> PendingSearchTake {
        let mut guard = self.0.lock().expect("pending search mutex poisoned");
        let pending = match guard.as_ref() {
            Some(p) if p.origin == origin && p.expires_at > now_secs() => p.clone(),
            _ => {
                println!("OtakuMesh: [play] /pending-search: no pending search matches origin={origin}");
                return PendingSearchTake {
                    search_hint: None,
                    stage: None,
                    titles: None,
                    episode: None,
                    canonical_title: None,
                    preference_id: None,
                    anilist_id: None,
                    mal_id: None,
                    title_english: None,
                    title_romaji: None,
                }
            }
        };
        println!(
            "OtakuMesh: [play] /pending-search: origin={origin} consuming stage={:?} after_enter_submit={after_enter_submit}",
            pending.stage
        );
        match pending.stage {
            PendingSearchStage::Search => {
                let next_stage = pending.episode.is_some().then(|| {
                    if after_enter_submit {
                        PendingSearchStage::Results
                    } else {
                        PendingSearchStage::Episode
                    }
                });
                println!("OtakuMesh: [play] /pending-search: Search stage -> next_stage={next_stage:?}");
                match next_stage {
                    Some(stage) => {
                        if let Some(slot) = guard.as_mut() {
                            slot.stage = stage;
                        }
                    }
                    None => *guard = None,
                }
                PendingSearchTake {
                    search_hint: pending.search_hint,
                    stage: Some("search"),
                    titles: Some(pending.titles),
                    episode: None,
                    canonical_title: Some(pending.canonical_title),
                    preference_id: Some(pending.preference_id),
                    anilist_id: pending.anilist_id,
                    mal_id: pending.mal_id,
                    title_english: pending.title_english,
                    title_romaji: pending.title_romaji,
                }
            }
            PendingSearchStage::Results => {
                if let Some(slot) = guard.as_mut() {
                    slot.stage = PendingSearchStage::Episode;
                }
                PendingSearchTake {
                    search_hint: pending.search_hint,
                    stage: Some("results"),
                    titles: Some(pending.titles),
                    episode: None,
                    canonical_title: Some(pending.canonical_title),
                    preference_id: Some(pending.preference_id),
                    anilist_id: pending.anilist_id,
                    mal_id: pending.mal_id,
                    title_english: pending.title_english,
                    title_romaji: pending.title_romaji,
                }
            }
            PendingSearchStage::Episode => {
                println!("OtakuMesh: [play] /pending-search: Episode stage -> next_stage=Verify");
                if let Some(slot) = guard.as_mut() {
                    slot.stage = PendingSearchStage::Verify;
                }
                PendingSearchTake {
                    search_hint: pending.search_hint,
                    stage: None,
                    titles: None,
                    episode: pending.episode,
                    canonical_title: Some(pending.canonical_title),
                    preference_id: Some(pending.preference_id),
                    anilist_id: pending.anilist_id,
                    mal_id: pending.mal_id,
                    title_english: None,
                    title_romaji: None,
                }
            }
            PendingSearchStage::Verify => {
                println!("OtakuMesh: [play] /pending-search: Verify stage -> record consumed, cleared");
                *guard = None;
                PendingSearchTake {
                    search_hint: pending.search_hint,
                    stage: Some("verify"),
                    titles: Some(pending.titles),
                    episode: pending.episode,
                    canonical_title: Some(pending.canonical_title),
                    preference_id: Some(pending.preference_id),
                    anilist_id: pending.anilist_id,
                    mal_id: pending.mal_id,
                    title_english: None,
                    title_romaji: None,
                }
            }
        }
    }
}

#[derive(Clone, Serialize)]
struct AnimeAddedPayload {
    title: String,
    episode: Option<u32>,
    #[serde(rename = "englishTitle")]
    english_title: Option<String>,
    #[serde(rename = "romajiTitle")]
    romaji_title: Option<String>,
    #[serde(rename = "anilistId")]
    anilist_id: Option<i64>,
    #[serde(rename = "malId")]
    mal_id: Option<i64>,
    #[serde(rename = "kitsuId")]
    kitsu_id: Option<i64>,
    #[serde(rename = "coverImage")]
    cover_image: Option<String>,
    format: Option<String>,
    #[serde(rename = "episodesTotal")]
    episodes_total: Option<i64>,
    #[serde(rename = "seasonLabel")]
    season_label: Option<String>,
}

/// Emitted when a watch event pushes a title's derived local progress past
/// the completion threshold to a new episode — see `maybe_auto_push_progress`.
/// Carries enough for the desktop UI's toast to both display the title and
/// call `undo_episode_mark` with the exact previous value if the user
/// reverses it.
/// Emitted when a `/resolution-feedback` `no_match` outcome pushes a cached
/// provider resolution's failure count past `RESOLUTION_FAILURE_THRESHOLD` —
/// see the doc comment at its emit site above. Frontend shape mirrors
/// `PlayNextEpisodeOutcome::ResolutionFailed` (lib.rs) since both drive the
/// same failure UI.
#[derive(Clone, Serialize)]
struct ResolutionFailedPayload {
    title: String,
    #[serde(rename = "preferenceId")]
    preference_id: i64,
    episode: Option<u32>,
}

#[derive(Clone, Serialize)]
struct EpisodeAutoMarkedPayload {
    title: String,
    episode: i64,
    #[serde(rename = "previousEpisode")]
    previous_episode: i64,
    #[serde(rename = "titleEnglish")]
    title_english: Option<String>,
    #[serde(rename = "titleRomaji")]
    title_romaji: Option<String>,
}

pub const PAIRING_PORT: u16 = 42821;
const PAIRING_WINDOW_SECS: i64 = 60;

const CONNECTED_TIMEOUT_SECS: i64 = 90;

#[derive(Clone)]
pub struct PairingState {
    token: String,
    active_until: Arc<AtomicI64>,
    last_seen: Arc<AtomicI64>,
}

#[derive(Serialize, Deserialize)]
struct StoredToken {
    token: String,
}

fn now_secs() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .expect("system clock before unix epoch")
        .as_secs() as i64
}

impl PairingState {
    pub fn load_or_create(data_dir: &Path) -> Self {
        let path = data_dir.join("pairing.json");
        let token = fs::read_to_string(&path)
            .ok()
            .and_then(|s| serde_json::from_str::<StoredToken>(&s).ok())
            .map(|t| t.token)
            .unwrap_or_else(|| {
                let token = Uuid::new_v4().to_string();
                if let Err(e) = fs::create_dir_all(data_dir) {
                    eprintln!("OtakuMesh: failed to create data dir: {e}");
                }
                let stored = StoredToken {
                    token: token.clone(),
                };
                if let Ok(json) = serde_json::to_string(&stored) {
                    if let Err(e) = fs::write(&path, json) {
                        eprintln!("OtakuMesh: failed to persist pairing token: {e}");
                    }
                }
                token
            });

        Self {
            token,
            active_until: Arc::new(AtomicI64::new(0)),
            last_seen: Arc::new(AtomicI64::new(0)),
        }
    }

    pub fn activate(&self) {
        self.active_until
            .store(now_secs() + PAIRING_WINDOW_SECS, Ordering::SeqCst);
    }

    fn is_active(&self) -> bool {
        now_secs() < self.active_until.load(Ordering::SeqCst)
    }

    fn consume(&self) -> Option<String> {
        if self.is_active() {
            self.active_until.store(0, Ordering::SeqCst);
            Some(self.token.clone())
        } else {
            None
        }
    }

    fn is_valid_token(&self, token: &str) -> bool {
        token == self.token
    }

    fn mark_seen(&self) {
        self.last_seen.store(now_secs(), Ordering::SeqCst);
    }

    pub fn is_connected(&self) -> bool {
        now_secs() - self.last_seen.load(Ordering::SeqCst) < CONNECTED_TIMEOUT_SECS
    }
}

#[derive(Serialize)]
struct PairResponse {
    token: Option<String>,
}

async fn pair_handler(State(state): State<AppState>) -> impl IntoResponse {
    let token = state.pairing.consume();
    println!(
        "OtakuMesh: /pair request — {}",
        if token.is_some() {
            "token issued"
        } else {
            "pairing not active"
        }
    );
    Json(PairResponse { token })
}

#[derive(Deserialize)]
struct StatusQuery {
    token: String,
}

#[derive(Serialize)]
struct StatusResponse {
    authenticated: bool,
}

async fn status_handler(
    State(state): State<AppState>,
    Query(query): Query<StatusQuery>,
) -> impl IntoResponse {
    let valid = state.pairing.is_valid_token(&query.token);
    if valid {
        state.pairing.mark_seen();
    }
    Json(StatusResponse { authenticated: valid })
}

#[derive(Deserialize)]
struct EventRequest {
    token: String,
    title: String,
    episode: Option<u32>,
    #[serde(rename = "progressPercent")]
    progress_percent: u32,
    url: String,
    #[serde(rename = "detectedAt")]
    detected_at: i64,
}

#[derive(Serialize)]
struct EventResponse {
    ok: bool,
}

async fn event_handler(
    State(state): State<AppState>,
    Json(body): Json<EventRequest>,
) -> impl IntoResponse {
    if !state.pairing.is_valid_token(&body.token) {
        println!("OtakuMesh: /event rejected — token mismatch");
        return (StatusCode::UNAUTHORIZED, Json(EventResponse { ok: false }));
    }
    state.pairing.mark_seen();

    println!(
        "OtakuMesh: watch event — {} ep {:?} ({}%) at {}",
        body.title, body.episode, body.progress_percent, body.url
    );

    let record = WatchEventRecord {
        title: body.title,
        episode: body.episode,
        progress_percent: body.progress_percent,
        url: body.url,
        detected_at: body.detected_at,
    };

    // Captured before the insert below so `maybe_auto_push_progress` (at the
    // end of this handler) can compare against whatever this event just
    // moved local progress to. `None` here just means "no local row yet" —
    // handled as "nothing to auto-push a delta against" further down.
    let details_before = state.db.find_tracked_details(&record.title).unwrap_or_else(|e| {
        eprintln!("OtakuMesh: failed to read pre-event details for '{}': {e}", record.title);
        None
    });

    if let Err(e) = state.db.insert_watch_event(&record, now_secs()) {
        eprintln!("OtakuMesh: failed to store watch event: {e}");
    }

    // A title can already be tracked on one of the user's real lists (e.g.
    // already Currently Watching on AniList) even though this is the very
    // first time Otakumesh's own `anime_status` table has seen it — that's
    // the normal case the first time detection runs against an
    // already-in-progress show. Checking the synced per-site snapshots
    // first (same normalized-title rule as `title_is_tracked`) lets that
    // resolve silently under the already-known status/progress instead of
    // asking the user to confirm something they've already been watching.
    let synced_match = state.db.find_synced_title_match(&record.title).unwrap_or_else(|e| {
        eprintln!("OtakuMesh: failed to check synced snapshots for '{}': {e}", record.title);
        None
    });

    if let Some(m) = synced_match {
        // `ensure_anime_status` returning true means no local row existed for
        // this normalized title at all yet — genuinely the first time
        // Otakumesh has seen it, so resolve it directly from the synced
        // snapshot below. `false` means a local row already exists (pending
        // or resolved) — leave whatever state it's already in alone, same as
        // the no-match path's `Ok(false) => {}` arm.
        if state.db.ensure_anime_status(&record.title, now_secs()).unwrap_or(false) {
            if m.title != record.title {
                // The stub above was created under the raw scraped title;
                // the resolved row below is written under the snapshot's own
                // title instead (keeps identity aligned with the exact-match
                // lookups the rest of the codebase does against
                // anilist/mal/kitsu_media_list), so discard the stub.
                let _ = state.db.discard_pending_anime(&record.title);
            }
            if let Err(e) = state.db.set_anime_status_with_progress(&m.title, m.status, m.progress, now_secs()) {
                eprintln!("OtakuMesh: failed to resolve already-synced title '{}': {e}", m.title);
            }
        }
        if let Some(origin) = site_origin(&record.url) {
            if let Err(e) = state.db.update_site_origin(&m.title, &origin) {
                eprintln!("OtakuMesh: failed to update site origin for '{}': {e}", m.title);
            }
        }
    } else {
        match state.db.ensure_anime_status(&record.title, now_secs()) {
            Ok(true) => {
                // A live search (rather than `find_anilist_media_by_title`'s
                // locally-cached snapshot lookup) so a brand-new title that's
                // never been synced before can still be matched and offered in
                // the confirmation toast.
                let live_match = anilist::find_best_match(&record.title).await.unwrap_or_else(|e| {
                    eprintln!(
                        "OtakuMesh: live AniList search failed for new title '{}': {e}",
                        record.title
                    );
                    None
                });

                let (mal_id, kitsu_id) = match live_match.as_ref() {
                    Some(m) => (
                        state.db.find_mal_id_by_anilist_id(m.id).unwrap_or(None),
                        state.db.find_kitsu_id_by_anilist_id(m.id).unwrap_or(None),
                    ),
                    None => (None, None),
                };

                // The live search resolves an id even when the scraped
                // title's *string* never matched `find_synced_title_match`
                // above (e.g. a site's own "Show II" vs. AniList's "Show
                // Season 2" for the same sequel — different words, same
                // anime). An id is authoritative in a way a title string
                // never is, so check it against the synced snapshots before
                // treating this as a genuinely new anime and firing the
                // confirmation toast.
                let id_match = live_match.as_ref().and_then(|m| {
                    state
                        .db
                        .find_synced_title_by_ids(Some(m.id), mal_id, kitsu_id)
                        .unwrap_or_else(|e| {
                            eprintln!(
                                "OtakuMesh: failed to check synced snapshots by id for '{}': {e}",
                                record.title
                            );
                            None
                        })
                });

                if let Some(m) = id_match {
                    if m.title != record.title {
                        let _ = state.db.discard_pending_anime(&record.title);
                    }
                    if let Err(e) =
                        state.db.set_anime_status_with_progress(&m.title, m.status, m.progress, now_secs())
                    {
                        eprintln!("OtakuMesh: failed to resolve id-matched title '{}': {e}", m.title);
                    }
                    if let Some(origin) = site_origin(&record.url) {
                        if let Err(e) = state.db.update_site_origin(&m.title, &origin) {
                            eprintln!("OtakuMesh: failed to update site origin for '{}': {e}", m.title);
                        }
                    }
                    return (StatusCode::OK, Json(EventResponse { ok: true }));
                }

                // With no synced-snapshot match, no id match, and now no
                // live AniList hit either, there's zero signal this scraped
                // title is actually anime — parseTitle()'s regex is
                // deliberately site-agnostic (see CLAUDE.md) and matches any
                // page with an "Episode N"-shaped title, so this is the only
                // point in the pipeline that can catch a non-anime video
                // (e.g. a YouTube restoration/vlog series that happens to
                // number its episodes) before bothering the user with a
                // confirmation toast for it. The `pending` stub stays as-is
                // (matches the `Ok(false)` no-op below) so a *later* event
                // for the same title doesn't re-search AniList on every tick
                // while the video keeps playing.
                if let Some(m) = live_match {
                    let payload = AnimeAddedPayload {
                        title: record.title.clone(),
                        episode: record.episode,
                        english_title: m.english_title.clone(),
                        romaji_title: Some(m.romaji_title.clone()),
                        anilist_id: Some(m.id),
                        mal_id,
                        kitsu_id,
                        cover_image: m.cover_image.clone(),
                        format: m.format.clone(),
                        episodes_total: m.episodes.map(|e| e as i64),
                        season_label: m.season_label,
                    };
                    if let Err(e) = state.app_handle.emit("anime-added", payload) {
                        eprintln!("OtakuMesh: failed to emit anime-added event: {e}");
                    }
                }
            }
            Ok(false) => {}
            Err(e) => eprintln!("OtakuMesh: failed to ensure anime status: {e}"),
        }

        if let Some(origin) = site_origin(&record.url) {
            if let Err(e) = state.db.update_site_origin(&record.title, &origin) {
                eprintln!("OtakuMesh: failed to update site origin for '{}': {e}", record.title);
            }
        }
    }

    maybe_auto_push_progress(&state, &record.title, details_before).await;

    (StatusCode::OK, Json(EventResponse { ok: true }))
}

/// If this event's insert moved an *already-tracked* title's derived local
/// progress forward (i.e. crossed the completion threshold into a new
/// episode — see `episode_complete_threshold`/`find_tracked_details`),
/// pushes the new progress to every matched site as a background job and
/// emits `episode-auto-marked` so the desktop UI can show a toast with an
/// undo option. Deliberately requires `before` to be `Some` (a local row
/// that already existed *before* this event) — a title resolved for the
/// first time by this same call (via the synced-snapshot or new-title-toast
/// paths above) already reflects whatever progress it was resolved at, and
/// pushing that back out isn't a new "episode watched" the user needs an
/// undo toast for. Also skips `pending` (not yet confirmed via the toast)
/// and `ignored` titles, same as every other auto-push path in this file.
async fn maybe_auto_push_progress(state: &AppState, raw_title: &str, before: Option<AnimeDetails>) {
    let Some(before) = before else { return };

    let after = match state.db.find_tracked_details(raw_title) {
        Ok(Some(details)) => details,
        Ok(None) => return,
        Err(e) => {
            eprintln!("OtakuMesh: failed to read post-event details for '{raw_title}': {e}");
            return;
        }
    };

    if after.status == STATUS_PENDING || after.status == STATUS_IGNORED {
        return;
    }
    if after.progress <= before.progress {
        return;
    }

    println!(
        "OtakuMesh: auto-marking '{}' as watched through episode {} (was {})",
        after.title, after.progress, before.progress
    );

    let payload = EpisodeAutoMarkedPayload {
        title: after.title.clone(),
        episode: after.progress,
        previous_episode: before.progress,
        title_english: after.title_english.clone(),
        title_romaji: after.title_romaji.clone(),
    };
    if let Err(e) = state.app_handle.emit("episode-auto-marked", payload) {
        eprintln!("OtakuMesh: failed to emit episode-auto-marked event: {e}");
    }

    let job_id = state.jobs.start(JobKind::AutoWatch, &after.title);
    let db = state.db.clone();
    let jobs = state.jobs.clone();
    let title = after.title.clone();
    tauri::async_runtime::spawn(async move {
        let result = push_anime_details(
            db,
            title,
            None,
            None,
            None,
            after.status,
            after.progress,
            after.is_rewatching,
            after.rewatch_count,
            after.score,
            after.notes,
            after.started_at,
            after.completed_at,
        )
        .await;
        jobs.finish(job_id, result);
    });
}

/// Extracts the stable scheme+host from a detected page URL — deliberately
/// not the full URL, since per-episode/session path segments on many
/// streaming sites rotate under DDoS/anti-bot protection and would go stale
/// by the time the user next opens it. `None` on an unparseable URL rather
/// than storing garbage.
pub(crate) fn site_origin(url: &str) -> Option<String> {
    reqwest::Url::parse(url).ok().map(|u| u.origin().ascii_serialization())
}

#[derive(Deserialize)]
struct TickRequest {
    token: String,
    #[serde(rename = "rawTitle")]
    raw_title: String,
    #[serde(rename = "parsedTitle")]
    parsed_title: Option<String>,
    episode: Option<u32>,
    #[serde(rename = "currentTime")]
    current_time: f64,
    duration: f64,
}

#[derive(Clone, Serialize)]
struct WatchDetectedPayload {
    matched: bool,
    #[serde(rename = "displayTitle")]
    display_title: String,
    episode: Option<u32>,
    #[serde(rename = "currentTime")]
    current_time: f64,
    duration: f64,
}

/// Lightweight, unauthenticated-write-free sibling of `/event`: fired on
/// every ~5s tick while a video is playing, purely to drive the sidebar's
/// live "currently watching" indicator. Never touches `watch_events` or
/// `anime_status` — `/event` (throttled, regex-gated) still owns that.
async fn tick_handler(
    State(state): State<AppState>,
    Json(body): Json<TickRequest>,
) -> impl IntoResponse {
    if !state.pairing.is_valid_token(&body.token) {
        return (StatusCode::UNAUTHORIZED, Json(EventResponse { ok: false }));
    }
    state.pairing.mark_seen();

    let (matched, display_title) = match &body.parsed_title {
        None => (false, body.raw_title.clone()),
        Some(parsed) => {
            if state.db.title_is_tracked(parsed).unwrap_or(false) {
                (true, parsed.clone())
            } else {
                match state.tick_cache.lookup_or_search(parsed).await {
                    Some(display) => (true, display),
                    None => (false, parsed.clone()),
                }
            }
        }
    };

    let payload = WatchDetectedPayload {
        matched,
        display_title,
        episode: body.episode,
        current_time: body.current_time,
        duration: body.duration,
    };
    if let Err(e) = state.app_handle.emit("watch-detected", payload) {
        eprintln!("OtakuMesh: failed to emit watch-detected event: {e}");
    }

    (StatusCode::OK, Json(EventResponse { ok: true }))
}

#[derive(Deserialize)]
struct PendingSearchQuery {
    token: String,
    origin: String,
    /// Set by content.ts when it had to fall back to pressing Enter (no
    /// dropdown suggestion rendered in time) right before this page load —
    /// drives `Search -> Results` vs. `Search -> Episode` in
    /// `take_for_origin`, replacing what used to be a pre-declared mode. See
    /// "Auto-detect webpage play strategy" in CLAUDE.md.
    #[serde(default, rename = "afterEnterSubmit")]
    after_enter_submit: bool,
}

#[derive(Serialize)]
struct PendingSearchResponse {
    #[serde(rename = "searchHint")]
    search_hint: Option<SearchMode>,
    stage: Option<&'static str>,
    titles: Option<Vec<String>>,
    episode: Option<u32>,
    /// Echoed straight from `PendingSearchTake` — content.ts holds onto
    /// these and includes them on its own `/resolution-feedback` posts, see
    /// that route's doc comment for why it can't just look this context up
    /// again at feedback time.
    #[serde(rename = "canonicalTitle")]
    canonical_title: Option<String>,
    #[serde(rename = "preferenceId")]
    preference_id: Option<i64>,
    /// Known cross-site ids for this title, when already matched elsewhere —
    /// lets content.ts scan the anime detail page for a matching outbound
    /// `anilist.co`/`myanimelist.net` link and report `exact_id` confidence
    /// instead of a text-based tier. See the doc comment on `PendingSearch`.
    #[serde(rename = "anilistId")]
    anilist_id: Option<i64>,
    #[serde(rename = "malId")]
    mal_id: Option<i64>,
    /// The anime's own known English/Romaji titles — lets content.ts label a
    /// non-primary `titles` match as `"english"`/`"romaji"` when reporting
    /// `titleVariantUsed` on `matched_anime`, since the raw matched text
    /// alone doesn't carry that label. Only ever populated at `stage:
    /// "search"`/`"results"` (the only stages that involve matching a title
    /// variant at all).
    #[serde(rename = "titleEnglish")]
    title_english: Option<String>,
    #[serde(rename = "titleRomaji")]
    title_romaji: Option<String>,
}

/// Polled by the extension's content script on every page load (any site,
/// any tab — matching is by origin, not by tab id) right after
/// `play_next_episode`'s "website" branch opens a tab. See the stage
/// handoff documented on `PendingSearch`/`PendingSearchStage`: `stage:
/// "search"` means `titles` are for typing into the search box, `stage:
/// "results"` (only reached after an Enter-submit fallback) means `titles`
/// are for text-matching a freshly-loaded results-listing page, a non-null
/// `episode` with no stage means the anime detail page's episode find/click
/// step, and `stage: "verify"` means confirming the page that just loaded
/// really shows the expected title/episode/player.
async fn pending_search_handler(
    State(state): State<AppState>,
    Query(query): Query<PendingSearchQuery>,
) -> impl IntoResponse {
    if !state.pairing.is_valid_token(&query.token) {
        return (
            StatusCode::UNAUTHORIZED,
            Json(PendingSearchResponse {
                search_hint: None,
                stage: None,
                titles: None,
                episode: None,
                canonical_title: None,
                preference_id: None,
                anilist_id: None,
                mal_id: None,
                title_english: None,
                title_romaji: None,
            }),
        );
    }
    let take = state
        .pending_search
        .take_for_origin(&query.origin, query.after_enter_submit);
    (
        StatusCode::OK,
        Json(PendingSearchResponse {
            search_hint: take.search_hint,
            stage: take.stage,
            titles: take.titles,
            episode: take.episode,
            canonical_title: take.canonical_title,
            preference_id: take.preference_id,
            anilist_id: take.anilist_id,
            mal_id: take.mal_id,
            title_english: take.title_english,
            title_romaji: take.title_romaji,
        }),
    )
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ResolutionFeedbackRequest {
    token: String,
    /// The canonical `anime_status.title` — echoed from `/pending-search`'s
    /// `canonicalTitle`, not re-derived here, since by feedback time the
    /// `PendingSearch` record that would answer that question may already
    /// be fully consumed (see the doc comment on `PendingSearch`).
    title: String,
    #[serde(rename = "preferenceId")]
    preference_id: i64,
    /// The episode number Otakumesh asked the provider for — needed to
    /// compute `episode_offset` on a `matched_episode` outcome.
    episode: Option<u32>,
    outcome: ResolutionFeedbackOutcome,
    /// One of the cache's confidence tiers — required for `matched_anime`,
    /// unused for `no_match`.
    #[serde(rename = "matchConfidence")]
    match_confidence: Option<String>,
    /// For `matched_anime`: the anime detail page's own URL (the anchor
    /// `href` the extension actually navigated to). For `matched_episode`:
    /// the raw on-page text of the clicked episode element (e.g.
    /// `"Episode 13"`), parsed via `episode_label::parse_episode_label`.
    #[serde(rename = "matchedLabel")]
    matched_label: Option<String>,
    /// `matched_anime` only: which client-side path actually found the
    /// result — `"dropdown"` (a live suggestion was clicked) or
    /// `"enter_click"` (had to fall back to pressing Enter). Learned into
    /// `play_preferences.webpage_mode` (`set_play_preference_search_method`)
    /// so the *next* play on this preference can skip straight to the
    /// timeout that matches what actually worked. See "Auto-detect webpage
    /// play strategy" in CLAUDE.md.
    #[serde(rename = "searchMethod")]
    search_method: Option<String>,
    /// `matched_anime` only: which known title variant ("english"/"romaji")
    /// the search actually succeeded with, when it wasn't the primary
    /// variant — learned into `play_preferences.title_language`
    /// (`set_play_preference_title_language`). Absent when the primary
    /// variant itself matched (nothing to learn beyond the default).
    #[serde(rename = "titleVariantUsed")]
    title_variant_used: Option<String>,
}

#[derive(Deserialize, Debug)]
#[serde(rename_all = "snake_case")]
enum ResolutionFeedbackOutcome {
    MatchedAnime,
    MatchedEpisode,
    NoMatch,
    /// The page that actually loaded (search-click navigation, or a
    /// `url_template` direct open) was confirmed to show the expected
    /// title, episode number, and a player — see "Real page arrival
    /// verification" in CLAUDE.md. Strictly stronger than `MatchedEpisode`,
    /// which only confirms what was clicked, not what rendered.
    Verified,
    /// The page that loaded had no player found in time, or its title/
    /// episode text actively contradicted what was expected — treated the
    /// same as `NoMatch` for failure-counting purposes.
    VerificationFailed,
}

#[derive(Serialize)]
struct ResolutionFeedbackResponse {
    ok: bool,
}

/// Fire-and-forget from `content.ts` (same convention as `/tick`) —
/// closes the loop that was previously entirely missing: once a click (or
/// failure to find anything to click) happens on a webpage play-preference's
/// search/anime/episode flow, this is the only place that outcome is ever
/// reported back, so it's also the only place `provider_resolution_cache`
/// ever gets populated for the `dropdown`/`enter_click` strategies. See
/// "Provider resolution engine" in CLAUDE.md.
async fn resolution_feedback_handler(
    State(state): State<AppState>,
    Json(body): Json<ResolutionFeedbackRequest>,
) -> impl IntoResponse {
    if !state.pairing.is_valid_token(&body.token) {
        return (StatusCode::UNAUTHORIZED, Json(ResolutionFeedbackResponse { ok: false }));
    }
    println!(
        "OtakuMesh: [play] /resolution-feedback: title={:?} preference_id={} episode={:?} outcome={:?} confidence={:?} label={:?} search_method={:?} title_variant={:?}",
        body.title,
        body.preference_id,
        body.episode,
        body.outcome,
        body.match_confidence,
        body.matched_label,
        body.search_method,
        body.title_variant_used
    );
    let now = now_secs();
    match body.outcome {
        ResolutionFeedbackOutcome::MatchedAnime => {
            let confidence = body.match_confidence.as_deref().unwrap_or("exact_title");
            if let Err(e) = state.db.upsert_provider_resolution(
                &body.title,
                body.preference_id,
                body.matched_label.as_deref(),
                None,
                confidence,
                now,
            ) {
                eprintln!("OtakuMesh: failed to record matched_anime resolution: {e}");
            }
            // A successful search is exactly what teaches a preference which
            // client-side path and title variant its site actually needs —
            // see "Auto-detect webpage play strategy" in CLAUDE.md. Both are
            // no-ops when the caller has nothing new to report (the primary
            // title variant matched, or this is a repeat confirmation).
            if let Some(method) = body.search_method.as_deref() {
                println!("OtakuMesh: [play] learned search method for preference {}: {method}", body.preference_id);
                if let Err(e) = state.db.set_play_preference_search_method(body.preference_id, method) {
                    eprintln!("OtakuMesh: failed to record learned search method: {e}");
                }
            }
            if let Some(lang) = body.title_variant_used.as_deref() {
                println!("OtakuMesh: [play] learned title language for preference {}: {lang}", body.preference_id);
                if let Err(e) = state.db.set_play_preference_title_language(body.preference_id, lang) {
                    eprintln!("OtakuMesh: failed to record learned title language: {e}");
                }
            }
        }
        ResolutionFeedbackOutcome::MatchedEpisode => {
            let offset = match (body.matched_label.as_deref().and_then(episode_label::parse_episode_label), body.episode) {
                (Some(observed), Some(expected)) => Some(observed as i64 - expected as i64),
                _ => None,
            };
            println!(
                "OtakuMesh: [play] matched_episode: label={:?} expected_episode={:?} -> episode_offset={offset:?}",
                body.matched_label, body.episode
            );
            let confidence = body.match_confidence.as_deref().unwrap_or("unverified");
            if let Err(e) =
                state
                    .db
                    .upsert_provider_resolution(&body.title, body.preference_id, None, offset, confidence, now)
            {
                eprintln!("OtakuMesh: failed to record matched_episode resolution: {e}");
            }
        }
        ResolutionFeedbackOutcome::Verified => {
            // Strictly stronger than a click-time `matched_episode` report —
            // this confirms the page that actually rendered shows the right
            // title, episode, and player. Keep whatever confidence tier is
            // already on record if it's stronger than "exact_title" (e.g. an
            // earlier exact_id link match); otherwise this real page-arrival
            // confirmation itself earns "exact_title". Either way,
            // `upsert_provider_resolution` resets `failure_count` to 0.
            let existing = state
                .db
                .get_provider_resolution(&body.title, body.preference_id)
                .ok()
                .flatten();
            let confidence = match existing.as_ref().map(|r| r.confidence.as_str()) {
                Some("exact_id") => "exact_id",
                _ => "exact_title",
            };
            println!("OtakuMesh: [play] verified: page-arrival confirmed (title+episode+player) — confidence -> {confidence}, failure_count reset to 0");
            if let Err(e) =
                state
                    .db
                    .upsert_provider_resolution(&body.title, body.preference_id, None, None, confidence, now)
            {
                eprintln!("OtakuMesh: failed to record verified resolution: {e}");
            }
        }
        ResolutionFeedbackOutcome::NoMatch | ResolutionFeedbackOutcome::VerificationFailed => {
            match state.db.bump_resolution_failure(&body.title, body.preference_id) {
                Ok(count) if count >= crate::db::RESOLUTION_FAILURE_THRESHOLD => {
                    println!(
                        "OtakuMesh: [play] {:?}: failure_count={count} >= threshold={} — emitting resolution-failed event",
                        body.outcome,
                        crate::db::RESOLUTION_FAILURE_THRESHOLD
                    );
                    // This is the specific failure that just tipped the
                    // cached resolution over into "stale" — the frontend
                    // can't be told synchronously (play_next_episode already
                    // returned `Opened` when this search was armed), so this
                    // event is the only way a search-based strategy's
                    // eventual failure ever reaches the UI. See
                    // `PlayNextEpisodeOutcome::ResolutionFailed`'s doc
                    // comment in lib.rs for why command-return and event
                    // paths both deliver the same outcome shape.
                    let payload = ResolutionFailedPayload {
                        title: body.title.clone(),
                        preference_id: body.preference_id,
                        episode: body.episode,
                    };
                    if let Err(e) = state.app_handle.emit("resolution-failed", payload) {
                        eprintln!("OtakuMesh: failed to emit resolution-failed event: {e}");
                    }
                }
                Ok(_) => {}
                Err(e) => eprintln!("OtakuMesh: failed to bump resolution failure: {e}"),
            }
        }
    }
    (StatusCode::OK, Json(ResolutionFeedbackResponse { ok: true }))
}

#[derive(Clone, Serialize)]
struct AnilistConnectedPayload {
    username: String,
}

/// Implicit-grant tokens come back to the browser as a URL fragment
/// (`#access_token=...`), which is never sent to a server. This page reads the
/// fragment client-side and hands it to `/anilist/token` over `fetch`.
const ANILIST_CALLBACK_PAGE: &str = r#"<!doctype html>
<html>
<head><meta charset="utf-8"><title>OtakuMesh — AniList</title></head>
<body style="font-family: sans-serif; padding: 2rem; color: #222;">
<p id="msg">Connecting to AniList…</p>
<script>
  const hash = new URLSearchParams(window.location.hash.slice(1));
  const token = hash.get("access_token");
  const expiresIn = hash.get("expires_in") || "";
  const msg = document.getElementById("msg");
  if (!token) {
    msg.textContent = "No token received from AniList — you can close this window and try again.";
  } else {
    fetch("/anilist/token?access_token=" + encodeURIComponent(token) + "&expires_in=" + encodeURIComponent(expiresIn))
      .then((r) => r.json())
      .then((data) => {
        msg.textContent = data.ok
          ? "Connected as " + data.username + "! You can close this window."
          : "Something went wrong confirming the connection — you can close this window and try again.";
      })
      .catch(() => {
        msg.textContent = "Something went wrong confirming the connection — you can close this window and try again.";
      });
  }
</script>
</body>
</html>"#;

async fn anilist_callback_handler() -> impl IntoResponse {
    Html(ANILIST_CALLBACK_PAGE)
}

#[derive(Deserialize)]
struct AnilistTokenQuery {
    access_token: String,
    expires_in: Option<String>,
}

#[derive(Serialize)]
struct AnilistTokenResponse {
    ok: bool,
    username: Option<String>,
}

async fn anilist_token_handler(
    State(state): State<AppState>,
    Query(query): Query<AnilistTokenQuery>,
) -> impl IntoResponse {
    match anilist::fetch_viewer(&query.access_token).await {
        Ok((user_id, username)) => {
            let now = now_secs();
            let expires_at = query
                .expires_in
                .as_deref()
                .and_then(|s| s.parse::<i64>().ok())
                .map(|secs| now + secs);

            let db = &state.db;
            let _ = db.set_config(ANILIST_ACCESS_TOKEN_KEY, &query.access_token);
            let _ = db.set_config(ANILIST_USER_ID_KEY, &user_id.to_string());
            let _ = db.set_config(ANILIST_USERNAME_KEY, &username);
            if let Some(expires_at) = expires_at {
                let _ = db.set_config(ANILIST_TOKEN_EXPIRES_AT_KEY, &expires_at.to_string());
            } else {
                let _ = db.delete_config(ANILIST_TOKEN_EXPIRES_AT_KEY);
            }

            if let Err(e) = state.app_handle.emit(
                "anilist-connected",
                AnilistConnectedPayload {
                    username: username.clone(),
                },
            ) {
                eprintln!("OtakuMesh: failed to emit anilist-connected event: {e}");
            }

            Json(AnilistTokenResponse {
                ok: true,
                username: Some(username),
            })
        }
        Err(e) => {
            eprintln!("OtakuMesh: AniList token verification failed: {e}");
            Json(AnilistTokenResponse {
                ok: false,
                username: None,
            })
        }
    }
}

#[derive(Clone, Serialize)]
struct MalConnectedPayload {
    username: String,
}

#[derive(Deserialize)]
struct MalCallbackQuery {
    code: Option<String>,
    error: Option<String>,
}

/// MAL's authorization code arrives as a normal query parameter (unlike
/// AniList's implicit-grant fragment token), so this can be handled entirely
/// server-side with no client-side extraction page needed.
async fn mal_callback_handler(
    State(state): State<AppState>,
    Query(query): Query<MalCallbackQuery>,
) -> impl IntoResponse {
    if let Some(error) = query.error {
        eprintln!("OtakuMesh: MAL authorization failed: {error}");
        return Html(format!(
            "<p>MyAnimeList authorization failed: {error}. You can close this window and try again.</p>"
        ));
    }

    let Some(code) = query.code else {
        return Html(
            "<p>No authorization code received from MyAnimeList — you can close this window and try again.</p>"
                .to_string(),
        );
    };

    let Some(pending) = state.mal_pending.take() else {
        return Html(
            "<p>No pairing was in progress — you can close this window and try again.</p>".to_string(),
        );
    };

    let redirect_uri = format!("http://localhost:{PAIRING_PORT}/mal/callback");
    let token = match mal::exchange_code(&pending.client_id, &code, &pending.code_verifier, &redirect_uri).await {
        Ok(t) => t,
        Err(e) => {
            eprintln!("OtakuMesh: MAL token exchange failed: {e}");
            return Html(format!(
                "<p>Something went wrong connecting to MyAnimeList: {e}. You can close this window and try again.</p>"
            ));
        }
    };

    let username = match mal::fetch_viewer(&token.access_token).await {
        Ok((_, username)) => username,
        Err(e) => {
            eprintln!("OtakuMesh: MAL viewer lookup failed: {e}");
            return Html(format!(
                "<p>Something went wrong confirming the MyAnimeList connection: {e}. You can close this window and try again.</p>"
            ));
        }
    };

    let db = &state.db;
    let now = now_secs();
    let _ = db.set_config(MAL_ACCESS_TOKEN_KEY, &token.access_token);
    let _ = db.set_config(MAL_REFRESH_TOKEN_KEY, &token.refresh_token);
    let _ = db.set_config(MAL_TOKEN_EXPIRES_AT_KEY, &(now + token.expires_in).to_string());
    let _ = db.set_config(MAL_CLIENT_ID_KEY, &pending.client_id);
    let _ = db.set_config(MAL_USERNAME_KEY, &username);

    if let Err(e) = state.app_handle.emit(
        "mal-connected",
        MalConnectedPayload {
            username: username.clone(),
        },
    ) {
        eprintln!("OtakuMesh: failed to emit mal-connected event: {e}");
    }

    Html(format!("<p>Connected as {username}! You can close this window.</p>"))
}

pub async fn run_server(state: AppState) {
    let addr = format!("127.0.0.1:{PAIRING_PORT}");
    let listener = match tokio::net::TcpListener::bind(&addr).await {
        Ok(l) => l,
        Err(e) => {
            eprintln!("OtakuMesh: failed to bind pairing server on {addr}: {e}");
            return;
        }
    };

    let app = Router::new()
        .route("/pair", get(pair_handler))
        .route("/status", get(status_handler))
        .route("/event", post(event_handler))
        .route("/tick", post(tick_handler))
        .route("/pending-search", get(pending_search_handler))
        .route("/resolution-feedback", post(resolution_feedback_handler))
        .route("/anilist/callback", get(anilist_callback_handler))
        .route("/anilist/token", get(anilist_token_handler))
        .route("/mal/callback", get(mal_callback_handler))
        .with_state(state);

    if let Err(e) = axum::serve(listener, app).await {
        eprintln!("OtakuMesh: pairing server error: {e}");
    }
}

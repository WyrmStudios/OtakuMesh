use crate::anilist;
use crate::db::{
    Db, WatchEventRecord, ANILIST_ACCESS_TOKEN_KEY, ANILIST_TOKEN_EXPIRES_AT_KEY,
    ANILIST_USERNAME_KEY, ANILIST_USER_ID_KEY, MAL_ACCESS_TOKEN_KEY, MAL_CLIENT_ID_KEY,
    MAL_REFRESH_TOKEN_KEY, MAL_TOKEN_EXPIRES_AT_KEY, MAL_USERNAME_KEY,
};
use crate::mal;
use axum::{
    extract::{Query, State},
    http::StatusCode,
    response::{Html, IntoResponse},
    routing::{get, post},
    Json, Router,
};
use serde::{Deserialize, Serialize};
use std::{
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

#[derive(Clone, Serialize)]
struct AnimeAddedPayload {
    title: String,
    episode: Option<u32>,
    #[serde(rename = "coverImage")]
    cover_image: Option<String>,
    format: Option<String>,
    #[serde(rename = "episodesTotal")]
    episodes_total: Option<i64>,
    #[serde(rename = "seasonLabel")]
    season_label: Option<String>,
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
    if let Err(e) = state.db.insert_watch_event(&record, now_secs()) {
        eprintln!("OtakuMesh: failed to store watch event: {e}");
    }

    match state.db.ensure_anime_status(&record.title, now_secs()) {
        Ok(true) => {
            let anilist_match = state
                .db
                .find_anilist_media_by_title(&record.title)
                .unwrap_or(None);
            let payload = AnimeAddedPayload {
                title: record.title.clone(),
                episode: record.episode,
                cover_image: anilist_match.as_ref().and_then(|m| m.cover_image.clone()),
                format: anilist_match.as_ref().and_then(|m| m.format.clone()),
                episodes_total: anilist_match.as_ref().and_then(|m| m.episodes),
                season_label: anilist_match.and_then(|m| m.season_label),
            };
            if let Err(e) = state.app_handle.emit("anime-added", payload) {
                eprintln!("OtakuMesh: failed to emit anime-added event: {e}");
            }
        }
        Ok(false) => {}
        Err(e) => eprintln!("OtakuMesh: failed to ensure anime status: {e}"),
    }

    (StatusCode::OK, Json(EventResponse { ok: true }))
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
        .route("/anilist/callback", get(anilist_callback_handler))
        .route("/anilist/token", get(anilist_token_handler))
        .route("/mal/callback", get(mal_callback_handler))
        .with_state(state);

    if let Err(e) = axum::serve(listener, app).await {
        eprintln!("OtakuMesh: pairing server error: {e}");
    }
}

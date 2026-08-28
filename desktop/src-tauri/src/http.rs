use std::sync::LazyLock;
use std::time::Duration;
use tokio::sync::Mutex;
use tokio::time::Instant;

/// Identifies this app (and its version) to every site we talk to, per API
/// etiquette norms — lets a site's developers recognize and reach out about
/// our traffic instead of seeing anonymous requests.
pub const USER_AGENT: &str = concat!("OtakuMesh/", env!("CARGO_PKG_VERSION"));

/// Shared client carrying our User-Agent, reused across calls instead of a
/// fresh `reqwest::Client::new()` per request so connections get pooled.
pub static HTTP: LazyLock<reqwest::Client> = LazyLock::new(|| {
    reqwest::Client::builder()
        .user_agent(USER_AGENT)
        .build()
        .expect("static reqwest client config is valid")
});

/// Caps our outbound request rate to a site at roughly `per_second`, as a
/// proactive courtesy baseline so normal (and even bulk) use never looks
/// like abuse. Paired with `send_limited`'s 429/Retry-After handling below
/// for sites (like AniList, whose real limit is ~30/min rather than
/// per-second) that a flat per-second cap alone can still outrun during a
/// long burst.
pub struct RateLimiter {
    min_interval: Duration,
    last: Mutex<Option<Instant>>,
}

impl RateLimiter {
    fn new(per_second: f64) -> Self {
        Self {
            min_interval: Duration::from_secs_f64(1.0 / per_second),
            last: Mutex::new(None),
        }
    }

    async fn acquire(&self) {
        let mut last = self.last.lock().await;
        if let Some(prev) = *last {
            let elapsed = prev.elapsed();
            if elapsed < self.min_interval {
                tokio::time::sleep(self.min_interval - elapsed).await;
            }
        }
        *last = Some(Instant::now());
    }
}

pub static ANILIST_LIMITER: LazyLock<RateLimiter> = LazyLock::new(|| RateLimiter::new(2.0));
pub static MAL_LIMITER: LazyLock<RateLimiter> = LazyLock::new(|| RateLimiter::new(2.0));
pub static KITSU_LIMITER: LazyLock<RateLimiter> = LazyLock::new(|| RateLimiter::new(2.0));

/// Sends a request through the given site's rate limiter. If the site still
/// answers 429, waits out its `Retry-After` (capped at 60s, defaulting to 5s
/// if the header is missing) and retries exactly once — the backstop for
/// limits stricter than our flat per-second throttle already accounts for.
pub async fn send_limited(
    limiter: &RateLimiter,
    request: reqwest::RequestBuilder,
) -> Result<reqwest::Response, String> {
    let retry_request = request.try_clone();

    limiter.acquire().await;
    let response = request.send().await.map_err(|e| format!("request failed: {e}"))?;

    if response.status() == reqwest::StatusCode::TOO_MANY_REQUESTS {
        if let Some(retry_request) = retry_request {
            let wait = response
                .headers()
                .get(reqwest::header::RETRY_AFTER)
                .and_then(|v| v.to_str().ok())
                .and_then(|s| s.parse::<u64>().ok())
                .map(Duration::from_secs)
                .unwrap_or(Duration::from_secs(5))
                .min(Duration::from_secs(60));

            tokio::time::sleep(wait).await;
            limiter.acquire().await;
            return retry_request.send().await.map_err(|e| format!("request failed: {e}"));
        }
    }

    Ok(response)
}

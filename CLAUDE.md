# Otakumesh

Desktop app that auto-tracks anime you watch in the browser and keeps your
watch status in sync across AniList, MyAnimeList (MAL), and Kitsu.

Two subprojects, no shared package manager workspace — treat them independently:

- `desktop/` — Tauri v2 + React 19 + TypeScript + Vite. Rust backend in
  `desktop/src-tauri/src/`.
- `extension/` — Chrome extension (MV3). Plain TypeScript, no framework.

## How it fits together

The desktop app's local SQLite DB is the source of truth. The extension
detects what you're watching in the browser and reports it to the desktop
app over a local HTTP server the desktop app runs; the desktop app then
pushes updates out to whichever of AniList/MAL/Kitsu the anime is matched
against.

```
extension (content.ts) --DOM scrape--> background.ts --POST /event-->
  desktop app's local axum server (127.0.0.1:42821, pairing.rs)
    --> SQLite (source of truth) --> pushed out to AniList/MAL/Kitsu
```

- **Pairing**: `pairing.rs` runs the local axum server. A UUID pairing
  token is generated once, persisted to `pairing.json`. "Pairing mode"
  opens a 60s window during which the extension's `/pair` call claims the
  token. Routes: `/pair`, `/status`, `/event`, `/anilist/callback`,
  `/anilist/token`, `/mal/callback`.
- **Extension**: `content.ts` runs on `<all_urls>`, polls every 5s for a
  playing `<video>`, parses `document.title` against episode-number regexes,
  messages `background.ts` on a match. `background.ts` (service worker)
  holds the pairing token in `chrome.storage.local`, POSTs to `/event`,
  queues events locally when offline/unauthenticated and flushes on
  reconnect, polls `/status` every minute via `chrome.alarms`. `popup.ts`
  shows connect status and the pair button.
- **Detection → sync flow**: a watch event bumps local progress in
  `anime_status`. Each site's real list is also pulled wholesale into
  per-site snapshot tables on every sync. A "sync conflict" is a title
  where local disagrees with a site snapshot after matching by *normalized
  title string* (not ID — see Gotchas). Resolving a conflict pushes the
  chosen values to every matched site and re-syncs to verify the push
  landed (`verify_push`).
- **id_map.rs**: caches Fribb's community `anime-lists` JSON (AniList/MAL/
  Kitsu/AniDB/TVDB/IMDB cross-IDs) into `id_mappings`, refreshed on startup
  if >7 days stale or on manual refresh. Used only for de-duplicating
  search results across sites — not used for conflict/sync matching.
- **http.rs**: NOT the pairing server. It's the shared outbound
  `reqwest::Client` + a 2 req/s per-site rate limiter with 429/Retry-After
  handling, used by `anilist.rs`/`mal.rs`/`kitsu.rs` for all outbound API
  calls.

## Data model (SQLite, `db.rs`)

- `watch_events` — raw detections from the extension
- `app_config` — generic key-value settings (OAuth tokens/ids/usernames
  per provider, e.g. `ANILIST_ACCESS_TOKEN_KEY`)
- `anime_status` — one row per title: status, progress_override, score,
  notes, rewatch, dates (this is local's source of truth)
- `anime_tags` + `tags`
- `anilist_media_list` / `mal_media_list` / `kitsu_media_list` — per-site
  snapshots refreshed on every sync
- `id_mappings` + `id_map_meta` — Fribb cross-ID cache

## Auth (per-provider quirks)

- **AniList**: OAuth implicit grant (`response_type=token`), `client_id`
  from build-time `VITE_ANILIST_CLIENT_ID`. Client-side callback page
  extracts the token from the URL fragment.
- **MAL**: PKCE with `code_challenge_method=plain` only. Requires a
  **user-supplied client ID** (no shared app) — set via the pairing flow
  or `VITE_MAL_CLIENT_ID`.
- **Kitsu**: no dev portal — direct username/password OAuth password
  grant; credentials are never stored, only the resulting tokens.

## Gotchas worth knowing before touching sync code

- Scores are normalized internally to AniList's 0-100 scale and converted
  per-site only at push time. AniList itself respects the user's own
  `score_format` (fetched/cached via `ANILIST_SCORE_FORMAT_KEY`). MAL
  score = `score/10` rounded.
- Completing a title uses the *max* known episode total across all
  matched sites for local's own total, but each site's own known total
  when pushing to that site — avoids inconsistent "12/14 completed" states.
- Title matching for conflict detection / local merge is by **normalized
  title string**, not by ID. `id_mappings` (Fribb) is only consulted
  during search dedup, never during sync/conflict matching. A title from
  Search can surface via whichever site's hit seeded the merge (e.g.
  AniList's romaji title), which won't always match MAL's/Kitsu's own
  title string for the same anime — so when *verifying* a push landed,
  look up the just-written row by the site's own numeric ID, not by
  re-matching on title.
- AniList GraphQL errors often return a generic `message: "Validation"`;
  the actual per-field reason lives in a separate `validation` object in
  the response that must be read separately to get a useful error message.

## Dev commands

- `desktop/`: `pnpm dev` (vite), `pnpm build` (`tsc && vite build`),
  `pnpm tauri dev` / `pnpm tauri build` for the full app, `cargo check`
  inside `src-tauri/` for a fast Rust-only check.
- `extension/`: `pnpm build` (`tsc && node scripts/build-dist.mjs`),
  `pnpm watch` for incremental `tsc -w`.

# OtakuMesh `v0.2.0`

A desktop app that auto-tracks anime you watch in the browser and keeps your watch status in sync across **AniList**, **MyAnimeList**, and **Kitsu** — no manual updating, no picking a single "main" site.

> **Windows 10/11 only** for the desktop app. The browser extension works in Chrome, Edge, Opera, Brave, and Firefox (Safari not yet supported).

---

## How It Works

1. The **browser extension** runs quietly on every page, watching for a playing `<video>` and parsing the episode number out of the page title — no site allow-list, no per-site setup. It works on basically any streaming site whose page title encodes the episode ("Episode 5", "Ep 5", "S1E5", etc).
2. It reports what you're watching to the **desktop app** over a local connection — nothing leaves your machine except the calls to AniList/MAL/Kitsu themselves.
3. The desktop app is the source of truth: it tracks your progress locally in SQLite, then pushes the update out to whichever of AniList/MAL/Kitsu that title is matched against, in the background.

---

## Features

### Automatic Watch Tracking
Detection is deliberately site-agnostic — there's no curated list of supported streaming sites to maintain. If a site's page title tells you what episode you're on, OtakuMesh can track it, including shows played through cross-origin embedded players.

### Three-Way Sync
Keeps AniList, MyAnimeList, and Kitsu all pointed at the same status, progress, and score. A newly detected title is matched against your existing lists automatically; if it's genuinely new, you get a one-click confirmation toast before anything is written.

### Sync Conflict Detection
If your local progress and a site's own list ever disagree (e.g. you updated something directly on AniList), OtakuMesh flags it as a conflict you resolve once, and pushes the resolution back out to every matched site.

### Local Library Matching
Point OtakuMesh at your local video folders and it matches them to tracked anime automatically (fuzzy name matching, Taiga-style). Once matched, **Play Next Episode** and **Open Folder** are one click away from the Anime List.

### Website Play Method
For anime you watch on a streaming site instead of a local file, OtakuMesh can open the next episode for you directly — it learns, per site, whether episode URLs are readable and predictable or need a search-and-click flow, and remembers what worked so future plays are instant.

### Background Jobs
Site pushes happen in the background and never block the UI. A Jobs page shows history (persisted for 30 days) and toasts surface anything that needs your attention.

### Auto-Updates
The desktop app checks for new releases on launch and can install them in place.

---

## Is This Safe?

| | |
|---|---|
| Network | AniList, MyAnimeList, and Kitsu APIs only, plus GitHub for update checks. No OtakuMesh server, no telemetry. |
| Browser extension | Reads the page title and `<video>` element state on pages you have open — doesn't read page content, form data, or credentials. |
| Credentials | OAuth tokens for each site are stored locally; Kitsu credentials are used once for login and never stored. |
| Data | Everything (watch history, matched titles, settings) lives in a local SQLite database on your machine. |

Source code is fully public under GPLv3 — build and verify it yourself.

---

## Requirements

- **Desktop app**: Windows 10 or 11 (64-bit)
- **Browser extension**: Chrome, Edge, Opera, Brave, or Firefox
- Account on at least one of AniList / MyAnimeList / Kitsu

---

## Installation

### Desktop app
1. Download the latest installer from [**Releases**](../../releases)
2. Run it — click **More info → Run anyway** if SmartScreen warns you (no code-signing certificate)
3. Pair the browser extension from the app's Extensions tab

### Browser extension
- **Chrome**: install from the [Chrome Web Store](https://chromewebstore.google.com/detail/jbahnoommojkalfpmbncbokenhedjdpd)
- **Edge**: install from [Edge Add-ons](https://microsoftedge.microsoft.com/addons/detail/otakumesh/lgggmbjhmleaagagknpegldkaloekckk)
- **Brave**: installs from the Chrome Web Store link above
- **Opera** and **Firefox**: both submitted and awaiting store review — install manually until they go live:
  1. Download `OtakuMesh-Extension-Chromium-vX.X.X.zip` (Opera) or `OtakuMesh-Extension-Firefox-vX.X.X.zip` (Firefox) from [**Releases**](../../releases), and unzip it
  2. **Opera**: open `opera://extensions`, enable Developer Mode, click **Load unpacked**, and select the unzipped folder
  3. **Firefox**: open `about:debugging#/runtime/this-firefox`, click **Load Temporary Add-on**, and select any file inside the unzipped folder (temporary add-ons are removed when Firefox restarts — a permanent install needs a signed build, not yet set up)

Once installed, click the OtakuMesh icon in your toolbar and pair it with the running desktop app (the app's Extensions tab has a matching row and Pair button for every browser above).

---

## Building From Source

```powershell
# Prerequisites: Node.js 20+, pnpm, Rust MSVC toolchain
rustup default stable-x86_64-pc-windows-msvc

git clone https://github.com/WyrmStudios/OtakuMesh.git
cd OtakuMesh

# Desktop app
cd desktop
pnpm install
pnpm tauri dev      # dev mode with hot reload
pnpm tauri build    # installer -> src-tauri/target/release/bundle/

# Browser extension
cd ../extension
pnpm install
pnpm build          # -> dist/chrome, dist/firefox
```

---

## Tech Stack

| Layer | Technology |
|---|---|
| Desktop frontend | React 19, TypeScript, Vite |
| Desktop shell | Tauri 2 |
| Desktop backend | Rust |
| Database | SQLite (local only) |
| Browser extension | Plain TypeScript, MV3 |

---

## Data & Privacy

- No account with OtakuMesh itself — it only talks to the sites you connect
- No telemetry
- All data stored locally (SQLite database + OAuth tokens on the desktop app's local app-data folder)

---

## License

GPLv3 — see [LICENSE](LICENSE).

---

## Contributing

Bug reports, feature requests, and PRs welcome via [GitHub Issues](../../issues). For large changes, open an issue first to align on approach.

---

*OtakuMesh is not affiliated with AniList, MyAnimeList, or Kitsu.*

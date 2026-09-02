## Privacy policy URL

Live at: https://wyrmstudios.github.io/OtakuMesh/privacy-policy.html —
served via GitHub Pages from `docs/privacy-policy.html` on the `main`
branch. Use this URL in every store submission form. Source file lives at
`docs/privacy-policy.html` in this repo (not duplicated under
`extension/store/` — this is the single canonical copy).

# Chrome Web Store / Edge Add-ons review-form answers

These stores' developer dashboards ask for this information in a
"Privacy practices" tab during submission. Answers below are grounded in
what the code actually does — confirmed by reading `manifest.chrome.json`
and every `fetch()` call in `src/background.ts`, all of which target only
`http://localhost:42821` (the OtakuMesh desktop app's local server). The
extension makes no other network request of any kind.

## Single purpose

> Detect which anime episode the user is currently watching in the
> browser (by reading the page title and video playback state) and report
> it to the user's own local OtakuMesh desktop application, so that app
> can track watch progress and sync it to AniList, MyAnimeList, and Kitsu
> on the user's behalf.

## Permission justifications

**storage**
> Stores the pairing token that links this extension to the user's own
> local OtakuMesh desktop app, and queues detected watch events locally
> when the desktop app is temporarily unreachable so they can be sent
> once it's back online.

**alarms**
> Used to check roughly once a minute whether the paired desktop app is
> still reachable, so the extension's popup can show accurate connection
> status without polling continuously.

**host_permissions — http://localhost/\***
> The extension's only network communication of any kind is with the
> user's own OtakuMesh desktop app, which runs a local HTTP server on
> 127.0.0.1 (loopback only, never exposed to the network). This
> permission is required to send detected watch events and pairing
> requests to that local server. The extension never sends data to any
> remote or third-party server.

**content_scripts — matches: `<all_urls>`, all_frames: true**
> OtakuMesh is designed to work on any anime streaming site without a
> hardcoded site list, by design — it needs to run on every page to look
> for a playing `<video>` element and parse the page title for an episode
> number. `all_frames: true` is required because some streaming sites
> embed their actual video player inside a cross-origin iframe rather
> than the top-level page.

## "Are you using remote code?"

**No.** All JavaScript is bundled in the extension package at submission
time (plain `tsc` output, no eval, no remotely-fetched or dynamically
injected scripts).

## Data usage disclosure

What is collected: page title text and video-playback state (readable,
not video content itself) from whatever page the user has open, purely to
detect an episode number and report it to the user's own desktop app.

- ☑ Website content (page title / DOM text read for episode detection)
- ☐ Personally identifiable information — not collected
- ☐ Health info — not collected
- ☐ Financial and payment info — not collected
- ☐ Authentication info — not collected (OAuth with AniList/MAL/Kitsu is
  handled entirely by the separate desktop app, outside this extension's
  own permissions/scope)
- ☐ Personal communications — not collected
- ☐ Location — not collected
- ☐ Web history — not collected/stored beyond the current page being
  actively watched (no browsing history is read or retained)
- ☐ User activity — not collected beyond the current tab's video
  playback state, needed for the extension's core function

Certifications (all true for this extension):
- Does not sell or transfer user data to third parties, outside of
  approved use cases
- Does not use or transfer user data for purposes unrelated to the item's
  single purpose
- Does not use or transfer user data to determine creditworthiness or for
  lending purposes

## Opera Add-ons submission notes

Sourced from https://help.opera.com/en/extensions/publishing-guidelines/
(the developer-terms page at addons.opera.com/developer/terms/ sits behind
Opera-account login and couldn't be read directly — it's the standard
click-through agreement accepted when creating a developer account, not a
per-submission form; nothing there is expected to require code changes).

**Package**: same `dist/otakumesh-chrome.zip` used for Chrome/Edge — Opera
is Chromium-based and accepts the same MV3 package, no separate manifest
needed (confirmed by the same reasoning already applied for Edge).

**Category**: the help-docs category list above is stale — the live
submission form (confirmed via screenshot) actually offers Accessibility,
Appearance, Blockchain & Cryptocurrency, Developer Tools, Downloads,
**Fun**, Music, News & Weather, Privacy & Security, Productivity, Search,
Shopping, Social, Translation. No "Entertainment" option exists, so
`listing.md`'s primary choice doesn't map directly. Closest fit: **Fun**
— same reasoning as the original Entertainment pick (an anime-tracking
tool belongs where topic-browsers would look, not filed under general
task tools). Productivity remains the defensible fallback if a reviewer
pushes back, for the same "automates a repetitive manual task" reason
noted in `listing.md`.

**Version string**: manifest's `"0.1.0"` is valid (1-4 dot-separated
integers, no leading zeros).

**Icon**: mandatory dedicated icon — already satisfied, `icons/icon128.png`
et al. ship in the package and are wired into `manifest.chrome.json`.

**Screenshots — blocking, not yet produced**: Opera's spec is stricter
than Chrome/Edge's and different in shape:
- Preferred 612×408, max 800×600 (not the 1280×800 Chrome/Edge want)
- White background required
- Must show the extension's own functionality *and* where it sits in the
  browser UI
- Must NOT show other extensions, unrelated tabs, or a customized browser
  — default UI only, other extensions disabled during capture
This has to be a real screenshot taken in an actual Opera window (the
guidelines are explicit about default/undecorated browser chrome), so it
isn't something to fake programmatically — needs the user to open Opera
with only this extension installed, pin the popup open (ideally paired
and mid-detection, to actually show functionality), and capture at/near
612×408 on a plain white page or crop to a white surround.

**License — needs a decision before submitting**: Opera's marketplace
defaults every listing to the "Creative Commons
Attribution-NonCommercial-NoDerivatives 4.0 International" license unless
the developer supplies a custom EULA at submission time. This project
ships under GPLv3 (`LICENSE` at repo root) — CC BY-NC-ND's non-commercial/
no-derivatives terms directly contradict GPLv3's copyleft permissions
(commercial use and modification are both explicitly allowed under GPL).
Leaving Opera's default in place would misstate the actual license users
get. Fix: when the submission form offers a custom EULA/license field,
paste in or link the GPLv3 text — the repo's own `LICENSE` file is public
at https://github.com/WyrmStudios/OtakuMesh/blob/main/LICENSE and can be
used directly rather than needing a new hosted copy.

**Support page (optional)**: the GitHub repo itself
(https://github.com/WyrmStudios/OtakuMesh) covers everything the
guidelines ask for — release notes (commit history/releases), usage
instructions (README), and contact (issues) — so no dedicated page needs
building.

**Testing note (developer-side, not a submission field)**: guidelines ask
that the extension be tested on both macOS and Windows under varying
bandwidth before submitting. Only Windows has been exercised so far in
this project (per CLAUDE.md/dev environment) — worth a manual check on
macOS if the user has access, though nothing in `content.ts`/
`background.ts` is Windows-specific (pure `chrome.*`/DOM APIs), so a
platform-specific failure would be surprising.

## Firefox AMO note

`tsconfig.json` compiles with plain `tsc` (no bundler, no minifier/
terser) — the shipped `background.js`/`content.js`/`popup.js` are
readable TypeScript-to-JS output with original names intact, not
minified or obfuscated. AMO's "submit source code" requirement is
specifically for code reviewers can't read as-is (minified/obfuscated/
built via a bundler that mangles names); since that doesn't apply here,
a separate source upload should not be required — but if AMO's automated
validator flags it anyway, the fix is just uploading a zip of the
`extension/` source directory (already public on GitHub regardless).

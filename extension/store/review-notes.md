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

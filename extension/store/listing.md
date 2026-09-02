# Store listing content

Shared across Chrome Web Store, Edge Add-ons, and Opera Add-ons (Firefox
AMO reuses the same description text, trimmed to its own length limits if
needed).

## Name

OtakuMesh

## Summary / short description (Chrome/Edge limit: 132 characters)

Auto-tracks anime you watch in the browser and syncs progress to AniList, MyAnimeList, and Kitsu.

(99 characters — well under the 132 limit.)

## Category

Entertainment (primary — this is an anime-tracking tool, so it belongs
where users browsing by topic would expect to find it, not filed under
general task-management tools). Fall back to Productivity if a store's
taxonomy has no Entertainment bucket for extensions — it's still a
defensible fit since the extension automates a repetitive manual task.

Opera specifically has neither label — its live category list is
Accessibility, Appearance, Blockchain & Cryptocurrency, Developer Tools,
Downloads, Fun, Music, News & Weather, Privacy & Security, Productivity,
Search, Shopping, Social, Translation. Use **Fun** there (see
`review-notes.md`'s Opera section).

## Full description

```
OtakuMesh automatically detects what anime you're watching in your
browser and keeps your watch progress in sync across AniList,
MyAnimeList, and Kitsu — no manual updating required.

HOW IT WORKS
This extension is the browser-side half of OtakuMesh. It watches for a
playing video and reads the episode number from the page title, then
reports it to the OtakuMesh desktop app running on your own computer.
The desktop app is what actually updates your lists on AniList, MAL,
and Kitsu — this extension itself never talks to those services
directly, and never sends anything to a remote server. All
communication is with http://localhost on your own machine.

You need the free OtakuMesh desktop app installed and running for this
extension to do anything: https://github.com/WyrmStudios/OtakuMesh

WORKS ON ANY STREAMING SITE
OtakuMesh doesn't use a fixed list of supported sites. It looks for any
playing video and a page title that encodes an episode number (things
like "Episode 12", "Ep. 12", or "S1E12"), so it works on whatever site
you're already using — no per-site setup.

WHAT IT DOESN'T DO
- It doesn't host, stream, link to, or provide access to any video
  content itself.
- It doesn't collect or transmit any personal data to us or to any
  third party. Everything detected is sent only to your own local
  OtakuMesh desktop app.
- It doesn't work without the desktop app — this extension is a
  detector/reporter only.

PRIVACY
See the full privacy policy: https://wyrmstudios.github.io/OtakuMesh/privacy-policy.html

OPEN SOURCE
OtakuMesh is open source. Source code and issue tracker:
https://github.com/WyrmStudios/OtakuMesh
```

(The `[privacy policy URL]` placeholder gets filled in with the actual
published URL — see `privacy-policy.md` in this folder.)

## Screenshots

Not yet produced. Each store wants at least one 1280×800 (or 640×400)
screenshot. Reasonable candidates once available: the desktop app's
sidebar showing a "currently watching" detection, and/or the Anime List
view. Extension itself has very little UI (a popup with connect
status/pair button) — a screenshot of that popup is also worth including
since some reviewers expect at least one screenshot of the item being
listed itself, not just its companion app.

## Promotional images

Optional on Chrome Web Store (small tile 440×280, marquee 1400×560) —
skip for initial submission, can be added later without a re-review.

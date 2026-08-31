interface WatchEvent {
  title: string;
  episode: number | null;
  progressPercent: number;
  url: string;
  detectedAt: number;
}

interface WatchTick {
  rawTitle: string;
  parsedTitle: string | null;
  episode: number | null;
  currentTime: number;
  duration: number;
  url: string;
  detectedAt: number;
}

// Separators seen between a show title and an episode marker across
// streaming sites: whitespace, colon, pipe, underscore, hyphen, en dash,
// em dash. Kept as one class reused across every pattern below.
const SEP = "[\\s:|_–—-]";

const TITLE_PATTERNS: RegExp[] = [
  new RegExp(`^(.*?)${SEP}+episode${SEP}*(?:#|no\\.?\\s*)?(\\d+)`, "i"),
  new RegExp(`^(.*?)${SEP}+ep\\.?${SEP}*(?:#|no\\.?\\s*)?(\\d+)`, "i"),
  // "S1E5" / "Season 1 Episode 5" / "Season 1 - Episode 5" — the gap
  // between the season number and the "E"/"Episode" marker allows the same
  // separator set, not just whitespace, since sites commonly dash-join them.
  new RegExp(`^(.*?)\\bS(?:eason)?\\s*\\d+${SEP}*E(?:pisode)?\\.?${SEP}*(\\d+)`, "i"),
];

// Aggregator/streaming sites routinely prefix a page title with a
// call-to-action verb ("Watch Naruto Episode 1 ...") that would otherwise
// get captured as part of the show title. Stripped before matching.
const LEADING_NOISE = /^(?:watch|watching|stream|streaming)\s+/i;

// Dub/sub/quality annotations that show up inline in scraped titles (e.g.
// "Show Name (Dub) Episode 5", "Show Name [1080p] - Ep 5") but aren't part
// of the real title and would otherwise get passed on to AniList matching.
const JUNK_TAG = /[[(](?:dub(?:bed)?|sub(?:bed)?|english\s+(?:dub|sub)(?:bed)?|uncensored|censored|1080p|720p|480p|\bhd\b|\btv\b)[\])]/gi;

function cleanTitle(raw: string): string {
  return raw.replace(JUNK_TAG, " ").replace(/\s+/g, " ").trim();
}

function parseTitle(rawTitle: string): { title: string; episode: number } | null {
  const source = rawTitle.replace(LEADING_NOISE, "");
  for (const pattern of TITLE_PATTERNS) {
    const match = source.match(pattern);
    if (!match) continue;
    const title = cleanTitle(match[1]);
    // A pattern can technically match with nothing but junk/whitespace
    // ahead of the episode marker (e.g. "(Dub) Episode 5") — that's not a
    // usable title, so keep checking the remaining patterns instead of
    // returning garbage.
    if (!title) continue;
    return { title, episode: Number(match[2]) };
  }
  // No pattern matched — page title gives no episode signal, so there's nothing
  // to report yet. Sending it anyway is how a YouTube vlog ends up looking like
  // a "detected" anime. Real confidence scoring + confirm-once belongs here later.
  return null;
}

function findPrimaryVideo(): HTMLVideoElement | null {
  const videos = Array.from(document.querySelectorAll("video"));
  return videos.find((v) => v.readyState > 0 && v.duration > 60) ?? null;
}

// Prefixed and always-on (not behind a debug flag) so detection issues on a
// given site can be diagnosed straight from the page's own console — filter
// by "Otakumesh" to cut through a site's own noise/other extensions' logs.
const LOG_PREFIX = "[Otakumesh]";
function log(...args: unknown[]): void {
  console.log(LOG_PREFIX, ...args);
}

let lastReportedAt = 0;
const REPORT_INTERVAL_MS = 15000;

const isTopFrame = window.top === window.self;
const frameLabel = isTopFrame ? "top" : "sub";

log(`content script loaded (frame=${frameLabel}, url=${location.href})`);

// Many streaming/aggregator sites (AnimePahe among them) render the actual
// <video> inside a cross-origin embed iframe (kwik.si-style hosts) rather
// than on the top-level page. With `all_frames: true` this content script
// runs inside that iframe too and can see the <video> there — but the
// iframe's own document.title/location.href belong to the embed host, not
// the real page, and same-origin policy blocks reading window.top directly
// across origins. So a sub-frame instance asks the background script for
// the tab's actual title/url (populated from `sender.tab`, which reflects
// the real tab regardless of which frame sent the message) instead of
// trusting its own document.title.
async function resolvePageInfo(): Promise<{ title: string; url: string }> {
  if (isTopFrame) return { title: document.title, url: location.href };
  try {
    const res = (await chrome.runtime.sendMessage({ type: "get-tab-title" })) as
      | { title: string | null; url: string | null }
      | undefined;
    return { title: res?.title ?? document.title, url: res?.url ?? location.href };
  } catch {
    return { title: document.title, url: location.href };
  }
}

let lastVideoSeen = false;

async function reportProgress(): Promise<void> {
  const video = findPrimaryVideo();
  if (!video || video.paused || !video.duration) {
    if (lastVideoSeen) {
      log(`lost playing <video> (frame=${frameLabel})`);
      lastVideoSeen = false;
    }
    return;
  }
  if (!lastVideoSeen) {
    log(`found playing <video> (frame=${frameLabel}, duration=${video.duration.toFixed(0)}s)`);
    lastVideoSeen = true;
  }

  const now = Date.now();
  const { title: pageTitle, url: pageUrl } = await resolvePageInfo();
  const parsed = parseTitle(pageTitle);
  log(`tick (frame=${frameLabel}): rawTitle=${JSON.stringify(pageTitle)} parsed=${JSON.stringify(parsed)}`);

  // Sent every tick (5s) regardless of whether the title parses — this is
  // the live "you're watching something" signal for the sidebar indicator,
  // separate from the throttled/regex-gated watch-event below that drives
  // actual progress tracking.
  const tick: WatchTick = {
    rawTitle: pageTitle,
    parsedTitle: parsed ? parsed.title : null,
    episode: parsed ? parsed.episode : null,
    currentTime: video.currentTime,
    duration: video.duration,
    url: pageUrl,
    detectedAt: now,
  };
  chrome.runtime.sendMessage({ type: "watch-tick", payload: tick });

  if (now - lastReportedAt < REPORT_INTERVAL_MS) return;
  lastReportedAt = now;

  if (!parsed) return;
  const { title, episode } = parsed;
  const progressPercent = Math.round((video.currentTime / video.duration) * 100);

  const event: WatchEvent = {
    title,
    episode,
    progressPercent,
    url: pageUrl,
    detectedAt: now,
  };

  log(`sending watch-event (frame=${frameLabel})`, event);
  chrome.runtime.sendMessage({ type: "watch-event", payload: event });
}

// "Website" Play Method support: after the desktop app opens a site's
// homepage for `play_next_episode`, it arms a one-shot pending-search
// record keyed by that site's origin. Every top-frame page load — any
// site, not just streaming ones, since content.ts runs everywhere — asks
// the desktop app (via background.ts) whether it's the tab that request was
// meant for; almost always the answer is "no pending search" and this is a
// no-op. On a match, `fillSearchBox` looks for a search input using generic
// heuristics (no per-site selectors) and types the anime's title into it
// character-by-character (see `typeIntoInput`). It never dispatches a
// synthetic Enter/form-submit itself — an early version did, but on a
// classic GET-based search form that fires a real navigation to a
// `?query=...` results URL, and there's no generic way to know a given
// site's submit behavior. Instead, after typing, `clickFirstResult` waits
// briefly for a live suggestions dropdown to render and clicks the nearest
// new match itself (confirmed real-world need: some sites' Enter key does
// nothing at all, only clicking a suggestion navigates anywhere). If no
// dropdown shows up in time, the box is simply left filled for the user to
// submit by hand — covers the other real-world case, a plain Enter-submits
// search. This still can't jump straight to a specific episode — see the
// "Website Play Method" section in CLAUDE.md for why full per-site
// deep-linking isn't feasible generically.
const SEARCH_INPUT_SELECTORS = [
  'input[type="search"]',
  'input[name*="search" i]',
  'input[id*="search" i]',
  'input[placeholder*="search" i]',
  'form[role="search"] input[type="text"]',
  'form[role="search"] input:not([type])',
  '.search input[type="text"]',
  '.search-box input',
  '.search-form input',
  '#search input',
];

function isVisible(el: HTMLElement): boolean {
  return el.offsetParent !== null || el.getClientRects().length > 0;
}

function findSearchInput(): HTMLInputElement | null {
  for (const selector of SEARCH_INPUT_SELECTORS) {
    // readonly/disabled excluded here (and picked up by findSearchTrigger
    // instead, below) — a readonly input never accepted real typed input
    // anyway, and is itself a common "click to open the real search UI"
    // trigger pattern (see findSearchTrigger's doc comment).
    const match = Array.from(document.querySelectorAll<HTMLInputElement>(selector)).find(
      (el) => isVisible(el) && !el.readOnly && !el.disabled,
    );
    if (match) return match;
  }
  return null;
}

// Some sites don't expose a directly-fillable search input at all — the
// visible "Search..." element is a trigger (a button, or a readonly-looking
// input) that opens a modal/command-palette containing the real input.
// Confirmed real case: a site whose sidebar shows a "Search Shows..." box
// with a "/" shortcut hint that only reveals an actual <input> once clicked.
// Tried only when findSearchInput comes up empty (or only found a
// readonly/disabled one), same generic-heuristics-no-per-site-selectors
// approach as the rest of this file.
const SEARCH_TRIGGER_SELECTORS = [
  'button[aria-label*="search" i]',
  '[role="button"][aria-label*="search" i]',
  'a[aria-label*="search" i]',
  'button[class*="search" i]',
  'a[class*="search" i]',
  '[data-testid*="search" i]',
  '.search-trigger',
  '.search-toggle',
];

const SEARCH_TRIGGER_TEXT_SELECTOR = 'button, [role="button"], a, [onclick]';
const SEARCH_TRIGGER_TEXT_MAX_LEN = 40;

function findSearchTrigger(): HTMLElement | null {
  // A readonly/disabled input matching the same search-ish attribute
  // conventions findSearchInput uses is itself a click-to-open trigger.
  for (const selector of SEARCH_INPUT_SELECTORS) {
    const match = Array.from(document.querySelectorAll<HTMLInputElement>(selector)).find(
      (el) => isVisible(el) && (el.readOnly || el.disabled),
    );
    if (match) return match;
  }
  for (const selector of SEARCH_TRIGGER_SELECTORS) {
    const match = Array.from(document.querySelectorAll<HTMLElement>(selector)).find(isVisible);
    if (match) return match;
  }
  // Last resort: any clickable element whose own short visible text is
  // literally about searching (e.g. "Search Shows...", "Search") — covers
  // sites with no search-related class/aria-label/data-testid at all.
  const candidates = Array.from(document.querySelectorAll<HTMLElement>(SEARCH_TRIGGER_TEXT_SELECTOR)).filter(isVisible);
  return (
    candidates.find((el) => {
      const text = (el.textContent ?? "").trim();
      return text.length > 0 && text.length <= SEARCH_TRIGGER_TEXT_MAX_LEN && /search/i.test(text);
    }) ?? null
  );
}

// Setting `.value` directly doesn't notify a framework-controlled input
// (React et al. wrap the native setter to track changes) — going through
// the prototype's own setter first, then dispatching the events by hand,
// is what makes the site's own JS see the change as if the user typed it.
const NATIVE_VALUE_SETTER = Object.getOwnPropertyDescriptor(window.HTMLInputElement.prototype, "value")?.set;

// A single bulk value-set + one input/change event pair is enough for a
// plain React-style controlled input, but a live-search/autocomplete
// dropdown is often wired to actual per-keystroke events (keydown/keyup),
// not just the value change — confirmed on a real site where filling the
// box this way updated the site's own URL-synced query string but never
// rendered its suggestions dropdown. Typing character-by-character with a
// real keydown/keyup around each step is what a UI-testing library like
// Testing Library's `userEvent.type` does for exactly this reason, so it's
// applied here too rather than guessing at one specific framework's event
// wiring.
async function typeIntoInput(input: HTMLInputElement, text: string): Promise<void> {
  let typed = "";
  for (const char of text) {
    typed += char;
    input.dispatchEvent(new KeyboardEvent("keydown", { key: char, bubbles: true }));
    NATIVE_VALUE_SETTER?.call(input, typed);
    input.dispatchEvent(new Event("input", { bubbles: true }));
    input.dispatchEvent(new KeyboardEvent("keyup", { key: char, bubbles: true }));
    await new Promise((r) => setTimeout(r, 20));
  }
  input.dispatchEvent(new Event("change", { bubbles: true }));
}

// Character-by-character typing scales badly with title length: at 20ms/char
// a long title (confirmed real case: a 90+ character English light-novel-
// style title) takes 1.8s+ and fires a keydown/keyup pair per character —
// on a site whose live search re-fetches (and cancels the previous fetch)
// on every keystroke, that's dozens of rapid-fire cancel/refetch cycles,
// which is a plausible reason typing broke for that title while manually
// pasting it worked fine (confirmed by the user). A real paste doesn't send
// per-character keyboard events at all — it sets the value in one shot and
// fires a single 'input' event — so this mimics that instead of typing for
// titles past the threshold. Short titles still go through `typeIntoInput`,
// since AnimePahe's own suggestions dropdown was confirmed to need real
// per-keystroke events to render at all (see CLAUDE.md/memory) — a single
// bulk set isn't guaranteed to trigger every site's dropdown the way typing
// does, so this isn't used unconditionally.
const PASTE_THRESHOLD_LENGTH = 40;

function pasteIntoInput(input: HTMLInputElement, text: string): void {
  const dataTransfer = new DataTransfer();
  dataTransfer.setData("text/plain", text);
  input.dispatchEvent(new ClipboardEvent("paste", { bubbles: true, clipboardData: dataTransfer }));
  NATIVE_VALUE_SETTER?.call(input, text);
  input.dispatchEvent(new Event("input", { bubbles: true }));
  input.dispatchEvent(new Event("change", { bubbles: true }));
}

// Many sites don't submit on Enter at all — typing shows a live suggestions
// dropdown and the user clicks the match they want (confirmed: on one real
// site, Enter did nothing, only clicking a suggestion navigated anywhere).
// Two earlier versions tried to find "the" result purely from DOM/CSS
// structure (new-since-typing + close below the input + horizontally
// aligned + inside a floating-positioned ancestor) — both still
// false-positived on real sites, clicking unrelated anime cards elsewhere
// on the page that happened to satisfy the positional checks. Structure
// alone can't tell "this element is about the anime I searched for" from
// "this element happens to sit in the right spot" — so matching is now by
// **text content** against the anime's own known name variants (canonical
// title, English, Romaji — a site's listing may use either) instead.
// `RESULT_ELEMENT_SELECTOR` is deliberately broad and generic (any link,
// list item, button, ARIA option, or plain heading/paragraph/span text —
// confirmed real case: anime.nexus renders each card's title inside a
// bare `<h3>` with no link/button/onclick of its own; `target.click()`
// below still navigates correctly since a click on a descendant of a real
// `<a href>` triggers that anchor's own default navigation behavior,
// browser-native, no `resolveClickTarget`-style ancestor walk needed here)
// rather than a per-site suggestion class. Among elements whose own text
// matches a known title variant, the
// diff-against-before-typing snapshot is kept as a *preference* (a
// freshly-rendered dropdown item beats an identical-looking pre-existing
// homepage card) but not a hard requirement, and proximity to the search
// input is only the final tiebreaker among remaining candidates — text
// matching is the primary signal now, position is secondary.
const RESULT_ELEMENT_SELECTOR = 'a, [role="option"], li, button, [onclick], h1, h2, h3, h4, h5, h6, p, span';
const RESULT_TEXT_MAX_LEN = 120;
const RESULT_WAIT_RETRY_MS = 200;
const RESULT_WAIT_TIMEOUT_MS = 4000;

function normalizeForMatch(text: string): string {
  return text
    .toLowerCase()
    .replace(/[^a-z0-9]+/g, " ")
    .trim()
    .replace(/\s+/g, " ");
}

function collectVisibleResultCandidates(): Set<Element> {
  return new Set(Array.from(document.querySelectorAll(RESULT_ELEMENT_SELECTOR)).filter((el) => isVisible(el as HTMLElement)));
}

// Finds elements whose own visible text names one of the anime's known
// title variants. Skips elements with a long text content (>120 chars) —
// those are containers wrapping the title plus unrelated text, not the
// title link itself — and drops any candidate that itself contains another
// candidate, keeping only the innermost/most specific matching element so
// a big wrapping `<li>` around a matching `<a>` doesn't get clicked instead
// of the link.
function collectTitleMatchCandidates(titleVariants: string[]): HTMLElement[] {
  const normVariants = titleVariants.map(normalizeForMatch).filter(Boolean);
  if (normVariants.length === 0) return [];
  const matches: HTMLElement[] = [];
  for (const el of Array.from(document.querySelectorAll<HTMLElement>(RESULT_ELEMENT_SELECTOR))) {
    if (!isVisible(el)) continue;
    const text = normalizeForMatch(el.textContent ?? "");
    if (!text || text.length > RESULT_TEXT_MAX_LEN) continue;
    if (normVariants.some((v) => text === v || text.includes(v) || v.includes(text))) {
      matches.push(el);
    }
  }
  return matches.filter((el) => !matches.some((other) => other !== el && el.contains(other)));
}

// Provider resolution feedback: closes the loop that was previously entirely
// missing for the dropdown/enter_click strategies — without this, a click
// (or failure to find anything to click) was never reported anywhere, so
// the desktop app's provider_resolution_cache never learned anything and a
// repeat "Play Next Episode" re-ran the full search every time. See
// "Provider resolution engine" in CLAUDE.md and ResolutionFeedbackRequest
// in pairing.rs for the request shape this mirrors.
interface ResolutionContext {
  title: string;
  preferenceId: number;
}

type ResolutionOutcome = "matched_anime" | "matched_episode" | "no_match" | "verified" | "verification_failed";

function reportResolutionFeedback(
  context: ResolutionContext,
  episode: number | null,
  outcome: ResolutionOutcome,
  matchConfidence?: string,
  matchedLabel?: string | null,
  searchMethod?: "dropdown" | "enter_click",
  titleVariantUsed?: string,
): void {
  chrome.runtime.sendMessage({
    type: "resolution-feedback",
    payload: {
      title: context.title,
      preferenceId: context.preferenceId,
      episode,
      outcome,
      matchConfidence,
      matchedLabel: matchedLabel ?? undefined,
      searchMethod,
      titleVariantUsed,
    },
  });
}

const ANIME_MATCH_STORAGE_KEY = "otakumesh_pending_anime_match";

interface StoredAnimeMatch {
  confidence: "exact_title" | "alt_title" | "fuzzy_title";
  href: string | null;
  // Which client-side path found this match — reported as searchMethod on
  // the eventual matched_anime feedback so the backend can learn
  // play_preferences.webpage_mode. "dropdown": a live suggestion was
  // clicked. "enter_click": had to fall back to pressing Enter and match on
  // the resulting results-listing page.
  method: "dropdown" | "enter_click";
  // The raw title-variant string that was typed/matched, when it wasn't the
  // primary (first) variant — reported as titleVariantUsed so the backend
  // can learn play_preferences.title_language. null when the primary
  // variant itself matched (nothing to learn beyond the default).
  variantUsed: string | null;
}

// A search-result click (clickFirstResult/findAndClickTitleMatch) runs on
// the page *before* the navigation it triggers — by the time the next page
// load can confirm the click actually reached an anime detail page (the
// "episode target, no stage" pending-search response), this content script
// instance is already gone. sessionStorage survives a same-tab/same-origin
// navigation and is what carries the click's confidence tier + href forward
// to that confirmation point.
function storeAnimeMatch(
  confidence: StoredAnimeMatch["confidence"],
  href: string | null,
  method: StoredAnimeMatch["method"],
  variantUsed: string | null,
): void {
  try {
    sessionStorage.setItem(ANIME_MATCH_STORAGE_KEY, JSON.stringify({ confidence, href, method, variantUsed }));
  } catch {
    // Rare sandboxed/private-mode contexts can throw here — losing this
    // hint just means the eventual matched_anime report falls back to a
    // default confidence tier, not a functional failure.
  }
}

function takeStoredAnimeMatch(): StoredAnimeMatch | null {
  try {
    const raw = sessionStorage.getItem(ANIME_MATCH_STORAGE_KEY);
    if (!raw) return null;
    sessionStorage.removeItem(ANIME_MATCH_STORAGE_KEY);
    return JSON.parse(raw) as StoredAnimeMatch;
  } catch {
    return null;
  }
}

// Whichever known title variant a clicked candidate's text equals exactly
// is "exact_title" for the primary (canonical) variant or "alt_title" for
// any other known variant; anything that only satisfied the substring
// match in collectTitleMatchCandidates is the weaker "fuzzy_title" tier.
function matchConfidenceFor(text: string, titleVariants: string[]): StoredAnimeMatch["confidence"] {
  const norm = normalizeForMatch(text);
  const [primary, ...rest] = titleVariants.map(normalizeForMatch);
  if (norm === primary) return "exact_title";
  if (rest.some((v) => norm === v)) return "alt_title";
  return "fuzzy_title";
}

const ANILIST_ANIME_LINK_RE = /anilist\.co\/anime\/(\d+)/i;
const MAL_ANIME_LINK_RE = /myanimelist\.net\/anime\/(\d+)/i;

// Many sites link their own metadata source (AniList/MAL) somewhere on an
// anime's detail page — when that link's id matches the id Otakumesh
// already knows for this title (from a real match on some other site), that
// beats any text-based tier. See the anilistId/malId fields on
// PendingSearchResponse for where these come from.
function pageLinksToKnownId(anilistId: number | null, malId: number | null): boolean {
  if (anilistId == null && malId == null) return false;
  for (const a of Array.from(document.querySelectorAll<HTMLAnchorElement>("a[href]"))) {
    const anilistMatch = a.href.match(ANILIST_ANIME_LINK_RE);
    if (anilistMatch && anilistId != null && Number(anilistMatch[1]) === anilistId) return true;
    const malMatch = a.href.match(MAL_ANIME_LINK_RE);
    if (malMatch && malId != null && Number(malMatch[1]) === malId) return true;
  }
  return false;
}

function pickClosestToInput(input: HTMLInputElement, candidates: HTMLElement[]): HTMLElement | null {
  const inputRect = input.getBoundingClientRect();
  const centerX = (inputRect.left + inputRect.right) / 2;
  const centerY = (inputRect.top + inputRect.bottom) / 2;
  let best: HTMLElement | null = null;
  let bestDist = Infinity;
  for (const el of candidates) {
    const rect = el.getBoundingClientRect();
    if (rect.width === 0 || rect.height === 0) continue;
    const dist = Math.hypot((rect.left + rect.right) / 2 - centerX, (rect.top + rect.bottom) / 2 - centerY);
    if (dist < bestDist) {
      bestDist = dist;
      best = el;
    }
  }
  return best;
}

// Waits briefly for the dropdown's debounced fetch to land, then clicks the
// best title-text match. Returns false (never throws) when nothing shows
// up within `timeoutMs` — the caller decides what that means (try the next
// title variant, or fall back to Enter); this function itself never reports
// a failure, since "no dropdown for this variant" isn't a final outcome on
// its own. `variantUsed` is the resolved "english"/"romaji" label for the
// variant that was just typed into `input` (null for the primary/canonical
// variant, or when it matches neither known name — see `variantLabelFor`)
// — stashed alongside the match so the eventual matched_anime report can
// credit the variant that actually worked.
async function clickFirstResult(
  input: HTMLInputElement,
  titleVariants: string[],
  before: Set<Element>,
  timeoutMs: number,
  variantUsed: string | null,
): Promise<boolean> {
  const deadline = Date.now() + timeoutMs;
  while (Date.now() < deadline) {
    const candidates = collectTitleMatchCandidates(titleVariants);
    if (candidates.length > 0) {
      const freshlyShown = candidates.filter((el) => !before.has(el));
      const pool = freshlyShown.length > 0 ? freshlyShown : candidates;
      const target = pickClosestToInput(input, pool);
      if (target) {
        const href = target instanceof HTMLAnchorElement ? target.href : null;
        storeAnimeMatch(matchConfidenceFor(target.textContent ?? "", titleVariants), href, "dropdown", variantUsed);
        target.click();
        log("clicked search result matching title text");
        return true;
      }
    }
    await new Promise((r) => setTimeout(r, RESULT_WAIT_RETRY_MS));
  }
  return false;
}

const SEARCH_FILL_RETRY_MS = 300;
const SEARCH_FILL_TIMEOUT_MS = 6000;
// When a preference has already learned "enter_click" for this site (see
// "Auto-detect webpage play strategy" in CLAUDE.md), the dropdown-probe
// still runs first — it's never skipped outright, so a site that starts
// showing a dropdown later is still caught — but only waits this long
// instead of the full RESULT_WAIT_TIMEOUT_MS, since there's already good
// reason to expect nothing will show up.
const SEARCH_HINT_SHORT_WAIT_MS = 800;

// "enter_click" sites have no live suggestions dropdown at all — Enter
// navigates straight to a results-listing page instead. Dispatched as a
// real keydown/keypress/keyup sequence (not `form.requestSubmit()`) so the
// site's own JS/native form handling decides how to submit, same reasoning
// documented above for why an earlier version's forced submit was reverted.
function submitViaEnter(input: HTMLInputElement): void {
  const opts = { key: "Enter", code: "Enter", keyCode: 13, which: 13, bubbles: true };
  input.dispatchEvent(new KeyboardEvent("keydown", opts));
  input.dispatchEvent(new KeyboardEvent("keypress", opts));
  input.dispatchEvent(new KeyboardEvent("keyup", opts));
}

const SEARCH_HINT_STORAGE_KEY = "otakumesh_pending_search_hint";

// Mirrors storeAnimeMatch/takeStoredAnimeMatch's sessionStorage bridge:
// submitViaEnter's navigation happens on this page but the confirmation
// (the next page load's /pending-search poll) happens in a fresh content
// script instance, so a plain in-memory flag can't survive the hop.
function storeSearchActionHint(): void {
  try {
    sessionStorage.setItem(SEARCH_HINT_STORAGE_KEY, "1");
  } catch {
    // Losing this hint just means the next page load's poll omits
    // afterEnterSubmit, which only costs re-trying the dropdown-wait step
    // that already failed — not a functional failure.
  }
}

function takeSearchActionHint(): boolean {
  try {
    const had = sessionStorage.getItem(SEARCH_HINT_STORAGE_KEY) != null;
    sessionStorage.removeItem(SEARCH_HINT_STORAGE_KEY);
    return had;
  } catch {
    return false;
  }
}

// Which semantic label ("english"/"romaji") a query string corresponds to,
// for reporting titleVariantUsed — the raw matched text alone doesn't carry
// this, so it's resolved by comparing the exact variant string that was
// typed against the anime's own known title_english/title_romaji (echoed on
// PendingSearchResponse). null for the primary/canonical variant, or when
// neither is known/matches (nothing learnable).
function variantLabelFor(variant: string, titleEnglish: string | null, titleRomaji: string | null): string | null {
  const norm = normalizeForMatch(variant);
  if (titleEnglish && normalizeForMatch(titleEnglish) === norm) return "english";
  if (titleRomaji && normalizeForMatch(titleRomaji) === norm) return "romaji";
  return null;
}

function clearInput(input: HTMLInputElement): void {
  NATIVE_VALUE_SETTER?.call(input, "");
  input.dispatchEvent(new Event("input", { bubbles: true }));
}

// Polls briefly rather than trying once at page load, since a search box on
// an SPA-style homepage can still be rendering after document_idle.
//
// Probe-then-fallback, replacing what used to be a static pre-declared
// mode (see "Auto-detect webpage play strategy" in CLAUDE.md): tries each
// known title-name variant in turn (canonical first, then English/Romaji)
// against the dropdown-probe — some sites' own search index only recognizes
// one specific spelling as a query, so a dropdown that renders nothing for
// one variant may still render fine for another. `searchHint` only shortens
// the per-variant wait when a preference has already learned "enter_click"
// for this site; it's still probed every time, never skipped. If every
// variant's dropdown-probe comes up empty, falls back to submitting Enter
// with the primary variant — the resulting results-page navigation is
// handled separately by `findAndClickTitleMatch` once the next page load
// reports the "results" pending-search stage. (Variant retry stops there:
// once Enter causes a real navigation, retrying a different query would
// mean navigating back to re-arm the search box, which needs backend
// support this design deliberately doesn't add — see CLAUDE.md.)
async function fillSearchBox(
  titleVariants: string[],
  searchHint: "dropdown" | "enter_click" | null,
  context: ResolutionContext | null,
  episode: number | null,
  titleEnglish: string | null,
  titleRomaji: string | null,
): Promise<void> {
  const deadline = Date.now() + SEARCH_FILL_TIMEOUT_MS;
  let triggerClicked = false;
  while (Date.now() < deadline) {
    const input = findSearchInput();
    if (!input && !triggerClicked) {
      const trigger = findSearchTrigger();
      if (trigger) {
        triggerClicked = true;
        trigger.click();
        log("no fillable search input yet — clicked a likely search-trigger element to open it");
      }
    }
    if (input) {
      input.focus();
      const waitMs = searchHint === "enter_click" ? SEARCH_HINT_SHORT_WAIT_MS : RESULT_WAIT_TIMEOUT_MS;
      for (let i = 0; i < titleVariants.length; i++) {
        const variant = titleVariants[i];
        if (i > 0) clearInput(input);
        const before = collectVisibleResultCandidates();
        if (variant.length > PASTE_THRESHOLD_LENGTH) {
          pasteIntoInput(input, variant);
          log(`pasted search box (title too long to type reliably: ${variant.length} chars)`);
        } else {
          await typeIntoInput(input, variant);
          log(`filled search box with ${JSON.stringify(variant)}`);
        }
        const variantLabel = i > 0 ? variantLabelFor(variant, titleEnglish, titleRomaji) : null;
        const clicked = await clickFirstResult(input, titleVariants, before, waitMs, variantLabel);
        if (clicked) return;
      }
      storeSearchActionHint();
      submitViaEnter(input);
      log("no dropdown match for any known title variant — submitted search via Enter as fallback");
      return;
    }
    await new Promise((r) => setTimeout(r, SEARCH_FILL_RETRY_MS));
  }
  log("pending search: no search box found on page within timeout");
  if (context) reportResolutionFeedback(context, episode, "no_match");
}

// "enter_click" mode's results-page stage: no live input to anchor a
// proximity tiebreaker against (this is a fresh page load, not a dropdown
// under a search box), so the first visible title-text match is taken as-is.
// Reuses `resolveClickTarget` since a results listing has the same
// number/link-in-a-sibling-element shape a numbered episode grid can have.
async function findAndClickTitleMatch(
  titleVariants: string[],
  context: ResolutionContext | null,
  episode: number | null,
): Promise<boolean> {
  const deadline = Date.now() + RESULT_WAIT_TIMEOUT_MS;
  while (Date.now() < deadline) {
    const candidates = collectTitleMatchCandidates(titleVariants);
    if (candidates.length > 0) {
      const matchedText = candidates[0].textContent ?? "";
      const target = resolveClickTarget(candidates[0]);
      const href = target instanceof HTMLAnchorElement ? target.href : null;
      storeAnimeMatch(matchConfidenceFor(matchedText, titleVariants), href, "enter_click", null);
      target.click();
      log("clicked results-page match for title text");
      return true;
    }
    await new Promise((r) => setTimeout(r, RESULT_WAIT_RETRY_MS));
  }
  if (context) reportResolutionFeedback(context, episode, "no_match");
  return false;
}

// Second half of the "Website" Play Method flow: once the search-result
// click (above) navigates to the anime's own detail page, the desktop app's
// pending-search record has already advanced to its second stage (see
// `PendingSearchStage` in pairing.rs) and now hands back a target episode
// number instead of title variants. `findAndClickEpisode` looks for that
// episode in whatever listing the page renders (a grid of numbered cards,
// a "Episode N" list, etc.) using the same Episode N / Ep N / E05 markers
// `parseTitle` (above) and library.rs's `find_next_episode_file` already
// parse elsewhere in this project, applied here to an episode-list
// element's own text instead of a page title or filename. Matching is
// anchored to the *entire* trimmed text of a candidate, not a substring —
// a bare number is far more ambiguous than a whole anime title (a rating,
// a duration, a pagination control can all coincidentally equal the target
// episode number), so a labeled match ("Episode 14"/"Ep 14"/"E14") is
// always preferred over a bare "14" match when both exist. The selector
// includes headings/paragraphs alongside the original clickable-element
// set — confirmed real case: anime.nexus renders each card's "Episode N"
// label inside a bare `<h3>` (a direct child of the real `<a href>`, no
// click handler or link role of its own), which the original selector
// (no heading/paragraph tags) never even queried.
const EPISODE_ELEMENT_SELECTOR = 'a, [role="option"], li, button, [onclick], span, div, h1, h2, h3, h4, h5, h6, p';
const EPISODE_TEXT_MAX_LEN = 20;
const EPISODE_WAIT_RETRY_MS = 300;
const EPISODE_WAIT_TIMEOUT_MS = 6000;

function extractExactEpisodeNumber(text: string): number | null {
  const trimmed = text.trim();
  const labeled = trimmed.match(/^(?:episode|ep|e)\.?\s*#?\s*0*(\d{1,4})$/i);
  if (labeled) return parseInt(labeled[1], 10);
  const bare = trimmed.match(/^0*(\d{1,4})$/);
  if (bare) return parseInt(bare[1], 10);
  return null;
}

function dedupeInnermost(elements: HTMLElement[]): HTMLElement[] {
  return elements.filter((el) => !elements.some((other) => other !== el && el.contains(other)));
}

function collectEpisodeMatchCandidates(episode: number): { labeled: HTMLElement[]; bare: HTMLElement[] } {
  const labeled: HTMLElement[] = [];
  const bare: HTMLElement[] = [];
  for (const el of Array.from(document.querySelectorAll<HTMLElement>(EPISODE_ELEMENT_SELECTOR))) {
    if (!isVisible(el)) continue;
    const text = el.textContent?.trim() ?? "";
    if (!text || text.length > EPISODE_TEXT_MAX_LEN) continue;
    if (extractExactEpisodeNumber(text) !== episode) continue;
    if (/^(?:episode|ep|e)/i.test(text)) labeled.push(el);
    else bare.push(el);
  }
  return { labeled: dedupeInnermost(labeled), bare: dedupeInnermost(bare) };
}

// The matched text element (e.g. a numbered badge) is often not the actual
// clickable link — confirmed on AnimePahe, where `.episode-number` sits
// under `.episode-label-wrap`, a *sibling* of `.episode-snapshot`, and the
// real `<a href="/play/...">` lives in that other sibling, not in any
// ancestor of the number itself. A bare `.click()` on the number div
// bubbles but never reaches that anchor, since bubbling only travels up
// the ancestor chain, not sideways into a cousin subtree. So instead of
// clicking the matched element directly, walk up from it looking for the
// smallest enclosing ancestor that contains a real `<a href>` anywhere
// inside it, and click that anchor instead — this covers both "the number
// is inside the link" (closest('a') finds it immediately) and "the number
// is a sibling of the link" (an ancestor a few levels up contains both).
// Falls back to the matched element itself if no anchor turns up within a
// few levels, in case some site's navigation really is driven by a bare
// click handler on a non-anchor element.
function resolveClickTarget(el: HTMLElement): HTMLElement {
  const anchor = el.closest("a[href]") as HTMLElement | null;
  if (anchor) return anchor;
  let ancestor: HTMLElement | null = el;
  for (let i = 0; i < 6 && ancestor; i++) {
    const found = ancestor.querySelector("a[href]") as HTMLElement | null;
    if (found) return found;
    ancestor = ancestor.parentElement;
  }
  return el;
}

// Polls briefly for the episode list to render, then clicks the target
// episode. Never throws; leaves the page as-is if nothing qualifying turns
// up in time, so an unmatched site is a silent no-op rather than a
// stuck-looking failure.
async function findAndClickEpisode(
  episode: number,
  context: ResolutionContext | null,
  animeMatchConfidence: string,
): Promise<boolean> {
  const deadline = Date.now() + EPISODE_WAIT_TIMEOUT_MS;
  while (Date.now() < deadline) {
    const { labeled, bare } = collectEpisodeMatchCandidates(episode);
    const match = labeled[0] ?? bare[0];
    if (match) {
      const target = resolveClickTarget(match);
      if (context) {
        reportResolutionFeedback(context, episode, "matched_episode", animeMatchConfidence, match.textContent?.trim());
      }
      target.click();
      log(`clicked episode ${episode}`);
      return true;
    }
    await new Promise((r) => setTimeout(r, EPISODE_WAIT_RETRY_MS));
  }
  if (context) reportResolutionFeedback(context, episode, "no_match");
  return false;
}

interface PendingSearchResponse {
  // Purely an optimization hint for fillSearchBox's dropdown-wait timeout —
  // never the sole basis for what happens next. See "Auto-detect webpage
  // play strategy" in CLAUDE.md.
  searchHint: "dropdown" | "enter_click" | null;
  // "search" (titles are for typing), "results" (titles are for
  // text-matching a freshly-loaded results page, only reached after an
  // Enter-submit fallback), or "verify" (confirming the page that just
  // loaded really shows the expected title/episode/player) — null once the
  // episode stage is reached or nothing was pending.
  stage: "search" | "results" | "verify" | null;
  titles: string[] | null;
  episode: number | null;
  // The canonical anime_status.title and originating play preference id,
  // echoed on every response — carried into every /resolution-feedback
  // report below since the desktop side may already have consumed (and
  // cleared) its own copy of this context by the time an outcome is known.
  canonicalTitle: string | null;
  preferenceId: number | null;
  // Known cross-site ids for this title, when already matched elsewhere —
  // see pageLinksToKnownId.
  anilistId: number | null;
  malId: number | null;
  // The anime's own known English/Romaji titles, when known — only ever
  // populated at stage "search"/"results", the only stages that involve
  // matching a title variant at all. See variantLabelFor.
  titleEnglish: string | null;
  titleRomaji: string | null;
}

const VERIFY_TIMEOUT_MS = 6000;
const VERIFY_RETRY_MS = 300;

// "a player/iframe (or something similar)" per the design's own wording — a
// directly-found <video> is the strongest signal, but content.ts running in
// the top frame can never introspect a cross-origin iframe's own document to
// find the <video> living inside it directly (the exact shape AnimePahe's
// kwik.si-style embeds take — see the cross-origin video-embed note near the
// top of this file). So a generic <iframe> anywhere on the page is accepted
// as a weaker fallback signal instead of unconditionally failing every
// cross-origin-embed site. Known, deliberate ceiling: this can't tell a
// genuine video embed apart from an unrelated ad/tracking iframe.
function findPlayerSignal(): boolean {
  return findPrimaryVideo() != null || document.querySelector("iframe") != null;
}

// The three-way page-arrival check: confirms the page that actually loaded
// (after a search-result click, an episode click, or a direct url_template
// open) really shows the expected anime, not a login wall, age-gate, or dead
// link that happened to pass the cheaper server-side verify_url_looks_right
// check. Reuses the same detection primitives used elsewhere in this file —
// findPrimaryVideo for the player, collectTitleMatchCandidates for the
// title, parseTitle/collectEpisodeMatchCandidates for the episode — rather
// than inventing new site-specific rules. Returns null (not a failure) when
// a player is found but the title/episode can't be confirmed either way —
// some sites never expose parseable episode text at all (a documented
// ceiling elsewhere in this codebase), and punishing an otherwise-working
// site for that would be worse than just not confirming it.
async function verifyPageArrival(
  titleVariants: string[],
  episode: number | null,
): Promise<"verified" | "verification_failed" | null> {
  const deadline = Date.now() + VERIFY_TIMEOUT_MS;
  let playerFound = false;
  while (Date.now() < deadline) {
    if (findPlayerSignal()) {
      playerFound = true;
      break;
    }
    await new Promise((r) => setTimeout(r, VERIFY_RETRY_MS));
  }
  if (!playerFound) return "verification_failed";

  const titlePresent = collectTitleMatchCandidates(titleVariants).length > 0;

  if (episode == null) {
    return titlePresent ? "verified" : null;
  }

  const parsedTitle = parseTitle(document.title);
  if (parsedTitle && parsedTitle.episode !== episode) {
    // document.title itself parses to a different episode than expected —
    // stronger evidence of a wrong page than a merely-inconclusive one.
    return "verification_failed";
  }
  const { labeled, bare } = collectEpisodeMatchCandidates(episode);
  const episodeConfirmed = (parsedTitle != null && parsedTitle.episode === episode) || labeled.length > 0 || bare.length > 0;
  if (titlePresent && episodeConfirmed) return "verified";
  return null;
}

async function checkPendingSearchAndFill(): Promise<void> {
  if (!isTopFrame) return;
  let res: PendingSearchResponse | undefined;
  try {
    res = (await chrome.runtime.sendMessage({ type: "check-pending-search", origin: location.origin })) as
      | PendingSearchResponse
      | undefined;
  } catch {
    return;
  }
  if (!res) return;
  const context: ResolutionContext | null =
    res.canonicalTitle != null && res.preferenceId != null
      ? { title: res.canonicalTitle, preferenceId: res.preferenceId }
      : null;

  // "results" stage only ever occurs after an Enter-submit fallback, on the
  // page load that follows it — titles here mean "find and click this anime
  // on the page you just landed on", not "type into a box".
  if (res.stage === "results" && res.titles && res.titles.length > 0) {
    log(`pending results-page match for this tab: ${JSON.stringify(res.titles)}`);
    void findAndClickTitleMatch(res.titles, context, res.episode);
    return;
  }
  if (res.stage === "verify") {
    log(`pending page-arrival verification for this tab (episode=${res.episode})`);
    if (res.titles && res.titles.length > 0) {
      void (async () => {
        const outcome = await verifyPageArrival(res.titles as string[], res.episode);
        if (context && outcome) reportResolutionFeedback(context, res.episode, outcome);
      })();
    }
    return;
  }
  if (res.titles && res.titles.length > 0) {
    log(`pending search for this tab: ${JSON.stringify(res.titles)}`);
    void fillSearchBox(res.titles, res.searchHint, context, res.episode, res.titleEnglish, res.titleRomaji);
    return;
  }
  if (res.episode != null) {
    log(`pending episode target for this tab: ${res.episode}`);
    // Reaching this "episode target, no stage" response IS the confirmation
    // that an earlier search-result click actually navigated to the anime's
    // detail page — takeStoredAnimeMatch() bridges that confirmation across
    // the navigation. The cache fast path (set_at_episode_stage in
    // pairing.rs) skips search/click entirely, so there's nothing stored
    // here in that case — matched_anime was already confirmed on an earlier
    // play and doesn't need re-reporting.
    const stored = takeStoredAnimeMatch();
    let confidence: string = stored?.confidence ?? "unverified";
    if (pageLinksToKnownId(res.anilistId, res.malId)) confidence = "exact_id";
    if (context && stored) {
      reportResolutionFeedback(
        context,
        res.episode,
        "matched_anime",
        confidence,
        stored.href ?? location.href,
        stored.method,
        stored.variantUsed ?? undefined,
      );
    }
    void findAndClickEpisode(res.episode, context, confidence);
  }
}

void checkPendingSearchAndFill();

setInterval(() => void reportProgress(), 5000);

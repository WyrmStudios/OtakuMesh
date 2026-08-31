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

const PAIRING_STORAGE_KEY = "otakumesh_pairing";
const QUEUE_STORAGE_KEY = "otakumesh_queue";
const DEFAULT_PORT = 42821;
const STATUS_ALARM_NAME = "otakumesh-status";

let authenticated = false;

async function getQueue(): Promise<WatchEvent[]> {
  const result = await chrome.storage.local.get(QUEUE_STORAGE_KEY);
  return result[QUEUE_STORAGE_KEY] ?? [];
}

async function setQueue(queue: WatchEvent[]): Promise<void> {
  await chrome.storage.local.set({ [QUEUE_STORAGE_KEY]: queue });
}

async function enqueueEvent(event: WatchEvent): Promise<void> {
  const queue = await getQueue();
  queue.push(event);
  await setQueue(queue);
}

async function getPairingToken(): Promise<string | null> {
  const result = await chrome.storage.local.get(PAIRING_STORAGE_KEY);
  return result[PAIRING_STORAGE_KEY]?.token ?? null;
}

async function postEvent(token: string, event: WatchEvent): Promise<boolean> {
  try {
    const res = await fetch(`http://localhost:${DEFAULT_PORT}/event`, {
      method: "POST",
      headers: { "Content-Type": "application/json" },
      body: JSON.stringify({
        token,
        title: event.title,
        episode: event.episode,
        progressPercent: event.progressPercent,
        url: event.url,
        detectedAt: event.detectedAt,
      }),
    });
    return res.ok;
  } catch (e) {
    console.error("OtakuMesh: failed to post event", e);
    return false;
  }
}

async function postTick(token: string, tick: WatchTick): Promise<void> {
  try {
    await fetch(`http://localhost:${DEFAULT_PORT}/tick`, {
      method: "POST",
      headers: { "Content-Type": "application/json" },
      body: JSON.stringify({ token, ...tick }),
    });
  } catch (e) {
    console.error("OtakuMesh: failed to post tick", e);
  }
}

async function flushQueue(): Promise<void> {
  const token = await getPairingToken();
  if (!token) return;
  const queue = await getQueue();
  if (queue.length === 0) return;

  const remaining: WatchEvent[] = [];
  for (const event of queue) {
    const ok = await postEvent(token, event);
    if (!ok) remaining.push(event);
  }
  await setQueue(remaining);
}

async function checkStatus(): Promise<void> {
  const token = await getPairingToken();
  if (!token) {
    authenticated = false;
    return;
  }
  try {
    const res = await fetch(`http://localhost:${DEFAULT_PORT}/status?token=${encodeURIComponent(token)}`);
    const data = (await res.json()) as { authenticated: boolean };
    authenticated = Boolean(data.authenticated);
    if (authenticated) void flushQueue();
  } catch (e) {
    console.error("OtakuMesh: status check failed", e);
    authenticated = false;
  }
}

interface PendingSearchResult {
  // Purely an optimization hint for content.ts's dropdown-wait timeout — what
  // worked last time on this preference, if anything has yet. Never the sole
  // basis for what happens next; content.ts always probes for a dropdown
  // match first regardless, this only shortens the wait. See "Auto-detect
  // webpage play strategy" in CLAUDE.md.
  searchHint: "dropdown" | "enter_click" | null;
  // "search" (titles are for typing into the search box), "results" (titles
  // are for text-matching a freshly-loaded results-listing page, only ever
  // reached after an Enter-submit fallback), or "verify" (confirming the
  // page that just loaded really shows the expected title/episode/player) —
  // null once the episode stage is reached or nothing was pending. See
  // PendingSearchStage in pairing.rs.
  stage: "search" | "results" | "verify" | null;
  titles: string[] | null;
  episode: number | null;
  // Echoed through so content.ts can include them on its own
  // /resolution-feedback reports without a second round-trip — see
  // PendingSearch's doc comment in pairing.rs for why it can't just look
  // this context up again at feedback time.
  canonicalTitle: string | null;
  preferenceId: number | null;
  anilistId: number | null;
  malId: number | null;
  // The anime's own known English/Romaji titles, when known — lets
  // content.ts label a non-primary `titles` match as "english"/"romaji" for
  // the titleVariantUsed resolution-feedback field.
  titleEnglish: string | null;
  titleRomaji: string | null;
}

const EMPTY_PENDING_SEARCH: PendingSearchResult = {
  searchHint: null,
  stage: null,
  titles: null,
  episode: null,
  canonicalTitle: null,
  preferenceId: null,
  anilistId: null,
  malId: null,
  titleEnglish: null,
  titleRomaji: null,
};

async function checkPendingSearch(origin: string, afterEnterSubmit: boolean): Promise<PendingSearchResult> {
  const token = await getPairingToken();
  if (!token) return EMPTY_PENDING_SEARCH;
  try {
    const res = await fetch(
      `http://localhost:${DEFAULT_PORT}/pending-search?token=${encodeURIComponent(token)}&origin=${encodeURIComponent(origin)}&afterEnterSubmit=${afterEnterSubmit ? "true" : "false"}`,
    );
    const data = (await res.json()) as {
      searchHint: "dropdown" | "enter_click" | null;
      stage: "search" | "results" | "verify" | null;
      titles: string[] | null;
      episode: number | null;
      canonicalTitle: string | null;
      preferenceId: number | null;
      anilistId: number | null;
      malId: number | null;
      titleEnglish: string | null;
      titleRomaji: string | null;
    };
    const result: PendingSearchResult = {
      searchHint: data.searchHint ?? null,
      stage: data.stage ?? null,
      titles: data.titles && data.titles.length > 0 ? data.titles : null,
      episode: data.episode ?? null,
      canonicalTitle: data.canonicalTitle ?? null,
      preferenceId: data.preferenceId ?? null,
      anilistId: data.anilistId ?? null,
      malId: data.malId ?? null,
      titleEnglish: data.titleEnglish ?? null,
      titleRomaji: data.titleRomaji ?? null,
    };
    // Logged here (not just in content.ts) because this console — the
    // service worker's own, opened via chrome://extensions -> "service
    // worker" -> Inspect, or Firefox's about:debugging -> Inspect — sees
    // every page load's check across every tab and navigation in one
    // place, and survives independently of which tab has DevTools open.
    // A content-script-only log is a race: a fresh tab opened by
    // `opener().open_url()` can run through several navigations before a
    // user manages to attach page DevTools to it, silently losing every
    // earlier log even with "Preserve log" on.
    console.log(`[Otakumesh] pending-search check origin=${origin} ->`, result);
    return result;
  } catch (e) {
    console.error("OtakuMesh: pending-search check failed", e);
    return EMPTY_PENDING_SEARCH;
  }
}

interface ResolutionFeedbackPayload {
  title: string;
  preferenceId: number;
  episode: number | null;
  outcome: "matched_anime" | "matched_episode" | "no_match" | "verified" | "verification_failed";
  matchConfidence?: string;
  matchedLabel?: string;
  // matched_anime only — see the doc comments on ResolutionFeedbackRequest
  // in pairing.rs for what these drive (learning webpage_mode/title_language
  // per preference).
  searchMethod?: "dropdown" | "enter_click";
  titleVariantUsed?: string;
}

// Fire-and-forget, same convention as postTick — content.ts never awaits
// the result, so a failure here (server briefly unreachable, etc.) is
// logged and otherwise dropped rather than retried/queued like /event.
// Losing an occasional feedback report just means the provider resolution
// cache is slower to learn for that title, not a functional failure.
async function postResolutionFeedback(token: string, payload: ResolutionFeedbackPayload): Promise<void> {
  try {
    await fetch(`http://localhost:${DEFAULT_PORT}/resolution-feedback`, {
      method: "POST",
      headers: { "Content-Type": "application/json" },
      body: JSON.stringify({ token, ...payload }),
    });
  } catch (e) {
    console.error("OtakuMesh: failed to post resolution feedback", e);
  }
}

chrome.runtime.onMessage.addListener((message, sender, sendResponse) => {
  if (message?.type === "get-tab-title") {
    // A content script running inside a cross-origin video-embed iframe
    // (e.g. AnimePahe's kwik.si player embed) can't read the top-level
    // page's title itself — same-origin policy blocks window.top access
    // across origins. `sender.tab.title` is populated by the browser for
    // every content-script message regardless of which frame sent it, so
    // it always reflects the real tab title, not the iframe's own.
    console.log("[Otakumesh] get-tab-title ->", sender.tab?.title, sender.tab?.url);
    sendResponse({ title: sender.tab?.title ?? null, url: sender.tab?.url ?? null });
    return true;
  }

  if (message?.type === "watch-event") {
    const event = message.payload as WatchEvent;
    (async () => {
      const token = await getPairingToken();
      const ok = token && authenticated ? await postEvent(token, event) : false;
      if (!ok) await enqueueEvent(event);
      sendResponse({ queued: true });
    })();
    return true;
  }

  if (message?.type === "watch-tick") {
    const tick = message.payload as WatchTick;
    (async () => {
      const token = await getPairingToken();
      if (token && authenticated) await postTick(token, tick);
      sendResponse({ ok: true });
    })();
    return true;
  }

  if (message?.type === "get-status") {
    // MV3 service workers get suspended after ~30s idle and respawn on the
    // next message/alarm, resetting `authenticated` to false until the next
    // checkStatus() resolves. Popup opens are exactly the kind of event that
    // wakes a suspended worker, so answering from the stale in-memory flag
    // here would routinely show "Not connected" for a token that's actually
    // still fine — that false read is what was training the user to think
    // they need to re-pair on every launch. Do a live check instead.
    (async () => {
      await checkStatus();
      sendResponse({ connected: authenticated });
    })();
    return true;
  }

  if (message?.type === "check-pending-search") {
    const origin = message.origin as string;
    const afterEnterSubmit = Boolean(message.afterEnterSubmit);
    (async () => {
      const result = await checkPendingSearch(origin, afterEnterSubmit);
      sendResponse(result);
    })();
    return true;
  }

  if (message?.type === "resolution-feedback") {
    const payload = message.payload as ResolutionFeedbackPayload;
    (async () => {
      const token = await getPairingToken();
      if (token) await postResolutionFeedback(token, payload);
      sendResponse({ ok: true });
    })();
    return true;
  }

  if (message?.type === "pair") {
    fetch(`http://localhost:${DEFAULT_PORT}/pair`)
      .then((res) => res.json())
      .then(async (data: { token: string | null }) => {
        if (!data.token) {
          sendResponse({ paired: false });
          return;
        }
        await chrome.storage.local.set({ [PAIRING_STORAGE_KEY]: { token: data.token } });
        await checkStatus();
        sendResponse({ paired: true });
      })
      .catch(() => sendResponse({ paired: false }));
    return true;
  }

  return true;
});

checkStatus();
chrome.alarms.create(STATUS_ALARM_NAME, { periodInMinutes: 1 });
chrome.alarms.onAlarm.addListener((alarm) => {
  if (alarm.name === STATUS_ALARM_NAME) void checkStatus();
});

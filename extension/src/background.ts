interface WatchEvent {
  title: string;
  episode: number | null;
  progressPercent: number;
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

chrome.runtime.onMessage.addListener((message, _sender, sendResponse) => {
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

  if (message?.type === "get-status") {
    sendResponse({ connected: authenticated });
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

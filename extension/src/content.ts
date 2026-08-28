interface WatchEvent {
  title: string;
  episode: number | null;
  progressPercent: number;
  url: string;
  detectedAt: number;
}

const TITLE_PATTERNS: RegExp[] = [
  /^(.*?)[\s:_-]+episode\s*(\d+)/i,
  /^(.*?)[\s:_-]+ep\.?\s*(\d+)/i,
  /^(.*?)\bS(?:eason)?\s*\d+\s*E(?:pisode)?\s*(\d+)/i,
];

function parseTitle(rawTitle: string): { title: string; episode: number } | null {
  for (const pattern of TITLE_PATTERNS) {
    const match = rawTitle.match(pattern);
    if (match) {
      return { title: match[1].trim(), episode: Number(match[2]) };
    }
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

let lastReportedAt = 0;
const REPORT_INTERVAL_MS = 15000;

function reportProgress(): void {
  const video = findPrimaryVideo();
  if (!video || video.paused || !video.duration) return;

  const now = Date.now();
  if (now - lastReportedAt < REPORT_INTERVAL_MS) return;
  lastReportedAt = now;

  const parsed = parseTitle(document.title);
  if (!parsed) return;
  const { title, episode } = parsed;
  const progressPercent = Math.round((video.currentTime / video.duration) * 100);

  const event: WatchEvent = {
    title,
    episode,
    progressPercent,
    url: location.href,
    detectedAt: now,
  };

  chrome.runtime.sendMessage({ type: "watch-event", payload: event });
}

setInterval(reportProgress, 5000);

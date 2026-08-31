import { useEffect, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import type { View } from "./Sidebar";

const POLL_MS = 10000;
const RECENT_FAILURE_WINDOW_MS = 24 * 60 * 60 * 1000;

interface ConnectionStatus {
  connected: boolean;
  username: string | null;
}

interface JobPayload {
  id: number;
  kind: "save_anime" | "resolve_conflict";
  title: string;
  status: "running" | "succeeded" | "failed";
  warnings: string[];
  error: string | null;
  created_at: number;
  finished_at: number | null;
}

interface SiteDef {
  key: "anilist" | "mal" | "kitsu";
  label: string;
  /// Site name exactly as it appears inside job warning strings (lib.rs's
  /// `verify_push`/push failure messages), which isn't always the same as
  /// the display label — MAL's warnings say "MAL", not "MyAnimeList".
  warningKey: string;
  statusCommand: string;
}

const SITES: SiteDef[] = [
  { key: "anilist", label: "AniList", warningKey: "AniList", statusCommand: "get_anilist_connection_status" },
  { key: "mal", label: "MyAnimeList", warningKey: "MAL", statusCommand: "get_mal_connection_status" },
  { key: "kitsu", label: "Kitsu", warningKey: "Kitsu", statusCommand: "get_kitsu_connection_status" },
];

/// A token/connection can go on looking "connected" indefinitely even after
/// it stops actually working (get_*_connection_status only checks whether we
/// have a stored token, not whether it's still valid) — so real breakage
/// only shows up as push failures landing in job history. Jobs are
/// newest-first, so this stops at the first one outside the recency window.
function findRecentFailure(jobs: JobPayload[], warningKey: string): string | null {
  const cutoff = Date.now() - RECENT_FAILURE_WINDOW_MS;
  for (const job of jobs) {
    if (job.created_at * 1000 < cutoff) break;
    const hit = job.warnings.find((w) => w.includes(warningKey));
    if (hit) return hit;
  }
  return null;
}

interface StatusBarProps {
  onNavigate: (view: View) => void;
}

function StatusBar({ onNavigate }: StatusBarProps) {
  const [extensionConnected, setExtensionConnected] = useState(false);
  const [siteStatus, setSiteStatus] = useState<Record<string, ConnectionStatus>>({});
  const [jobs, setJobs] = useState<JobPayload[]>([]);

  useEffect(() => {
    let cancelled = false;
    async function poll() {
      try {
        const [connected, ...siteResults] = await Promise.all([
          invoke<boolean>("get_connection_status"),
          ...SITES.map((site) => invoke<ConnectionStatus>(site.statusCommand)),
        ]);
        if (cancelled) return;
        setExtensionConnected(connected);
        setSiteStatus(Object.fromEntries(SITES.map((site, i) => [site.key, siteResults[i]])));
      } catch {
        // Transient IPC hiccup — next poll will retry, no need to flash an error state.
      }
    }
    poll();
    const interval = setInterval(poll, POLL_MS);
    return () => {
      cancelled = true;
      clearInterval(interval);
    };
  }, []);

  useEffect(() => {
    let cancelled = false;
    invoke<JobPayload[]>("list_jobs").then((j) => {
      if (!cancelled) setJobs(j);
    });
    const unlisten = listen<JobPayload>("job-updated", (event) => {
      setJobs((prev) => {
        const job = event.payload;
        const idx = prev.findIndex((j) => j.id === job.id);
        if (idx === -1) return [job, ...prev];
        const next = [...prev];
        next[idx] = job;
        return next;
      });
    });
    return () => {
      cancelled = true;
      unlisten.then((f) => f());
    };
  }, []);

  const connectedSites = SITES.filter((s) => siteStatus[s.key]?.connected);

  return (
    <div className="status-bar">
      <button
        type="button"
        className={`status-chip ${extensionConnected ? "status-chip-ok" : "status-chip-bad"}`}
        onClick={() => onNavigate("extensions")}
        title={
          extensionConnected
            ? "The browser extension is connected and reporting what you watch."
            : "The browser extension hasn't checked in — nothing is being auto-tracked until it reconnects."
        }
      >
        <span className="status-dot" />
        Extension {extensionConnected ? "connected" : "not connected"}
      </button>

      {connectedSites.length === 0 ? (
        <button
          type="button"
          className="status-chip status-chip-bad"
          onClick={() => onNavigate("connections")}
          title="No AniList/MAL/Kitsu account is connected — detected episodes have nowhere to sync to."
        >
          <span className="status-dot" />
          No sync sites connected
        </button>
      ) : (
        connectedSites.map((site) => {
          const failure = findRecentFailure(jobs, site.warningKey);
          return (
            <button
              type="button"
              key={site.key}
              className={`status-chip ${failure ? "status-chip-warn" : "status-chip-ok"}`}
              onClick={() => onNavigate(failure ? "jobs" : "connections")}
              title={failure ? failure : `${site.label} is connected — recent syncs are landing fine.`}
            >
              <span className="status-dot" />
              {site.label} {failure ? "sync issue" : "connected"}
            </button>
          );
        })
      )}
    </div>
  );
}

export default StatusBar;

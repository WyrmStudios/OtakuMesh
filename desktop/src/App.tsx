import { useEffect, useRef, useState } from "react";
import { listen } from "@tauri-apps/api/event";
import Sidebar, { DetectionState, NAV_GROUPS, View } from "./components/Sidebar";
import Settings from "./components/Settings";
import Seasons from "./components/Seasons";
import Search from "./components/Search";
import AnimeList from "./components/AnimeList";
import SyncConflicts from "./components/SyncConflicts";
import Connections from "./components/Connections";
import Extensions from "./components/Extensions";
import Jobs from "./components/Jobs";
import JobToasts from "./components/JobToasts";
import EpisodeAutoMarkToasts from "./components/EpisodeAutoMarkToasts";
import StatusBar from "./components/StatusBar";
import UpdateBanner from "./components/UpdateBanner";
import "./App.css";

const SITE_LABELS: Record<string, string> = {
  anilist: "AniList",
  mal: "MyAnimeList",
  kitsu: "Kitsu",
};

interface SiteSyncResult {
  site: string;
  ok: boolean;
  detail: string;
}

interface WatchDetectedPayload {
  matched: boolean;
  displayTitle: string;
  episode: number | null;
  currentTime: number;
  duration: number;
}

const DETECTION_HEARTBEAT_TIMEOUT_MS = 20000;

function comingSoonLabel(view: View): string {
  for (const group of NAV_GROUPS) {
    const item = group.items.find((i) => i.id === view);
    if (item) return item.label;
  }
  return view;
}

function App() {
  const [view, setView] = useState<View>("anime-list");
  const [syncing, setSyncing] = useState(false);
  const [syncSummary, setSyncSummary] = useState("");
  const [detection, setDetection] = useState<DetectionState>({ kind: "idle" });
  const lastTickAtRef = useRef(0);

  useEffect(() => {
    const unlistenTick = listen<WatchDetectedPayload>("watch-detected", (event) => {
      lastTickAtRef.current = Date.now();
      const payload = event.payload;
      setDetection(
        payload.matched
          ? {
              kind: "watching",
              title: payload.displayTitle,
              episode: payload.episode,
              currentTime: payload.currentTime,
              duration: payload.duration,
            }
          : { kind: "unfound", title: payload.displayTitle }
      );
    });
    const heartbeat = setInterval(() => {
      if (lastTickAtRef.current === 0) return;
      if (Date.now() - lastTickAtRef.current > DETECTION_HEARTBEAT_TIMEOUT_MS) {
        lastTickAtRef.current = 0;
        setDetection({ kind: "idle" });
      }
    }, 2000);
    return () => {
      unlistenTick.then((f) => f());
      clearInterval(heartbeat);
    };
  }, []);

  useEffect(() => {
    const unlistenStart = listen("library-sync-started", () => {
      setSyncing(true);
      setSyncSummary("");
    });
    const unlistenFinish = listen<SiteSyncResult[]>("library-sync-finished", (event) => {
      setSyncing(false);
      const results = event.payload;
      if (results.length === 0) {
        setSyncSummary("");
        return;
      }
      const summary = results
        .map((r) => `${SITE_LABELS[r.site] ?? r.site}: ${r.ok ? "synced" : "failed"}`)
        .join(" · ");
      setSyncSummary(summary);
      setTimeout(() => setSyncSummary(""), 8000);
    });
    return () => {
      unlistenStart.then((f) => f());
      unlistenFinish.then((f) => f());
    };
  }, []);

  return (
    <div className="app-shell">
      <JobToasts />
      <EpisodeAutoMarkToasts />
      <Sidebar active={view} onNavigate={setView} detection={detection} />
      <main className="content">
        <StatusBar onNavigate={setView} />
        <UpdateBanner />
        <div className="content-scroll">
          {(syncing || syncSummary) && (
            <div className="sync-banner">
              {syncing ? "Syncing with AniList, MyAnimeList, Kitsu…" : syncSummary}
            </div>
          )}
          {view === "anime-list" && <AnimeList />}
          {view === "sync-conflicts" && <SyncConflicts />}
          {view === "seasons" && <Seasons />}
          {view === "search" && <Search />}
          {view === "settings" && <Settings />}
          {view === "connections" && <Connections />}
          {view === "extensions" && <Extensions />}
          {view === "jobs" && <Jobs />}
          {view !== "anime-list" &&
            view !== "sync-conflicts" &&
            view !== "seasons" &&
            view !== "search" &&
            view !== "settings" &&
            view !== "connections" &&
            view !== "extensions" &&
            view !== "jobs" && (
            <div>
              <h2>{comingSoonLabel(view)}</h2>
              <p>Coming soon.</p>
            </div>
          )}
        </div>
      </main>
    </div>
  );
}

export default App;

import { useEffect, useState } from "react";
import { listen } from "@tauri-apps/api/event";
import Sidebar, { NAV_GROUPS, View } from "./components/Sidebar";
import Settings from "./components/Settings";
import Seasons from "./components/Seasons";
import Search from "./components/Search";
import AnimeList from "./components/AnimeList";
import SyncConflicts from "./components/SyncConflicts";
import Connections from "./components/Connections";
import Extensions from "./components/Extensions";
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
      <Sidebar active={view} onNavigate={setView} />
      <main className="content">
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
        {view !== "anime-list" &&
          view !== "sync-conflicts" &&
          view !== "seasons" &&
          view !== "search" &&
          view !== "settings" &&
          view !== "connections" &&
          view !== "extensions" && (
          <div>
            <h2>{comingSoonLabel(view)}</h2>
            <p>Coming soon.</p>
          </div>
        )}
      </main>
    </div>
  );
}

export default App;

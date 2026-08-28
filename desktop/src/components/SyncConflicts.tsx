import { useEffect, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";

interface SiteEntry {
  status: string;
  progress: number;
  episodes_total: number | null;
}

interface SyncConflictEntry {
  title: string;
  cover_image: string | null;
  format: string | null;
  local: SiteEntry | null;
  anilist: SiteEntry | null;
  mal: SiteEntry | null;
  kitsu: SiteEntry | null;
}

const STATUS_LABELS: Record<string, string> = {
  watching: "Watching",
  completed: "Completed",
  on_hold: "On hold",
  dropped: "Dropped",
  plan_to_watch: "Plan to watch",
};

const SITES: { key: "local" | "anilist" | "mal" | "kitsu"; label: string }[] = [
  { key: "local", label: "Local" },
  { key: "anilist", label: "AniList" },
  { key: "mal", label: "MyAnimeList" },
  { key: "kitsu", label: "Kitsu" },
];

function SyncConflicts() {
  const [entries, setEntries] = useState<SyncConflictEntry[]>([]);
  const [loading, setLoading] = useState(true);
  const [error, setError] = useState("");
  const [resolving, setResolving] = useState<string | null>(null);
  const [warnings, setWarnings] = useState<Record<string, string[]>>({});

  function reload() {
    return invoke<SyncConflictEntry[]>("get_sync_conflicts").then(setEntries);
  }

  useEffect(() => {
    let cancelled = false;
    setLoading(true);
    setError("");
    reload()
      .catch((e) => {
        if (!cancelled) setError(String(e));
      })
      .finally(() => {
        if (!cancelled) setLoading(false);
      });
    return () => {
      cancelled = true;
    };
  }, []);

  useEffect(() => {
    const unlisten = listen("library-sync-finished", () => {
      reload().catch((e) => setError(String(e)));
    });
    return () => {
      unlisten.then((f) => f());
    };
  }, []);

  async function useAsCorrect(title: string, site: SiteEntry) {
    setResolving(title);
    try {
      const result = await invoke<string[]>("resolve_sync_conflict", {
        title,
        status: site.status,
        progress: site.progress,
      });
      if (result.length > 0) {
        setWarnings((prev) => ({ ...prev, [title]: result }));
      } else {
        setEntries((prev) => prev.filter((e) => e.title !== title));
      }
    } catch (e) {
      setError(String(e));
    } finally {
      setResolving(null);
    }
  }

  return (
    <div>
      <h2>Sync Issues</h2>
      <p className="settings-hint">
        Titles where your local record, AniList, MyAnimeList, and Kitsu don't all agree. Pick whichever
        site has the correct status/progress and OtakuMesh will apply it everywhere else.
      </p>

      {loading && <p>Loading...</p>}
      {error && <p>Failed to load: {error}</p>}

      {!loading && !error && (
        <div className="anime-rows">
          {entries.map((entry) => (
            <div className="anime-row conflict-row" key={entry.title}>
              <div className="anime-row-cover">
                {entry.cover_image ? (
                  <img src={entry.cover_image} alt="" loading="lazy" />
                ) : (
                  <div className="anime-row-cover-placeholder" />
                )}
              </div>
              <div className="anime-row-main">
                <div className="anime-row-title">{entry.title}</div>
                <div className="anime-row-meta">{entry.format ?? "–"}</div>
                {warnings[entry.title] && (
                  <div className="anime-row-unmatched">{warnings[entry.title].join(" · ")}</div>
                )}
              </div>
              <div className="conflict-sites">
                {SITES.map(({ key, label }) => {
                  const site = entry[key];
                  return (
                    <div className="conflict-site-cell" key={key}>
                      <span className="conflict-site-label">{label}</span>
                      {site ? (
                        <>
                          <span>
                            {STATUS_LABELS[site.status] ?? site.status} · {site.progress}/
                            {site.episodes_total ?? "?"}
                          </span>
                          <button
                            className="conflict-use-btn"
                            disabled={resolving === entry.title}
                            onClick={() => useAsCorrect(entry.title, site)}
                          >
                            {resolving === entry.title ? "Applying…" : "Use this"}
                          </button>
                        </>
                      ) : (
                        <span className="conflict-site-empty">—</span>
                      )}
                    </div>
                  );
                })}
              </div>
            </div>
          ))}
        </div>
      )}
      {!loading && !error && entries.length === 0 && <p>No sync issues — everything matches.</p>}
    </div>
  );
}

export default SyncConflicts;

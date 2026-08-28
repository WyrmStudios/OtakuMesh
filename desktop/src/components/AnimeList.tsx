import { useEffect, useMemo, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import { STANDARD_STATUSES } from "../statuses";
import AnimeEditDialog from "./AnimeEditDialog";

interface AnimeListEntry {
  title: string;
  last_episode: number | null;
  last_progress_percent: number;
  episodes_watched: number;
  episodes_total: number | null;
  last_watched_at: number | null;
  status: string;
  tags: string[];
  anilist_score: number | null;
  format: string | null;
  season_label: string | null;
  cover_image: string | null;
  anilist_matched: boolean;
  mal_matched: boolean;
  kitsu_matched: boolean;
}

function formatLastUpdated(epochMillis: number): string {
  const diffMs = Date.now() - epochMillis;
  const diffDays = diffMs / (1000 * 60 * 60 * 24);

  if (diffDays < 1) {
    const diffHours = Math.floor(diffMs / (1000 * 60 * 60));
    if (diffHours < 1) {
      const diffMinutes = Math.max(1, Math.floor(diffMs / (1000 * 60)));
      return `${diffMinutes}m ago`;
    }
    return `${diffHours} hour${diffHours === 1 ? "" : "s"} ago`;
  }
  if (diffDays < 30) {
    const days = Math.floor(diffDays);
    return `${days} day${days === 1 ? "" : "s"} ago`;
  }
  const date = new Date(epochMillis);
  const now = new Date();
  if (date.getFullYear() === now.getFullYear()) {
    return date.toLocaleDateString(undefined, { month: "long", day: "numeric" });
  }
  return date.toISOString().slice(0, 10);
}

interface PendingAnimePayload {
  title: string;
  episode: number | null;
  coverImage: string | null;
  format: string | null;
  episodesTotal: number | null;
  seasonLabel: string | null;
}

interface PendingToast extends PendingAnimePayload {
  id: number;
  resolving: boolean;
}

function AnimeList() {
  const [entries, setEntries] = useState<AnimeListEntry[]>([]);
  const [allTags, setAllTags] = useState<string[]>([]);
  const [loading, setLoading] = useState(true);
  const [error, setError] = useState("");
  const [activeTab, setActiveTab] = useState<string>("watching");
  const [toasts, setToasts] = useState<PendingToast[]>([]);
  const [searchQuery, setSearchQuery] = useState("");
  const [anilistConnected, setAnilistConnected] = useState(false);
  const [malConnected, setMalConnected] = useState(false);
  const [kitsuConnected, setKitsuConnected] = useState(false);
  const [editingEntry, setEditingEntry] = useState<AnimeListEntry | null>(null);

  function reload() {
    return Promise.all([invoke<AnimeListEntry[]>("get_anime_list"), invoke<string[]>("get_all_tags")]).then(
      ([animeList, tags]) => {
        setEntries(animeList);
        setAllTags(tags);
      },
    );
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
    invoke<{ connected: boolean }>("get_anilist_connection_status").then((s) => setAnilistConnected(s.connected));
    invoke<{ connected: boolean }>("get_mal_connection_status").then((s) => setMalConnected(s.connected));
    invoke<{ connected: boolean }>("get_kitsu_connection_status").then((s) => setKitsuConnected(s.connected));
  }, []);

  useEffect(() => {
    const unlisten = listen<PendingAnimePayload>("anime-added", (event) => {
      const toastId = Date.now();
      setToasts((prev) => [...prev, { ...event.payload, id: toastId, resolving: false }]);
    });
    return () => {
      unlisten.then((f) => f());
    };
  }, []);

  async function changeStatus(title: string, status: string) {
    setEntries((prev) => prev.map((e) => (e.title === title ? { ...e, status } : e)));
    try {
      await invoke("set_anime_status", { title, status });
    } catch (e) {
      setError(String(e));
    }
    if (status === "ignored") {
      setEntries((prev) => prev.filter((e) => e.title !== title));
    }
  }

  async function resolvePending(toastId: number, title: string, status: "watching" | "ignored") {
    setToasts((prev) => prev.map((t) => (t.id === toastId ? { ...t, resolving: true } : t)));
    try {
      await invoke("set_anime_status", { title, status });
      setToasts((prev) => prev.filter((t) => t.id !== toastId));
      if (status === "watching") {
        await reload();
      }
    } catch (e) {
      setError(String(e));
      setToasts((prev) => prev.map((t) => (t.id === toastId ? { ...t, resolving: false } : t)));
    }
  }

  async function assignTag(title: string, tag: string) {
    if (!tag) return;
    try {
      await invoke("add_anime_tag", { title, tag });
      await reload();
    } catch (e) {
      setError(String(e));
    }
  }

  async function removeTag(title: string, tag: string) {
    try {
      await invoke("remove_anime_tag", { title, tag });
      await reload();
    } catch (e) {
      setError(String(e));
    }
  }

  const tabs = useMemo(() => {
    const statusCounts = new Map<string, number>();
    const tagCounts = new Map<string, number>();
    for (const entry of entries) {
      statusCounts.set(entry.status, (statusCounts.get(entry.status) ?? 0) + 1);
      for (const tag of entry.tags) {
        tagCounts.set(tag, (tagCounts.get(tag) ?? 0) + 1);
      }
    }
    return [
      ...STANDARD_STATUSES.map((s) => ({
        id: s.id,
        label: `${s.label} (${statusCounts.get(s.id) ?? 0})`,
      })),
      ...allTags.map((tag) => ({
        id: `tag:${tag}`,
        label: `${tag} (${tagCounts.get(tag) ?? 0})`,
      })),
    ];
  }, [entries, allTags]);

  const visibleEntries = useMemo(() => {
    const scoped = activeTab.startsWith("tag:")
      ? entries.filter((e) => e.tags.includes(activeTab.slice("tag:".length)))
      : entries.filter((e) => e.status === activeTab);
    const query = searchQuery.trim().toLowerCase();
    if (!query) return scoped;
    return scoped.filter((e) => e.title.toLowerCase().includes(query));
  }, [entries, activeTab, searchQuery]);

  return (
    <div className="anime-list-view">
      <div className="anime-toasts">
        {toasts.map((t) => {
          const metaParts = [
            t.format,
            t.seasonLabel,
            t.episode !== null ? `Episode ${t.episode}` : null,
          ].filter((part): part is string => Boolean(part));
          return (
            <div className="anime-toast" key={t.id}>
              <div className="anime-toast-cover">
                {t.coverImage ? (
                  <img src={t.coverImage} alt="" />
                ) : (
                  <div className="anime-row-cover-placeholder" />
                )}
              </div>
              <div className="anime-toast-body">
                <div className="anime-toast-question">Add this anime as "Currently watching"?</div>
                <div className="anime-toast-title">{t.title}</div>
                {metaParts.length > 0 && <div className="anime-toast-meta">{metaParts.join(" · ")}</div>}
                <div className="anime-toast-actions">
                  <button disabled={t.resolving} onClick={() => resolvePending(t.id, t.title, "watching")}>
                    Add
                  </button>
                  <button disabled={t.resolving} onClick={() => resolvePending(t.id, t.title, "ignored")}>
                    Dismiss
                  </button>
                </div>
              </div>
            </div>
          );
        })}
      </div>

      <input
        type="text"
        className="anime-search-input"
        placeholder="Search titles…"
        value={searchQuery}
        onChange={(e) => setSearchQuery(e.target.value)}
      />

      <div className="anime-tabs">
        {tabs.map((tab) => (
          <button
            key={tab.id}
            className={tab.id === activeTab ? "anime-tab anime-tab-active" : "anime-tab"}
            onClick={() => setActiveTab(tab.id)}
          >
            {tab.label}
          </button>
        ))}
      </div>

      {loading && <p>Loading...</p>}
      {error && <p>Failed to load: {error}</p>}

      {!loading && !error && (
        <div className="anime-rows">
          <div className="anime-row anime-row-head" aria-hidden="true">
            <div className="anime-row-cover-spacer" />
            <div className="anime-row-main-label">Anime</div>
            <div className="anime-row-controls">
              <span className="anime-row-progress-label">Progress</span>
              <span className="anime-row-status-label">Status</span>
            </div>
          </div>
          {visibleEntries.map((entry) => {
            const availableTags = allTags.filter((t) => !entry.tags.includes(t));
            const metaParts = [
              entry.format,
              entry.season_label,
              entry.anilist_score !== null ? `★ ${(entry.anilist_score / 10).toFixed(1)}` : null,
            ].filter((part): part is string => Boolean(part));
            const unmatchedSites = [
              anilistConnected && !entry.anilist_matched ? "AniList" : null,
              malConnected && !entry.mal_matched ? "MyAnimeList" : null,
              kitsuConnected && !entry.kitsu_matched ? "Kitsu" : null,
            ].filter((site): site is string => site !== null);
            return (
              <div className="anime-row" key={entry.title}>
                <div className="anime-row-cover">
                  {entry.cover_image ? (
                    <img src={entry.cover_image} alt="" loading="lazy" />
                  ) : (
                    <div className="anime-row-cover-placeholder" />
                  )}
                </div>
                <div className="anime-row-main">
                  <div className="anime-row-title">{entry.title}</div>
                  <div className="anime-row-meta">{metaParts.length > 0 ? metaParts.join(" · ") : "–"}</div>
                  {unmatchedSites.length > 0 && (
                    <div className="anime-row-unmatched">Not matched on: {unmatchedSites.join(", ")}</div>
                  )}
                  <div className="anime-tag-row">
                    {entry.tags.map((tag) => (
                      <span className="anime-tag-chip" key={tag}>
                        {tag}
                        <button onClick={() => removeTag(entry.title, tag)}>×</button>
                      </span>
                    ))}
                    {availableTags.length > 0 && (
                      <select
                        className="anime-tag-assign"
                        value=""
                        onChange={(e) => assignTag(entry.title, e.target.value)}
                      >
                        <option value="" hidden>
                          + tag
                        </option>
                        {availableTags.map((tag) => (
                          <option key={tag} value={tag}>
                            {tag}
                          </option>
                        ))}
                      </select>
                    )}
                  </div>
                </div>
                <div className="anime-row-controls">
                  <div className="anime-row-progress">
                    <div className="anime-progress-cell">
                      <div className="anime-list-progress-track">
                        <div
                          className="anime-list-progress-fill"
                          style={{
                            width: `${
                              entry.episodes_total
                                ? Math.min(100, Math.max(0, (entry.episodes_watched / entry.episodes_total) * 100))
                                : Math.min(100, Math.max(0, entry.last_progress_percent))
                            }%`,
                          }}
                        />
                      </div>
                      <span className="anime-progress-label">
                        {entry.episodes_watched}/{entry.episodes_total ?? "?"}
                      </span>
                    </div>
                    <div className="anime-row-updated">
                      {entry.last_watched_at !== null ? formatLastUpdated(entry.last_watched_at) : "Not tracked yet"}
                    </div>
                  </div>
                  <select
                    className="anime-status-select"
                    value={entry.status}
                    onChange={(e) => changeStatus(entry.title, e.target.value)}
                  >
                    {STANDARD_STATUSES.map((s) => (
                      <option key={s.id} value={s.id}>
                        {s.label}
                      </option>
                    ))}
                  </select>
                  <button className="anime-edit-btn" onClick={() => setEditingEntry(entry)}>
                    Edit
                  </button>
                </div>
              </div>
            );
          })}
        </div>
      )}
      {!loading && !error && visibleEntries.length === 0 && <p>Nothing here yet.</p>}

      {editingEntry && (
        <AnimeEditDialog
          title={editingEntry.title}
          coverImage={editingEntry.cover_image}
          format={editingEntry.format}
          episodesTotal={editingEntry.episodes_total}
          onClose={() => setEditingEntry(null)}
          onSaved={() => {
            setEditingEntry(null);
            reload();
          }}
        />
      )}
    </div>
  );
}

export default AnimeList;

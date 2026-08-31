import { useEffect, useMemo, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import { STANDARD_STATUSES } from "../statuses";
import AnimeEditDialog from "./AnimeEditDialog";
import ManualUrlPrompt from "./ManualUrlPrompt";
import ResolutionFailedPrompt from "./ResolutionFailedPrompt";

interface AnimeListEntry {
  title: string;
  title_english: string | null;
  title_romaji: string | null;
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
  available_episode: number | null;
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

type PlayNextEpisodeOutcome =
  | { kind: "opened" }
  | { kind: "resolution_failed"; title: string; display_title: string; episode: number; preference_id: number };

interface PlayPreferenceOption {
  id: number;
  kind: "local_file" | "webpage";
  home_url: string | null;
  name: string | null;
}

function playPreferenceLabel(pref: PlayPreferenceOption): string {
  if (pref.name) return pref.name;
  if (pref.kind === "local_file") return "Local File";
  try {
    return pref.home_url ? new URL(pref.home_url).hostname : "Webpage";
  } catch {
    return pref.home_url ?? "Webpage";
  }
}

interface ResolutionFailedPayload {
  title: string;
  preferenceId: number;
  episode: number | null;
}

interface PendingAnimePayload {
  title: string;
  episode: number | null;
  englishTitle: string | null;
  romajiTitle: string | null;
  anilistId: number | null;
  malId: number | null;
  kitsuId: number | null;
  coverImage: string | null;
  format: string | null;
  episodesTotal: number | null;
  seasonLabel: string | null;
}

interface PendingToast extends PendingAnimePayload {
  id: number;
  resolving: boolean;
}

/// The title to confirm/save under: prefer the live AniList match's English
/// or romaji title over the raw scraped one, since the raw title is only
/// ever as good as the browser tab's title text and doesn't reliably match
/// how sites key their own list entries.
function confirmedTitleFor(toast: PendingToast): string {
  return toast.englishTitle ?? toast.romajiTitle ?? toast.title;
}

/// Picks the title to show in the Anime List per the "Language Preference"
/// setting, falling back to the canonical `title` when the preferred
/// variant isn't known for this row (e.g. a MAL/Kitsu-only match).
function displayTitle(entry: AnimeListEntry, prefs: AnimeListPrefs): string {
  const preferred = prefs.title_language === "english" ? entry.title_english : entry.title_romaji;
  return preferred ?? entry.title;
}

interface AnimeListPrefs {
  double_click: string;
  middle_click: string;
  title_language: string;
}

const DEFAULT_PREFS: AnimeListPrefs = {
  double_click: "none",
  middle_click: "view_info",
  title_language: "romaji",
};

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
  const [dialogMode, setDialogMode] = useState<"edit" | "info">("edit");
  const [prefs, setPrefs] = useState<AnimeListPrefs>(DEFAULT_PREFS);
  const [actionError, setActionError] = useState("");
  const [manualUrlRequest, setManualUrlRequest] = useState<{ title: string; displayTitle: string; episode: number } | null>(
    null,
  );
  const [resolutionFailedRequest, setResolutionFailedRequest] = useState<
    { title: string; displayTitle: string; episode: number; preferenceId: number } | null
  >(null);
  const [playPreferences, setPlayPreferences] = useState<PlayPreferenceOption[]>([]);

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
    invoke<AnimeListPrefs>("get_anime_list_prefs").then(setPrefs).catch(() => {});
    invoke<PlayPreferenceOption[]>("list_play_preferences").then(setPlayPreferences).catch(() => {});
  }, []);

  useEffect(() => {
    // Delivered asynchronously — by the time a search-based play preference's
    // click outcome is known (via /resolution-feedback), `play_next_episode`
    // has already returned `Opened` synchronously. See
    // `PlayNextEpisodeOutcome::ResolutionFailed`'s doc comment in lib.rs.
    const unlisten = listen<ResolutionFailedPayload>("resolution-failed", (event) => {
      const { title, preferenceId, episode } = event.payload;
      setResolutionFailedRequest({ title, displayTitle: title, episode: episode ?? 1, preferenceId });
    });
    return () => {
      unlisten.then((f) => f());
    };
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

  useEffect(() => {
    // An auto-mark writes straight to the DB in the background (see
    // EpisodeAutoMarkToasts, which owns the toast/undo UI for this event) —
    // this list has no periodic refresh of its own, so without this listener
    // the episode count here would look stale until some other trigger
    // (switching tabs, a manual edit) reloaded it.
    const unlisten = listen("episode-auto-marked", () => {
      reload().catch(() => {});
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

  async function resolvePending(toast: PendingToast, status: "watching" | "ignored") {
    setToasts((prev) => prev.map((t) => (t.id === toast.id ? { ...t, resolving: true } : t)));
    try {
      if (status === "ignored") {
        // Dismissing just resolves the raw stub row in place — no site push
        // happens for "ignored" and the matched title is irrelevant here.
        await invoke("set_anime_status", { title: toast.title, status });
      } else {
        const confirmedTitle = confirmedTitleFor(toast);
        if (confirmedTitle !== toast.title) {
          // The pending stub was created under the raw scraped title; once
          // confirmed under the matched title below, discard it so it
          // doesn't stick around as an orphaned pending row.
          await invoke("discard_pending_anime", { title: toast.title });
        }
        // Reuses the same save path as the Edit dialog so the initial watch
        // is pushed to every connected, matched site as a background job —
        // using the ids from the live AniList match directly rather than a
        // title lookup, since a brand-new detection isn't in any site's
        // synced snapshot yet for that lookup to find.
        await invoke<number>("save_anime_details", {
          title: confirmedTitle,
          anilistId: toast.anilistId,
          malId: toast.malId,
          kitsuId: toast.kitsuId,
          status,
          progress: toast.episode ?? 0,
          isRewatching: false,
          rewatchCount: 0,
          score: null,
          notes: "",
          startedAt: null,
          completedAt: null,
          titleEnglish: toast.englishTitle,
          titleRomaji: toast.romajiTitle,
        });
      }
      setToasts((prev) => prev.filter((t) => t.id !== toast.id));
      await reload();
    } catch (e) {
      setError(String(e));
      setToasts((prev) => prev.map((t) => (t.id === toast.id ? { ...t, resolving: false } : t)));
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

  async function runRowAction(action: string, entry: AnimeListEntry) {
    setActionError("");
    switch (action) {
      case "edit_details":
        setDialogMode("edit");
        setEditingEntry(entry);
        break;
      case "view_info":
        setDialogMode("info");
        setEditingEntry(entry);
        break;
      case "open_folder":
      case "view_page": {
        const command = action === "open_folder" ? "open_anime_folder" : "open_anime_page";
        try {
          await invoke(command, { title: entry.title });
        } catch (e) {
          setActionError(String(e));
        }
        break;
      }
      default:
        if (action.startsWith("play_next_episode:")) {
          const preferenceId = Number(action.slice("play_next_episode:".length));
          try {
            const outcome = await invoke<PlayNextEpisodeOutcome>("play_next_episode", {
              title: entry.title,
              preferenceId,
            });
            if (outcome.kind === "resolution_failed") {
              setResolutionFailedRequest({
                title: outcome.title,
                displayTitle: outcome.display_title,
                episode: outcome.episode,
                preferenceId: outcome.preference_id,
              });
            }
          } catch (e) {
            setActionError(String(e));
          }
        }
        break;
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
          const confirmedTitle = confirmedTitleFor(t);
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
                <div className="anime-toast-title">{confirmedTitle}</div>
                {confirmedTitle !== t.title && (
                  <div className="anime-toast-meta">Detected as "{t.title}"</div>
                )}
                {metaParts.length > 0 && <div className="anime-toast-meta">{metaParts.join(" · ")}</div>}
                <div className="anime-toast-actions">
                  <button disabled={t.resolving} onClick={() => resolvePending(t, "watching")}>
                    Add
                  </button>
                  <button disabled={t.resolving} onClick={() => resolvePending(t, "ignored")}>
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
      {actionError && <p className="anime-edit-error">{actionError}</p>}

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
              <div
                className="anime-row"
                key={entry.title}
                onDoubleClick={() => runRowAction(prefs.double_click, entry)}
                onMouseDown={(e) => {
                  // WebView2's default middle-click behavior (autoscroll/drag)
                  // engages on mousedown, before `auxclick` ever fires — so
                  // preventing it there is too late. Must be intercepted here
                  // for the middle-click action below to ever run.
                  if (e.button === 1) e.preventDefault();
                }}
                onAuxClick={(e) => {
                  if (e.button !== 1) return;
                  e.preventDefault();
                  runRowAction(prefs.middle_click, entry);
                }}
              >
                <div className="anime-row-cover">
                  {entry.cover_image ? (
                    <img src={entry.cover_image} alt="" loading="lazy" />
                  ) : (
                    <div className="anime-row-cover-placeholder" />
                  )}
                </div>
                <div className="anime-row-main">
                  <div className="anime-row-title">{displayTitle(entry, prefs)}</div>
                  <div className="anime-row-meta">{metaParts.length > 0 ? metaParts.join(" · ") : "–"}</div>
                  {entry.available_episode !== null && (
                    <div className="anime-row-new-episode">Episode {entry.available_episode} available</div>
                  )}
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
                  <button
                    className="anime-edit-btn"
                    onClick={() => {
                      setDialogMode("edit");
                      setEditingEntry(entry);
                    }}
                  >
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
          seasonLabel={editingEntry.season_label}
          initialTags={editingEntry.tags}
          mode={dialogMode}
          onClose={() => setEditingEntry(null)}
          onSaved={() => {
            setEditingEntry(null);
            reload();
          }}
          onTagsChanged={reload}
        />
      )}

      {manualUrlRequest && (
        <ManualUrlPrompt
          title={manualUrlRequest.title}
          displayTitle={manualUrlRequest.displayTitle}
          episode={manualUrlRequest.episode}
          onClose={() => setManualUrlRequest(null)}
          onProvided={() => setManualUrlRequest(null)}
        />
      )}

      {resolutionFailedRequest && (
        <ResolutionFailedPrompt
          title={resolutionFailedRequest.title}
          displayTitle={resolutionFailedRequest.displayTitle}
          episode={resolutionFailedRequest.episode}
          preferenceId={resolutionFailedRequest.preferenceId}
          preferences={playPreferences.map((p) => ({ id: p.id, label: playPreferenceLabel(p) }))}
          onClose={() => setResolutionFailedRequest(null)}
          onRetried={() => setResolutionFailedRequest(null)}
          onManualUrl={() => {
            const { title, displayTitle, episode } = resolutionFailedRequest;
            setManualUrlRequest({ title, displayTitle, episode });
            setResolutionFailedRequest(null);
          }}
        />
      )}
    </div>
  );
}

export default AnimeList;

import { useEffect, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import { STANDARD_STATUSES } from "../statuses";

interface AnimeDetails {
  title: string;
  status: string;
  progress: number;
  is_rewatching: boolean;
  rewatch_count: number;
  score: number | null;
  notes: string;
  started_at: string | null;
  completed_at: string | null;
  folder_path: string | null;
  alternative_titles: string;
  site_origin: string | null;
}

interface AnimeEditDialogProps {
  title: string;
  anilistId?: number;
  malId?: number;
  kitsuId?: number;
  coverImage?: string | null;
  format?: string | null;
  episodesTotal?: number | null;
  seasonLabel?: string | null;
  initialTags?: string[];
  mode?: "edit" | "info";
  onClose: () => void;
  onSaved: () => void;
  onTagsChanged?: () => void;
}

function statusLabel(status: string): string {
  return STANDARD_STATUSES.find((s) => s.id === status)?.label ?? status;
}

function AnimeEditDialog({
  title,
  anilistId,
  malId,
  kitsuId,
  coverImage,
  format,
  episodesTotal,
  seasonLabel,
  initialTags,
  mode = "edit",
  onClose,
  onSaved,
  onTagsChanged,
}: AnimeEditDialogProps) {
  const [viewMode, setViewMode] = useState<"edit" | "info">(mode);
  const [loading, setLoading] = useState(true);
  const [saving, setSaving] = useState(false);
  const [error, setError] = useState("");

  const [status, setStatus] = useState("plan_to_watch");
  const [progress, setProgress] = useState(0);
  const [isRewatching, setIsRewatching] = useState(false);
  const [rewatchCount, setRewatchCount] = useState(0);
  const [score, setScore] = useState<string>("");
  const [notes, setNotes] = useState("");
  const [startedAt, setStartedAt] = useState("");
  const [completedAt, setCompletedAt] = useState("");
  const [alternativeTitles, setAlternativeTitles] = useState("");
  const [folderPath, setFolderPath] = useState<string | null>(null);
  const [changingFolder, setChangingFolder] = useState(false);
  const [siteOrigin, setSiteOrigin] = useState<string | null>(null);
  const [websiteInput, setWebsiteInput] = useState("");
  const [settingWebsite, setSettingWebsite] = useState(false);
  const [openingPage, setOpeningPage] = useState(false);
  const [tags, setTags] = useState<string[]>(initialTags ?? []);
  const [allTags, setAllTags] = useState<string[]>([]);

  useEffect(() => {
    setViewMode(mode);
  }, [title, mode]);

  useEffect(() => {
    let cancelled = false;
    invoke<AnimeDetails | null>("get_anime_details", { title })
      .then((details) => {
        if (cancelled || !details) return;
        setStatus(details.status);
        setProgress(details.progress);
        setIsRewatching(details.is_rewatching);
        setRewatchCount(details.rewatch_count);
        setScore(details.score !== null ? (details.score / 10).toString() : "");
        setNotes(details.notes);
        setStartedAt(details.started_at ?? "");
        setCompletedAt(details.completed_at ?? "");
        setAlternativeTitles(details.alternative_titles);
        setFolderPath(details.folder_path);
        setSiteOrigin(details.site_origin);
        setWebsiteInput(details.site_origin ?? "");
      })
      .catch((e) => {
        if (!cancelled) setError(String(e));
      })
      .finally(() => {
        if (!cancelled) setLoading(false);
      });
    return () => {
      cancelled = true;
    };
  }, [title]);

  useEffect(() => {
    setTags(initialTags ?? []);
  }, [title, initialTags]);

  useEffect(() => {
    let cancelled = false;
    invoke<string[]>("get_all_tags")
      .then((t) => {
        if (!cancelled) setAllTags(t);
      })
      .catch(() => {});
    return () => {
      cancelled = true;
    };
  }, []);

  async function assignTag(tag: string) {
    if (!tag || tags.includes(tag)) return;
    try {
      await invoke("add_anime_tag", { title, tag });
      setTags((prev) => [...prev, tag]);
      onTagsChanged?.();
    } catch (e) {
      setError(String(e));
    }
  }

  async function removeTag(tag: string) {
    try {
      await invoke("remove_anime_tag", { title, tag });
      setTags((prev) => prev.filter((t) => t !== tag));
      onTagsChanged?.();
    } catch (e) {
      setError(String(e));
    }
  }

  async function changeFolder() {
    setChangingFolder(true);
    setError("");
    try {
      const chosen = await invoke<string | null>("set_anime_folder", { title, path: null });
      if (chosen !== null) setFolderPath(chosen);
    } catch (e) {
      setError(String(e));
    } finally {
      setChangingFolder(false);
    }
  }

  async function setWebsite() {
    setSettingWebsite(true);
    setError("");
    try {
      const origin = await invoke<string | null>("set_anime_website", { title, url: websiteInput || null });
      setSiteOrigin(origin);
      setWebsiteInput(origin ?? "");
    } catch (e) {
      setError(String(e));
    } finally {
      setSettingWebsite(false);
    }
  }

  async function openPage() {
    setOpeningPage(true);
    setError("");
    try {
      await invoke("open_anime_page", { title });
    } catch (e) {
      setError(String(e));
    } finally {
      setOpeningPage(false);
    }
  }

  async function handleSave() {
    setSaving(true);
    setError("");
    const parsedScore = score.trim() === "" ? null : Math.round(parseFloat(score) * 10);
    try {
      // The local write happens synchronously before this resolves; pushing
      // to AniList/MAL/Kitsu continues in the background as a tracked job,
      // so we don't wait on it here — failures surface via toast and the
      // Jobs page instead of blocking the dialog.
      await invoke<number>("save_anime_details", {
        title,
        anilistId: anilistId ?? null,
        malId: malId ?? null,
        kitsuId: kitsuId ?? null,
        status,
        progress,
        isRewatching,
        rewatchCount,
        score: parsedScore,
        notes,
        startedAt: startedAt || null,
        completedAt: completedAt || null,
      });
      await invoke("set_anime_alternative_titles", { title, value: alternativeTitles });
      onSaved();
    } catch (e) {
      setError(String(e));
    } finally {
      setSaving(false);
    }
  }

  const subtitle = [format, episodesTotal ? `${episodesTotal} episodes` : null, seasonLabel]
    .filter(Boolean)
    .join(" · ");

  return (
    <div className="anime-edit-overlay" onClick={onClose}>
      <div className="anime-edit-dialog" onClick={(e) => e.stopPropagation()}>
        <div className="anime-edit-header">
          {coverImage && <img className="anime-edit-cover" src={coverImage} alt="" />}
          <div>
            <h2 className="anime-edit-title">{title}</h2>
            <div className="anime-edit-subtitle">{subtitle}</div>
          </div>
        </div>

        {loading ? (
          <p>Loading...</p>
        ) : viewMode === "info" ? (
          <div className="anime-edit-form">
            <div className="anime-edit-field">
              <span>Status</span>
              <span>{statusLabel(status)}</span>
            </div>
            <div className="anime-edit-field">
              <span>Episodes watched</span>
              <span>
                {progress}/{episodesTotal ?? "?"}
              </span>
            </div>
            <div className="anime-edit-field">
              <span>Folder</span>
              <span>{folderPath ?? "Not matched yet"}</span>
            </div>
            <div className="anime-edit-field">
              <span>Website</span>
              <span>{siteOrigin ?? "Not detected yet"}</span>
            </div>
          </div>
        ) : (
          <div className="anime-edit-form">
            <label className="anime-edit-field">
              <span>Status</span>
              <select value={status} onChange={(e) => setStatus(e.target.value)}>
                {STANDARD_STATUSES.map((s) => (
                  <option key={s.id} value={s.id}>
                    {s.label}
                  </option>
                ))}
              </select>
            </label>

            <label className="anime-edit-field">
              <span>Episodes watched</span>
              <input
                type="number"
                min={0}
                max={episodesTotal ?? undefined}
                value={progress}
                onChange={(e) => setProgress(Math.max(0, parseInt(e.target.value, 10) || 0))}
              />
            </label>

            <label className="anime-edit-field">
              <span>Score (0-10)</span>
              <input
                type="number"
                min={0}
                max={10}
                step={0.1}
                placeholder="Unscored"
                value={score}
                onChange={(e) => setScore(e.target.value)}
              />
            </label>

            <label className="anime-edit-field anime-edit-checkbox">
              <input type="checkbox" checked={isRewatching} onChange={(e) => setIsRewatching(e.target.checked)} />
              <span>Rewatching</span>
            </label>

            <label className="anime-edit-field">
              <span>Rewatch count</span>
              <input
                type="number"
                min={0}
                value={rewatchCount}
                onChange={(e) => setRewatchCount(Math.max(0, parseInt(e.target.value, 10) || 0))}
              />
            </label>

            <label className="anime-edit-field">
              <span>Date started</span>
              <input type="date" value={startedAt} onChange={(e) => setStartedAt(e.target.value)} />
            </label>

            <label className="anime-edit-field">
              <span>Date completed</span>
              <input type="date" value={completedAt} onChange={(e) => setCompletedAt(e.target.value)} />
            </label>

            <label className="anime-edit-field anime-edit-field-wide">
              <span>Notes</span>
              <textarea rows={3} value={notes} onChange={(e) => setNotes(e.target.value)} />
            </label>

            <label className="anime-edit-field anime-edit-field-wide">
              <span>Alternative titles</span>
              <input
                type="text"
                placeholder="e.g. names your local files use, separated by semicolons"
                value={alternativeTitles}
                onChange={(e) => setAlternativeTitles(e.target.value)}
              />
            </label>

            <div className="anime-edit-field anime-edit-field-wide">
              <span>Folder</span>
              <div className="anime-edit-folder-row">
                <span>{folderPath ?? "Not matched yet"}</span>
                <button type="button" onClick={changeFolder} disabled={changingFolder}>
                  {changingFolder ? "…" : "Change…"}
                </button>
              </div>
            </div>

            <div className="anime-edit-field anime-edit-field-wide">
              <span>Website</span>
              <div className="anime-edit-folder-row">
                <input
                  type="text"
                  placeholder="e.g. https://animepahe.pw — auto-fills after the extension detects an episode, or falls back to a Webpage play preference if left unset"
                  value={websiteInput}
                  onChange={(e) => setWebsiteInput(e.target.value)}
                />
                <button type="button" onClick={setWebsite} disabled={settingWebsite}>
                  {settingWebsite ? "…" : "Set"}
                </button>
              </div>
            </div>

            <div className="anime-edit-field anime-edit-field-wide">
              <span>Tags</span>
              <div className="anime-tag-row">
                {tags.map((tag) => (
                  <span className="anime-tag-chip" key={tag}>
                    {tag}
                    <button onClick={() => removeTag(tag)}>×</button>
                  </span>
                ))}
                {allTags.filter((t) => !tags.includes(t)).length > 0 && (
                  <select className="anime-tag-assign" value="" onChange={(e) => assignTag(e.target.value)}>
                    <option value="" hidden>
                      + tag
                    </option>
                    {allTags
                      .filter((t) => !tags.includes(t))
                      .map((tag) => (
                        <option key={tag} value={tag}>
                          {tag}
                        </option>
                      ))}
                  </select>
                )}
              </div>
            </div>
          </div>
        )}

        {error && <p className="anime-edit-error">{error}</p>}

        <div className="anime-edit-actions">
          <button onClick={onClose} disabled={saving}>
            {viewMode === "info" ? "Close" : "Cancel"}
          </button>
          {viewMode === "info" ? (
            <>
              <button onClick={openPage} disabled={openingPage}>
                {openingPage ? "…" : "View full page"}
              </button>
              <button onClick={() => setViewMode("edit")}>Edit</button>
            </>
          ) : (
            <button onClick={handleSave} disabled={loading || saving}>
              {saving ? "Saving…" : "Save"}
            </button>
          )}
        </div>
      </div>
    </div>
  );
}

export default AnimeEditDialog;

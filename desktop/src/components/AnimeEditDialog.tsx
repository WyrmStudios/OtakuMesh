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
}

interface AnimeEditDialogProps {
  title: string;
  anilistId?: number;
  malId?: number;
  kitsuId?: number;
  coverImage?: string | null;
  format?: string | null;
  episodesTotal?: number | null;
  onClose: () => void;
  onSaved: () => void;
}

function AnimeEditDialog({
  title,
  anilistId,
  malId,
  kitsuId,
  coverImage,
  format,
  episodesTotal,
  onClose,
  onSaved,
}: AnimeEditDialogProps) {
  const [loading, setLoading] = useState(true);
  const [saving, setSaving] = useState(false);
  const [error, setError] = useState("");
  const [warnings, setWarnings] = useState<string[]>([]);

  const [status, setStatus] = useState("plan_to_watch");
  const [progress, setProgress] = useState(0);
  const [isRewatching, setIsRewatching] = useState(false);
  const [rewatchCount, setRewatchCount] = useState(0);
  const [score, setScore] = useState<string>("");
  const [notes, setNotes] = useState("");
  const [startedAt, setStartedAt] = useState("");
  const [completedAt, setCompletedAt] = useState("");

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

  async function handleSave() {
    setSaving(true);
    setError("");
    setWarnings([]);
    const parsedScore = score.trim() === "" ? null : Math.round(parseFloat(score) * 10);
    try {
      const result = await invoke<string[]>("save_anime_details", {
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
      if (result.length > 0) {
        setWarnings(result);
      } else {
        onSaved();
      }
    } catch (e) {
      setError(String(e));
    } finally {
      setSaving(false);
    }
  }

  return (
    <div className="anime-edit-overlay" onClick={onClose}>
      <div className="anime-edit-dialog" onClick={(e) => e.stopPropagation()}>
        <div className="anime-edit-header">
          {coverImage && <img className="anime-edit-cover" src={coverImage} alt="" />}
          <div>
            <h2 className="anime-edit-title">{title}</h2>
            <div className="anime-edit-subtitle">
              {[format, episodesTotal ? `${episodesTotal} episodes` : null].filter(Boolean).join(" · ")}
            </div>
          </div>
        </div>

        {loading ? (
          <p>Loading...</p>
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
          </div>
        )}

        {error && <p className="anime-edit-error">{error}</p>}
        {warnings.length > 0 && <p className="anime-row-unmatched">{warnings.join(" · ")}</p>}

        <div className="anime-edit-actions">
          <button onClick={onClose} disabled={saving}>
            Cancel
          </button>
          <button onClick={handleSave} disabled={loading || saving}>
            {saving ? "Saving…" : "Save"}
          </button>
        </div>
      </div>
    </div>
  );
}

export default AnimeEditDialog;

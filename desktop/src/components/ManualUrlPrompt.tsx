import { useState } from "react";
import { invoke } from "@tauri-apps/api/core";

interface ManualUrlPromptProps {
  title: string;
  displayTitle: string;
  episode: number;
  onClose: () => void;
  onProvided: () => void;
}

/// Shown when a "URL Auto Learner" webpage play preference doesn't yet have
/// enough watch history to derive a URL template for this title (see
/// `PlayNextEpisodeOutcome::NeedsManualUrl` in lib.rs). The URL submitted
/// here also seeds future auto-derivation for the same title, via
/// `provide_episode_url` (a `progress_percent = 0` watch_events row — never
/// counts as "watched", only ever usable as a template sample). `title`
/// (the canonical stored title) is what actually gets submitted, so the
/// seeded row lands on the real row; `displayTitle` is only for the prompt
/// text — the preference's declared title-language variant when known,
/// since the site the user is about to search by hand may only list this
/// anime under its English or Romaji name, not necessarily the spelling
/// `title` happens to be stored under.
function ManualUrlPrompt({ title, displayTitle, episode, onClose, onProvided }: ManualUrlPromptProps) {
  const [url, setUrl] = useState("");
  const [submitting, setSubmitting] = useState(false);
  const [error, setError] = useState("");

  async function submit() {
    const trimmed = url.trim();
    if (!trimmed) return;
    setSubmitting(true);
    setError("");
    try {
      await invoke("provide_episode_url", { title, episode, url: trimmed });
      onProvided();
    } catch (e) {
      setError(String(e));
    } finally {
      setSubmitting(false);
    }
  }

  return (
    <div className="anime-edit-overlay" onClick={onClose}>
      <div className="anime-edit-dialog" onClick={(e) => e.stopPropagation()}>
        <h3>No URL pattern learned yet</h3>
        <p className="settings-hint">
          Paste the full link for <strong>{displayTitle}</strong> episode {episode}. Otakumesh will remember it and
          construct future episode links automatically from then on.
        </p>
        {error && <p className="anime-edit-error">{error}</p>}
        <label className="anime-edit-field">
          <span>Episode {episode} URL</span>
          <input
            type="text"
            autoFocus
            placeholder="https://example.com/watch/show/ep-1"
            value={url}
            onChange={(e) => setUrl(e.target.value)}
            onKeyDown={(e) => {
              if (e.key === "Enter") submit();
            }}
          />
        </label>
        <div className="anime-edit-actions">
          <button onClick={onClose} disabled={submitting}>
            Cancel
          </button>
          <button onClick={submit} disabled={submitting || !url.trim()}>
            {submitting ? "…" : "Open"}
          </button>
        </div>
      </div>
    </div>
  );
}

export default ManualUrlPrompt;

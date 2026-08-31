import { useState } from "react";
import { invoke } from "@tauri-apps/api/core";

interface PreferenceOption {
  id: number;
  label: string;
}

interface ResolutionFailedPromptProps {
  title: string;
  displayTitle: string;
  episode: number;
  preferenceId: number;
  preferences: PreferenceOption[];
  onClose: () => void;
  onRetried: () => void;
  onManualUrl: () => void;
}

/// Shown when a search-based webpage play preference (`dropdown`/`enter_click`)
/// has repeatedly failed to resolve/click through to an episode — either
/// synchronously (`PlayNextEpisodeOutcome::ResolutionFailed`) or, more often,
/// via the async `resolution-failed` event once `/resolution-feedback`'s
/// `no_match` count crosses `RESOLUTION_FAILURE_THRESHOLD` (the command
/// itself already returned `Opened` by the time the extension's click
/// outcome is known). `title` is the canonical `anime_status.title` used for
/// re-invoking `play_next_episode`; `displayTitle` is only for the prompt's
/// own wording, same convention as `ManualUrlPrompt`.
function ResolutionFailedPrompt({
  title,
  displayTitle,
  episode,
  preferenceId,
  preferences,
  onClose,
  onRetried,
  onManualUrl,
}: ResolutionFailedPromptProps) {
  const [activePreferenceId, setActivePreferenceId] = useState(preferenceId);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState("");

  async function retry() {
    setBusy(true);
    setError("");
    try {
      await invoke("play_next_episode", { title, preferenceId: activePreferenceId });
      onRetried();
    } catch (e) {
      setError(String(e));
    } finally {
      setBusy(false);
    }
  }

  async function openProviderSearch() {
    setBusy(true);
    setError("");
    try {
      await invoke("open_play_preference_home", { title, preferenceId: activePreferenceId });
      onRetried();
    } catch (e) {
      setError(String(e));
    } finally {
      setBusy(false);
    }
  }

  return (
    <div className="anime-edit-overlay" onClick={onClose}>
      <div className="anime-edit-dialog" onClick={(e) => e.stopPropagation()}>
        <h3>Couldn't find that episode</h3>
        <p className="settings-hint">
          Otakumesh repeatedly failed to find episode {episode} of <strong>{displayTitle}</strong> on this site.
        </p>
        {error && <p className="anime-edit-error">{error}</p>}
        {preferences.length > 1 && (
          <label className="anime-edit-field">
            <span>Play Preference</span>
            <select
              value={activePreferenceId}
              onChange={(e) => setActivePreferenceId(Number(e.target.value))}
            >
              {preferences.map((p) => (
                <option key={p.id} value={p.id}>
                  {p.label}
                </option>
              ))}
            </select>
          </label>
        )}
        <div className="anime-edit-actions">
          <button onClick={onClose} disabled={busy}>
            Cancel
          </button>
          <button onClick={onManualUrl} disabled={busy}>
            I have the episode URL
          </button>
          <button onClick={openProviderSearch} disabled={busy}>
            {busy ? "…" : "Open Provider Search"}
          </button>
          <button onClick={retry} disabled={busy}>
            {busy ? "…" : "Retry"}
          </button>
        </div>
      </div>
    </div>
  );
}

export default ResolutionFailedPrompt;

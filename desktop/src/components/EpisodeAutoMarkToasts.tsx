import { useEffect, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";

interface EpisodeAutoMarkedPayload {
  title: string;
  episode: number;
  previousEpisode: number;
  titleEnglish: string | null;
  titleRomaji: string | null;
}

interface ToastEntry extends EpisodeAutoMarkedPayload {
  id: number;
  undoing: boolean;
  undone: boolean;
  error: string;
}

const VISIBLE_MS = 10000;

function EpisodeAutoMarkToasts() {
  const [toasts, setToasts] = useState<ToastEntry[]>([]);

  useEffect(() => {
    const unlisten = listen<EpisodeAutoMarkedPayload>("episode-auto-marked", (event) => {
      const id = Date.now() + Math.random();
      const toast: ToastEntry = { ...event.payload, id, undoing: false, undone: false, error: "" };
      setToasts((prev) => [...prev, toast]);
      setTimeout(() => {
        setToasts((prev) => prev.filter((t) => t.id !== id));
      }, VISIBLE_MS);
    });
    return () => {
      unlisten.then((f) => f());
    };
  }, []);

  function dismiss(id: number) {
    setToasts((prev) => prev.filter((t) => t.id !== id));
  }

  async function undo(toast: ToastEntry) {
    setToasts((prev) => prev.map((t) => (t.id === toast.id ? { ...t, undoing: true, error: "" } : t)));
    try {
      await invoke("undo_episode_mark", { title: toast.title, revertTo: toast.previousEpisode });
      setToasts((prev) => prev.map((t) => (t.id === toast.id ? { ...t, undoing: false, undone: true } : t)));
      setTimeout(() => dismiss(toast.id), 2500);
    } catch (e) {
      setToasts((prev) => prev.map((t) => (t.id === toast.id ? { ...t, undoing: false, error: String(e) } : t)));
    }
  }

  if (toasts.length === 0) return null;

  return (
    <div className="episode-auto-toasts">
      {toasts.map((t) => {
        const displayTitle = t.titleEnglish ?? t.titleRomaji ?? t.title;
        return (
          <div className="episode-auto-toast" key={t.id}>
            <div className="episode-auto-toast-body">
              <div className="episode-auto-toast-title">{displayTitle}</div>
              <div className="episode-auto-toast-meta">
                {t.undone ? "Reverted" : `Marked episode ${t.episode} as watched`}
              </div>
              {t.error && <div className="episode-auto-toast-error">{t.error}</div>}
              {!t.undone && (
                <div className="episode-auto-toast-actions">
                  <button onClick={() => undo(t)} disabled={t.undoing}>
                    {t.undoing ? "Undoing…" : "Undo"}
                  </button>
                </div>
              )}
            </div>
            <button className="episode-auto-toast-dismiss" onClick={() => dismiss(t.id)}>
              ×
            </button>
          </div>
        );
      })}
    </div>
  );
}

export default EpisodeAutoMarkToasts;

import { useEffect, useState } from "react";
import { listen } from "@tauri-apps/api/event";

interface JobPayload {
  id: number;
  kind: "save_anime" | "resolve_conflict" | "auto_watch";
  title: string;
  status: "running" | "succeeded" | "failed";
  warnings: string[];
  error: string | null;
}

interface ToastEntry {
  id: number;
  title: string;
  status: "succeeded" | "failed";
  messages: string[];
}

function JobToasts() {
  const [toasts, setToasts] = useState<ToastEntry[]>([]);

  useEffect(() => {
    const unlisten = listen<JobPayload>("job-updated", (event) => {
      const job = event.payload;
      if (job.status === "running") return;
      const status = job.status;
      const messages = status === "failed" ? [job.error ?? "Unknown error"] : job.warnings;
      if (messages.length === 0) return;
      const toast: ToastEntry = { id: job.id, title: job.title, status, messages };
      setToasts((prev) => [...prev, toast]);
      setTimeout(() => {
        setToasts((prev) => prev.filter((t) => t.id !== toast.id));
      }, 8000);
    });
    return () => {
      unlisten.then((f) => f());
    };
  }, []);

  function dismiss(id: number) {
    setToasts((prev) => prev.filter((t) => t.id !== id));
  }

  if (toasts.length === 0) return null;

  return (
    <div className="job-toasts">
      {toasts.map((t) => (
        <div className={`job-toast job-toast-${t.status}`} key={t.id}>
          <div className="job-toast-body">
            <div className="job-toast-title">{t.title}</div>
            <div className="job-toast-message">{t.messages.join(" · ")}</div>
          </div>
          <button className="job-toast-dismiss" onClick={() => dismiss(t.id)}>
            ×
          </button>
        </div>
      ))}
    </div>
  );
}

export default JobToasts;

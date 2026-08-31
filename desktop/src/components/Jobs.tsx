import { useEffect, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";

interface JobPayload {
  id: number;
  kind: "save_anime" | "resolve_conflict" | "auto_watch";
  title: string;
  status: "running" | "succeeded" | "failed";
  warnings: string[];
  error: string | null;
  created_at: number;
  finished_at: number | null;
}

const KIND_LABELS: Record<JobPayload["kind"], string> = {
  save_anime: "Save",
  resolve_conflict: "Resolve conflict",
  auto_watch: "Auto-marked",
};

const STATUS_LABELS: Record<JobPayload["status"], string> = {
  running: "Running…",
  succeeded: "Done",
  failed: "Failed",
};

function formatTime(epochSeconds: number): string {
  return new Date(epochSeconds * 1000).toLocaleTimeString(undefined, { hour: "2-digit", minute: "2-digit" });
}

function Jobs() {
  const [jobs, setJobs] = useState<JobPayload[]>([]);
  const [loading, setLoading] = useState(true);
  const [error, setError] = useState("");

  useEffect(() => {
    let cancelled = false;
    invoke<JobPayload[]>("list_jobs")
      .then((j) => {
        if (!cancelled) setJobs(j);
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
  }, []);

  useEffect(() => {
    const unlisten = listen<JobPayload>("job-updated", (event) => {
      setJobs((prev) => {
        const job = event.payload;
        const idx = prev.findIndex((j) => j.id === job.id);
        if (idx === -1) return [job, ...prev];
        const next = [...prev];
        next[idx] = job;
        return next;
      });
    });
    return () => {
      unlisten.then((f) => f());
    };
  }, []);

  return (
    <div>
      <h2>Jobs</h2>
      <p className="settings-hint">
        Saves and sync-conflict resolutions push to AniList, MyAnimeList, and Kitsu in the background — this
        is where you can check whether one actually landed.
      </p>

      {loading && <p>Loading...</p>}
      {error && <p>Failed to load: {error}</p>}

      {!loading && !error && jobs.length === 0 && <p>No jobs yet.</p>}

      {!loading && !error && jobs.length > 0 && (
        <div className="anime-rows">
          {jobs.map((job) => {
            const messages = job.status === "failed" ? [job.error ?? "Unknown error"] : job.warnings;
            return (
              <div className="anime-row job-row" key={job.id}>
                <div className="anime-row-main">
                  <div className="anime-row-title">{job.title}</div>
                  <div className="anime-row-meta">
                    {KIND_LABELS[job.kind]} · started {formatTime(job.created_at)}
                    {job.finished_at !== null ? ` · finished ${formatTime(job.finished_at)}` : ""}
                  </div>
                  {messages.length > 0 && <div className="anime-row-unmatched">{messages.join(" · ")}</div>}
                </div>
                <div className="anime-row-controls">
                  <span className={`job-status job-status-${job.status}`}>{STATUS_LABELS[job.status]}</span>
                </div>
              </div>
            );
          })}
        </div>
      )}
    </div>
  );
}

export default Jobs;

use std::sync::{Arc, Mutex};
use std::time::{SystemTime, UNIX_EPOCH};

use serde::Serialize;
use tauri::{AppHandle, Emitter};

use crate::db::{Db, JobRecord};

/// Cap on retained in-memory job history — a generous safety valve so a very
/// long-running session (weeks without a restart) can't grow this vec
/// unbounded. In practice the 30-day DB retention (see `RETENTION_SECS`) is
/// what actually governs how much history is visible.
const MAX_JOBS: usize = 1000;

/// How long finished job history is kept around, both on disk and in the
/// in-memory list hydrated from it at startup.
const RETENTION_SECS: i64 = 30 * 24 * 60 * 60;

fn now_secs() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .expect("system clock before unix epoch")
        .as_secs() as i64
}

#[derive(Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum JobKind {
    SaveAnime,
    ResolveConflict,
    AutoWatch,
}

impl JobKind {
    fn as_str(&self) -> &'static str {
        match self {
            JobKind::SaveAnime => "save_anime",
            JobKind::ResolveConflict => "resolve_conflict",
            JobKind::AutoWatch => "auto_watch",
        }
    }

    fn from_str(s: &str) -> Self {
        match s {
            "resolve_conflict" => JobKind::ResolveConflict,
            "auto_watch" => JobKind::AutoWatch,
            _ => JobKind::SaveAnime,
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum JobStatus {
    Running,
    Succeeded,
    Failed,
}

impl JobStatus {
    fn as_str(&self) -> &'static str {
        match self {
            JobStatus::Running => "running",
            JobStatus::Succeeded => "succeeded",
            JobStatus::Failed => "failed",
        }
    }

    fn from_str(s: &str) -> Self {
        match s {
            "succeeded" => JobStatus::Succeeded,
            "failed" => JobStatus::Failed,
            _ => JobStatus::Running,
        }
    }
}

#[derive(Clone, Serialize)]
pub struct Job {
    pub id: u64,
    pub kind: JobKind,
    pub title: String,
    pub status: JobStatus,
    pub warnings: Vec<String>,
    pub error: Option<String>,
    pub created_at: i64,
    pub finished_at: Option<i64>,
}

impl Job {
    fn to_record(&self) -> JobRecord {
        JobRecord {
            id: self.id as i64,
            kind: self.kind.as_str().to_string(),
            title: self.title.clone(),
            status: self.status.as_str().to_string(),
            warnings_json: serde_json::to_string(&self.warnings).unwrap_or_else(|_| "[]".to_string()),
            error: self.error.clone(),
            created_at: self.created_at,
            finished_at: self.finished_at,
        }
    }

    /// A job still `Running` in a loaded record means the app was killed
    /// mid-push — nothing is actually running it anymore, so it's surfaced
    /// as failed rather than left stuck "Running" forever.
    fn from_record(record: JobRecord) -> Self {
        let loaded_status = JobStatus::from_str(&record.status);
        let (status, error) = if loaded_status == JobStatus::Running {
            (JobStatus::Failed, Some("interrupted by app restart".to_string()))
        } else {
            (loaded_status, record.error)
        };
        Job {
            id: record.id as u64,
            kind: JobKind::from_str(&record.kind),
            title: record.title,
            status,
            warnings: serde_json::from_str(&record.warnings_json).unwrap_or_default(),
            error,
            created_at: record.created_at,
            finished_at: record.finished_at.or(Some(record.created_at)),
        }
    }
}

struct JobQueueInner {
    jobs: Vec<Job>,
    next_id: u64,
}

/// Tracks in-flight and recently-finished background pushes (a save or a
/// sync-conflict resolution) so the UI can hand off to the site pushes
/// without blocking on them, while still surfacing failures somewhere the
/// user can find them. Cheap to clone — shares one queue via `Arc`.
///
/// Persisted to the same SQLite DB `db.rs` manages (`jobs` table) so history
/// survives an app restart; kept for `RETENTION_SECS` (~30 days), pruned on
/// startup.
#[derive(Clone)]
pub struct JobQueue {
    inner: Arc<Mutex<JobQueueInner>>,
    app_handle: AppHandle,
    db: Db,
}

impl JobQueue {
    pub fn new(app_handle: AppHandle, db: Db) -> Self {
        let cutoff = now_secs() - RETENTION_SECS;
        if let Err(e) = db.prune_jobs_before(cutoff) {
            eprintln!("failed to prune old jobs: {e}");
        }
        let mut jobs: Vec<Job> = db
            .recent_jobs(cutoff)
            .unwrap_or_default()
            .into_iter()
            .map(Job::from_record)
            .collect();
        jobs.truncate(MAX_JOBS);
        let next_id = db.max_job_id().unwrap_or(0) as u64 + 1;

        JobQueue {
            inner: Arc::new(Mutex::new(JobQueueInner { jobs, next_id })),
            app_handle,
            db,
        }
    }

    /// Registers a new running job and returns its id. Callers spawn the
    /// actual network-bound work after this and report back via `finish`.
    pub fn start(&self, kind: JobKind, title: &str) -> u64 {
        let job = {
            let mut inner = self.inner.lock().expect("job queue mutex poisoned");
            let id = inner.next_id;
            inner.next_id += 1;
            let job = Job {
                id,
                kind,
                title: title.to_string(),
                status: JobStatus::Running,
                warnings: Vec::new(),
                error: None,
                created_at: now_secs(),
                finished_at: None,
            };
            inner.jobs.insert(0, job.clone());
            inner.jobs.truncate(MAX_JOBS);
            job
        };
        if let Err(e) = self.db.upsert_job(&job.to_record()) {
            eprintln!("failed to persist job {}: {e}", job.id);
        }
        let _ = self.app_handle.emit("job-updated", &job);
        job.id
    }

    pub fn finish(&self, id: u64, result: Result<Vec<String>, String>) {
        let job = {
            let mut inner = self.inner.lock().expect("job queue mutex poisoned");
            let Some(job) = inner.jobs.iter_mut().find(|j| j.id == id) else {
                return;
            };
            job.finished_at = Some(now_secs());
            match result {
                Ok(warnings) => {
                    job.status = JobStatus::Succeeded;
                    job.warnings = warnings;
                }
                Err(e) => {
                    job.status = JobStatus::Failed;
                    job.error = Some(e);
                }
            }
            job.clone()
        };
        if let Err(e) = self.db.upsert_job(&job.to_record()) {
            eprintln!("failed to persist job {}: {e}", job.id);
        }
        let _ = self.app_handle.emit("job-updated", &job);
    }

    pub fn list(&self) -> Vec<Job> {
        self.inner.lock().expect("job queue mutex poisoned").jobs.clone()
    }
}

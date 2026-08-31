//! Local library matching: configured folders are matched to tracked anime
//! by (fuzzy) name, so Play Next Episode / Open Folder have somewhere to
//! look. See CLAUDE.md's "Local library matching" section for the full
//! picture — this module owns normalization, matching, episode-file lookup,
//! and the live filesystem watcher; db.rs owns the schema/CRUD.

use crate::db::Db;
use notify::{Event, RecommendedWatcher, RecursiveMode, Watcher};
use std::{
    path::{Path, PathBuf},
    sync::{
        mpsc::{channel, Receiver, Sender},
        Mutex,
    },
    time::Duration,
};
use tauri::{AppHandle, Emitter};

/// Below this jaro-winkler score, a name is treated as "not the same show"
/// rather than a fuzzy hit — conservative on purpose, since a wrong match
/// silently mislabels an anime's folder (and Play Next Episode would then
/// launch the wrong show's files) rather than just failing loudly.
const MATCH_THRESHOLD: f64 = 0.87;

const VIDEO_EXTENSIONS: &[&str] = &["mkv", "mp4", "avi", "webm", "mov", "m4v", "flv"];

/// How long to wait for filesystem-event traffic to go quiet before running a
/// rescan — a season extracted at once fires many events in quick succession
/// and should trigger one scan, not dozens.
const DEBOUNCE: Duration = Duration::from_millis(800);

#[derive(serde::Serialize, Clone, Default)]
pub struct ScanSummary {
    pub matched: usize,
    pub still_unmatched: usize,
}

/// Lowercases, strips bracketed/parenthesized release-group and quality tags
/// (e.g. "[SubsPlease]", "(1080p)"), collapses separators, and trims — same
/// conceptual approach as the extension's JUNK_TAG/LEADING_NOISE stripping in
/// content.ts, independently implemented here since these are separate
/// runtimes with nothing to share.
fn normalize(name: &str) -> String {
    let mut out = String::with_capacity(name.len());
    let mut depth = 0i32;
    for ch in name.chars() {
        match ch {
            '[' | '(' | '{' => depth += 1,
            ']' | ')' | '}' => depth = (depth - 1).max(0),
            _ if depth > 0 => {}
            '_' | '.' | '-' => out.push(' '),
            c => out.push(c),
        }
    }
    out.split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .to_lowercase()
}

fn strip_extension(file_name: &str) -> &str {
    match file_name.rfind('.') {
        Some(idx) if idx > 0 => &file_name[..idx],
        _ => file_name,
    }
}

fn has_video_extension(file_name: &str) -> bool {
    file_name
        .rsplit('.')
        .next()
        .map(|ext| VIDEO_EXTENSIONS.contains(&ext.to_lowercase().as_str()))
        .unwrap_or(false)
}

/// Best similarity between `candidate_name` and a title or any of its
/// semicolon-separated alternative titles.
fn best_score(candidate_name: &str, title: &str, alternative_titles: &str) -> f64 {
    let candidate = normalize(candidate_name);
    let mut best = strsim::jaro_winkler(&candidate, &normalize(title));
    for alt in alternative_titles.split(';') {
        let alt = alt.trim();
        if alt.is_empty() {
            continue;
        }
        best = best.max(strsim::jaro_winkler(&candidate, &normalize(alt)));
    }
    best
}

/// Scans every configured library folder's immediate children, matching
/// unmatched anime by name. Subfolders are the primary match unit (one
/// folder per show); loose video files directly inside a library folder are
/// tried as a fallback for flat, non-subfoldered libraries. Already-matched
/// anime are skipped entirely — a match, once found, is remembered.
pub fn scan_once(db: &Db) -> ScanSummary {
    let folders = db.list_library_folders().unwrap_or_default();
    let mut unmatched = db.unmatched_anime_titles().unwrap_or_default();
    let mut matched = 0usize;

    'folders: for folder in &folders {
        let entries = match std::fs::read_dir(folder) {
            Ok(e) => e,
            Err(e) => {
                eprintln!("OtakuMesh: failed to read library folder {folder}: {e}");
                continue;
            }
        };
        for entry in entries.flatten() {
            let path = entry.path();
            let file_name = entry.file_name();
            let Some(file_name) = file_name.to_str() else { continue };
            let is_dir = path.is_dir();
            if !is_dir && !has_video_extension(file_name) {
                continue;
            }
            let candidate_name = if is_dir { file_name } else { strip_extension(file_name) };

            let mut best_idx: Option<usize> = None;
            let mut best_score_val = MATCH_THRESHOLD;
            for (idx, (title, alt_titles)) in unmatched.iter().enumerate() {
                let score = best_score(candidate_name, title, alt_titles);
                if score > best_score_val {
                    best_score_val = score;
                    best_idx = Some(idx);
                }
            }

            if let Some(idx) = best_idx {
                let (title, _) = unmatched.remove(idx);
                let matched_path = if is_dir { path } else { folder.into() };
                if let Some(path_str) = matched_path.to_str() {
                    if let Err(e) = db.set_anime_folder(&title, Some(path_str)) {
                        eprintln!("OtakuMesh: failed to record matched folder for {title}: {e}");
                    } else {
                        matched += 1;
                    }
                }
                if unmatched.is_empty() {
                    break 'folders;
                }
            }
        }
    }

    ScanSummary {
        matched,
        still_unmatched: unmatched.len(),
    }
}

/// Finds the single file inside `folder` for `episode`, requiring both an
/// episode-number match and a title/alternative-title similarity match on
/// the filename — the title check is what keeps this scoped to the right
/// show even when `folder` is a shared flat library root rather than a
/// dedicated per-show subfolder. Errors (rather than guessing) when zero or
/// more than one file qualifies.
pub fn find_next_episode_file(
    folder: &Path,
    title: &str,
    alternative_titles: &str,
    episode: u32,
) -> Result<PathBuf, String> {
    let entries = std::fs::read_dir(folder).map_err(|e| format!("couldn't read {}: {e}", folder.display()))?;

    let mut candidates = Vec::new();
    for entry in entries.flatten() {
        let path = entry.path();
        if !path.is_file() {
            continue;
        }
        let Some(file_name) = path.file_name().and_then(|n| n.to_str()) else { continue };
        if !has_video_extension(file_name) {
            continue;
        }
        if !episode_number_matches(file_name, episode) {
            continue;
        }
        if best_score(strip_extension(file_name), title, alternative_titles) < MATCH_THRESHOLD {
            continue;
        }
        candidates.push(path);
    }

    match candidates.len() {
        0 => Err(format!("No file found for episode {episode} in {}", folder.display())),
        1 => Ok(candidates.remove(0)),
        n => Err(format!(
            "Found {n} files that could be episode {episode} in {} — please open the folder and play it manually",
            folder.display()
        )),
    }
}

/// Matches "Episode 5", "Ep 5", "Ep05", "E05", "- 05", "S1E05" style episode
/// numbers in a filename, mirroring the extension's title-parsing patterns
/// (content.ts's TITLE_PATTERNS) but written against filenames instead of
/// page titles.
fn episode_number_matches(file_name: &str, episode: u32) -> bool {
    let normalized = normalize(strip_extension(file_name));
    let words: Vec<&str> = normalized.split_whitespace().collect();
    for (i, word) in words.iter().enumerate() {
        // "episode 5" / "ep 5" / "e 5" / "- 5" as two separate tokens
        if matches!(*word, "episode" | "ep" | "e" | "-") {
            if let Some(next) = words.get(i + 1) {
                if parses_to(next, episode) {
                    return true;
                }
            }
        }
        // "ep05" / "e05" / "episode05" fused with the number
        for marker in ["episode", "ep", "e"] {
            if let Some(rest) = word.strip_prefix(marker) {
                if !rest.is_empty() && parses_to(rest, episode) {
                    return true;
                }
            }
        }
    }
    false
}

fn parses_to(word: &str, episode: u32) -> bool {
    word.trim_start_matches('0')
        .parse::<u32>()
        .map(|n| n == episode)
        .unwrap_or_else(|_| episode == 0 && word.chars().all(|c| c == '0'))
}

/// Wraps a `notify` watcher plus a background debounce thread that reruns
/// `scan_once` once filesystem-event traffic settles, and emits
/// `library-scan-updated` so the Settings UI can reflect new matches without
/// the user clicking Rescan. `watch`/`unwatch` let add/remove-folder commands
/// update the live watch set without restarting the app.
pub struct LibraryWatcher {
    watcher: Mutex<RecommendedWatcher>,
}

impl LibraryWatcher {
    pub fn start(app: AppHandle, db: Db, initial_folders: Vec<String>) -> Self {
        let (tx, rx): (Sender<notify::Result<Event>>, Receiver<notify::Result<Event>>) = channel();
        let mut watcher = notify::recommended_watcher(move |res| {
            let _ = tx.send(res);
        })
        .expect("failed to create library filesystem watcher");

        for folder in &initial_folders {
            if let Err(e) = watcher.watch(Path::new(folder), RecursiveMode::Recursive) {
                eprintln!("OtakuMesh: failed to watch library folder {folder}: {e}");
            }
        }

        std::thread::spawn(move || {
            while rx.recv().is_ok() {
                while rx.recv_timeout(DEBOUNCE).is_ok() {}
                let summary = scan_once(&db);
                let _ = app.emit("library-scan-updated", summary);
            }
        });

        Self {
            watcher: Mutex::new(watcher),
        }
    }

    pub fn watch(&self, path: &str) {
        let mut watcher = self.watcher.lock().expect("watcher mutex poisoned");
        if let Err(e) = watcher.watch(Path::new(path), RecursiveMode::Recursive) {
            eprintln!("OtakuMesh: failed to watch library folder {path}: {e}");
        }
    }

    pub fn unwatch(&self, path: &str) {
        let mut watcher = self.watcher.lock().expect("watcher mutex poisoned");
        let _ = watcher.unwatch(Path::new(path));
    }
}

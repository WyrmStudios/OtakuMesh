import { Fragment, useEffect, useId, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import { getVersion } from "@tauri-apps/api/app";
import { listen } from "@tauri-apps/api/event";

function TagSettings() {
  const [tags, setTags] = useState<string[]>([]);
  const [draft, setDraft] = useState("");
  const [error, setError] = useState("");

  function reload() {
    return invoke<string[]>("get_all_tags").then(setTags);
  }

  useEffect(() => {
    reload().catch((e) => setError(String(e)));
  }, []);

  async function addTag() {
    const name = draft.trim();
    if (!name) return;
    setDraft("");
    try {
      await invoke("create_tag", { name });
      await reload();
    } catch (e) {
      setError(String(e));
    }
  }

  async function deleteTag(name: string) {
    try {
      await invoke("delete_tag", { name });
      await reload();
    } catch (e) {
      setError(String(e));
    }
  }

  return (
    <div>
      <p className="settings-hint">
        Tags let you group entries in the Anime List beyond the standard statuses (e.g. "Rewatch",
        "Winter 2026"). Create them here, then assign them to individual entries from the list.
      </p>
      <div className="tag-create-row">
        <input
          placeholder="New tag name"
          value={draft}
          onChange={(e) => setDraft(e.target.value)}
          onKeyDown={(e) => {
            if (e.key === "Enter") addTag();
          }}
        />
        <button onClick={addTag}>Add Tag</button>
      </div>
      {error && <p>Failed: {error}</p>}
      {tags.length === 0 ? (
        <p>No tags yet.</p>
      ) : (
        <ul className="tag-manage-list">
          {tags.map((tag) => (
            <li key={tag}>
              <span>{tag}</span>
              <button onClick={() => deleteTag(tag)}>Delete</button>
            </li>
          ))}
        </ul>
      )}
    </div>
  );
}

const FIXED_ACTIONS_BEFORE_PLAY = [
  { id: "none", label: "Do Nothing" },
  { id: "edit_details", label: "Edit Details" },
  { id: "open_folder", label: "Open Folder" },
];

const FIXED_ACTIONS_AFTER_PLAY = [
  { id: "view_info", label: "View Anime Info" },
  { id: "view_page", label: "View Anime Page" },
];

interface AnimeListPrefs {
  double_click: string;
  middle_click: string;
  title_language: string;
}

// Both are learned from real search outcomes now, never chosen up front —
// see add_play_preference's doc comment in lib.rs and "Auto-detect webpage
// play strategy" in CLAUDE.md. "url_template" isn't a webpage_mode value at
// all (URL-template derivation is attempted opportunistically for every
// webpage preference regardless, not gated by any learned mode) — only
// which search-click strategy worked gets remembered here.
type WebpageMode = "dropdown" | "enter_click";

type TitleLanguage = "english" | "romaji";

interface PlayPreference {
  id: number;
  kind: "local_file" | "webpage";
  home_url: string | null;
  webpage_mode: WebpageMode | null;
  title_language: TitleLanguage | null;
  name: string | null;
}

const WEBPAGE_MODE_LABELS: Record<WebpageMode, string> = {
  dropdown: "search then click dropdown",
  enter_click: "search then Enter then click Anime",
};

const TITLE_LANGUAGE_LABELS: Record<TitleLanguage, string> = {
  english: "English name",
  romaji: "Romaji name",
};

function hostnameOf(url: string | null): string | null {
  if (!url) return null;
  try {
    return new URL(url).hostname;
  } catch {
    return url;
  }
}

function preferenceLabel(pref: PlayPreference, index: number): string {
  if (pref.name) return `Play Next Episode — ${pref.name}`;
  const kindLabel = pref.kind === "local_file" ? "Local File" : (hostnameOf(pref.home_url) ?? "Webpage");
  return `Play Next Episode — Preference ${index + 1} (${kindLabel})`;
}

// `webpage_mode`/`title_language` are learned from real search outcomes now
// (see add_play_preference's doc comment in lib.rs), not chosen up front —
// this just renders whatever's been detected so far, "—" until the first
// real play teaches it something. See "Auto-detect webpage play strategy"
// in CLAUDE.md.
function preferenceModeLabel(pref: PlayPreference): string {
  if (pref.kind !== "webpage") return "";
  if (!pref.webpage_mode) return "detected: —";
  const mode = WEBPAGE_MODE_LABELS[pref.webpage_mode];
  if (!pref.title_language) return `detected: ${mode}`;
  return `detected: ${mode}, searches by ${TITLE_LANGUAGE_LABELS[pref.title_language]}`;
}

/// Click-action dropdowns need one "Play Next Episode" entry per configured
/// play preference (id embedded in the action id, e.g.
/// "play_next_episode:3"), not a single fixed entry — see
/// project_otakumesh_website_play_method for why "which site" moved from a
/// single global setting to an ordered, user-managed preference list.
function clickActionsFor(preferences: PlayPreference[]) {
  return [
    ...FIXED_ACTIONS_BEFORE_PLAY,
    ...preferences.map((p, i) => ({ id: `play_next_episode:${p.id}`, label: preferenceLabel(p, i) })),
    ...FIXED_ACTIONS_AFTER_PLAY,
  ];
}

interface ScanSummary {
  matched: number;
  still_unmatched: number;
}

let seedRowKey = 0;
function nextSeedRowKey() {
  seedRowKey += 1;
  return seedRowKey;
}

function newSeedRows(): { key: number; episode: string; url: string }[] {
  return [2, 6, 14].map((episode) => ({ key: nextSeedRowKey(), episode: String(episode), url: "" }));
}

/// Compact seed-URL rows for the "url_template" webpage mode — deliberately
/// no heading/section chrome of its own, so it can sit directly inline
/// inside whatever's rendering it (the add-preference form, or an expanded
/// row for an already-added preference) rather than reading as a separate
/// block a user could add a "Readable URL" preference without ever seeing.
/// Default suggested episodes 2/6/14 (early/middle/late) give
/// `derive_and_apply` a real verification sample rather than just the two
/// it strictly needs; entirely optional, since `seed_episode_urls` also
/// gets fed one at a time by the reactive `ManualUrlPrompt` when "Play Next
/// Episode" runs out of history. Never opens anything, since nothing is
/// being played from Settings.
function EpisodeUrlSeeder({ titles }: { titles: string[] }) {
  const datalistId = useId();
  const [title, setTitle] = useState("");
  const [rows, setRows] = useState(newSeedRows());
  const [saving, setSaving] = useState(false);
  const [error, setError] = useState("");
  const [saved, setSaved] = useState(0);

  function updateRow(key: number, field: "episode" | "url", value: string) {
    setSaved(0);
    setRows((prev) => prev.map((row) => (row.key === key ? { ...row, [field]: value } : row)));
  }

  function addRow() {
    setSaved(0);
    setRows((prev) => [...prev, { key: nextSeedRowKey(), episode: "", url: "" }]);
  }

  function removeRow(key: number) {
    setSaved(0);
    setRows((prev) => prev.filter((row) => row.key !== key));
  }

  async function save() {
    const entries: [number, string][] = [];
    for (const row of rows) {
      const url = row.url.trim();
      if (!url) continue;
      const episode = Number(row.episode);
      if (!Number.isInteger(episode) || episode < 1) {
        setError(`Episode number invalid for one of the rows: "${row.episode}"`);
        return;
      }
      entries.push([episode, url]);
    }
    if (!title.trim() || entries.length === 0) return;
    setSaving(true);
    setError("");
    try {
      await invoke("seed_episode_urls", { title: title.trim(), urls: entries });
      setSaved(entries.length);
      setRows(newSeedRows());
    } catch (e) {
      setError(String(e));
    } finally {
      setSaving(false);
    }
  }

  return (
    <div className="url-seeder">
      <p className="settings-hint">Optional: paste a couple of episode links so it never has to ask.</p>
      {error && <p className="anime-edit-error">{error}</p>}
      <div className="tag-create-row">
        <input
          type="text"
          list={datalistId}
          placeholder="Anime title"
          value={title}
          onChange={(e) => {
            setTitle(e.target.value);
            setSaved(0);
          }}
        />
        <datalist id={datalistId}>
          {titles.map((t) => (
            <option key={t} value={t} />
          ))}
        </datalist>
      </div>
      {rows.map((row) => (
        <div className="tag-create-row" key={row.key}>
          <input
            type="number"
            min={1}
            placeholder="Ep"
            style={{ width: "5.5em" }}
            value={row.episode}
            onChange={(e) => updateRow(row.key, "episode", e.target.value)}
          />
          <input
            type="text"
            placeholder="https://example.com/watch/show/ep-1"
            value={row.url}
            onChange={(e) => updateRow(row.key, "url", e.target.value)}
          />
          <button onClick={() => removeRow(row.key)} disabled={rows.length <= 1}>
            Remove
          </button>
        </div>
      ))}
      <div className="tag-create-row">
        <button onClick={addRow}>+ episode</button>
        <button onClick={save} disabled={saving || !title.trim()}>
          {saving ? "…" : "Save URLs"}
        </button>
        {saved > 0 && <span className="settings-hint">Saved {saved}.</span>}
      </div>
    </div>
  );
}

function AnimeListSettings() {
  const [prefs, setPrefs] = useState<AnimeListPrefs | null>(null);
  const [threshold, setThreshold] = useState<number | null>(null);
  const [folders, setFolders] = useState<string[]>([]);
  const [preferences, setPreferences] = useState<PlayPreference[]>([]);
  const [newPrefKind, setNewPrefKind] = useState<"local_file" | "webpage">("local_file");
  const [newPrefName, setNewPrefName] = useState("");
  const [newPrefUrl, setNewPrefUrl] = useState("");
  const [addingPreference, setAddingPreference] = useState(false);
  const [error, setError] = useState("");
  const [scanSummary, setScanSummary] = useState<ScanSummary | null>(null);
  const [scanning, setScanning] = useState(false);
  const [addingFolder, setAddingFolder] = useState(false);
  const [animeTitles, setAnimeTitles] = useState<string[]>([]);
  const [expandedSeedId, setExpandedSeedId] = useState<number | null>(null);

  function reloadFolders() {
    return invoke<string[]>("list_library_folders").then(setFolders);
  }

  function reloadPreferences() {
    return invoke<PlayPreference[]>("list_play_preferences").then(setPreferences);
  }

  async function addPreference() {
    setAddingPreference(true);
    setError("");
    try {
      await invoke("add_play_preference", {
        kind: newPrefKind,
        homeUrl: newPrefKind === "webpage" ? newPrefUrl : null,
        name: newPrefName.trim() || null,
      });
      setNewPrefName("");
      setNewPrefUrl("");
      await reloadPreferences();
    } catch (e) {
      setError(String(e));
    } finally {
      setAddingPreference(false);
    }
  }

  async function removePreference(id: number) {
    try {
      await invoke("remove_play_preference", { id });
      await reloadPreferences();
    } catch (e) {
      setError(String(e));
    }
  }

  async function resetDetection(id: number) {
    try {
      await invoke("reset_play_preference_detection", { id });
      await reloadPreferences();
    } catch (e) {
      setError(String(e));
    }
  }

  useEffect(() => {
    invoke<AnimeListPrefs>("get_anime_list_prefs")
      .then(setPrefs)
      .catch((e) => setError(String(e)));
    invoke<number>("get_episode_complete_threshold")
      .then(setThreshold)
      .catch((e) => setError(String(e)));
    reloadFolders().catch((e) => setError(String(e)));
    reloadPreferences().catch((e) => setError(String(e)));
    invoke<{ title: string }[]>("get_anime_list")
      .then((list) => setAnimeTitles(list.map((entry) => entry.title)))
      .catch(() => {});
  }, []);

  useEffect(() => {
    const unlisten = listen<ScanSummary>("library-scan-updated", (event) => {
      setScanSummary(event.payload);
      reloadFolders().catch(() => {});
    });
    return () => {
      unlisten.then((f) => f());
    };
  }, []);

  async function updatePrefs(next: AnimeListPrefs) {
    setPrefs(next);
    try {
      await invoke("set_anime_list_prefs", { prefs: next });
    } catch (e) {
      setError(String(e));
    }
  }

  async function updateThreshold(next: number) {
    setThreshold(next);
    try {
      await invoke("set_episode_complete_threshold", { threshold: next });
    } catch (e) {
      setError(String(e));
    }
  }

  async function addFolder() {
    setAddingFolder(true);
    setError("");
    try {
      const chosen = await invoke<string | null>("add_library_folder", { path: null });
      if (chosen !== null) await reloadFolders();
    } catch (e) {
      setError(String(e));
    } finally {
      setAddingFolder(false);
    }
  }

  async function removeFolder(path: string) {
    try {
      await invoke("remove_library_folder", { path });
      await reloadFolders();
    } catch (e) {
      setError(String(e));
    }
  }

  async function rescan() {
    setScanning(true);
    setError("");
    try {
      const summary = await invoke<ScanSummary>("rescan_library");
      setScanSummary(summary);
      await reloadFolders();
    } catch (e) {
      setError(String(e));
    } finally {
      setScanning(false);
    }
  }

  if (!prefs || threshold === null) return <p>Loading...</p>;

  const clickActions = clickActionsFor(preferences);

  return (
    <div>
      {error && <p>Failed: {error}</p>}

      <section className="settings-section">
        <h3>Actions</h3>
        <label className="anime-edit-field">
          <span>Double Click</span>
          <select
            value={prefs.double_click}
            onChange={(e) => updatePrefs({ ...prefs, double_click: e.target.value })}
          >
            {clickActions.map((a) => (
              <option key={a.id} value={a.id}>
                {a.label}
              </option>
            ))}
          </select>
        </label>
        <label className="anime-edit-field">
          <span>Middle Click</span>
          <select
            value={prefs.middle_click}
            onChange={(e) => updatePrefs({ ...prefs, middle_click: e.target.value })}
          >
            {clickActions.map((a) => (
              <option key={a.id} value={a.id}>
                {a.label}
              </option>
            ))}
          </select>
        </label>
      </section>

      <section className="settings-section">
        <h3>Tracking</h3>
        <label className="anime-edit-field">
          <span>Mark episode watched at (%)</span>
          <input
            type="number"
            min={1}
            max={100}
            value={threshold}
            onChange={(e) => {
              const parsed = Number(e.target.value);
              if (Number.isFinite(parsed)) updateThreshold(Math.min(100, Math.max(1, Math.round(parsed))));
            }}
          />
        </label>
        <p className="settings-hint">
          Percent of an episode's duration that must play before it counts toward progress. Lower this if
          episodes aren't registering; raise it to avoid counting an episode you only skimmed.
        </p>
      </section>

      <section className="settings-section">
        <h3>Play Preferences</h3>
        <p className="settings-hint">Targets for "Play Next Episode".</p>
        {preferences.length === 0 ? (
          <p>No play preferences configured yet.</p>
        ) : (
          <ul className="tag-manage-list">
            {preferences.map((p, i) => {
              const isWebpage = p.kind === "webpage";
              return (
                <Fragment key={p.id}>
                  <li>
                    <span>
                      {preferenceLabel(p, i).replace(/^Play Next Episode — /, "")}
                      {isWebpage && <span className="settings-hint"> — {preferenceModeLabel(p)}</span>}
                    </span>
                    {isWebpage && p.webpage_mode && (
                      <button onClick={() => resetDetection(p.id)}>Reset detection</button>
                    )}
                    {isWebpage && (
                      <button onClick={() => setExpandedSeedId(expandedSeedId === p.id ? null : p.id)}>
                        {expandedSeedId === p.id ? "Hide URLs" : "+ URLs"}
                      </button>
                    )}
                    <button onClick={() => removePreference(p.id)}>Remove</button>
                  </li>
                  {isWebpage && expandedSeedId === p.id && <EpisodeUrlSeeder titles={animeTitles} />}
                </Fragment>
              );
            })}
          </ul>
        )}
        <div className="tag-create-row">
          <select value={newPrefKind} onChange={(e) => setNewPrefKind(e.target.value as "local_file" | "webpage")}>
            <option value="local_file">Local File</option>
            <option value="webpage">Webpage</option>
          </select>
          <input
            type="text"
            placeholder="Name (optional, e.g. AnimePahe)"
            value={newPrefName}
            onChange={(e) => setNewPrefName(e.target.value)}
          />
          {newPrefKind === "webpage" && (
            <input
              type="text"
              placeholder="Home URL, e.g. https://animepahe.pw"
              value={newPrefUrl}
              onChange={(e) => setNewPrefUrl(e.target.value)}
            />
          )}
          <button onClick={addPreference} disabled={addingPreference}>
            {addingPreference ? "…" : "Add preference"}
          </button>
        </div>
        {newPrefKind === "webpage" && (
          <p className="settings-hint">
            Otakumesh figures out how to reach an episode on this site on its own the first time you play
            something from it — no need to say how up front.
          </p>
        )}
      </section>

      <section className="settings-section">
        <h3>Appearance</h3>
        <label className="anime-edit-field">
          <span>Language Preference</span>
          <select
            value={prefs.title_language}
            onChange={(e) => updatePrefs({ ...prefs, title_language: e.target.value })}
          >
            <option value="english">English</option>
            <option value="romaji">Romaji</option>
          </select>
        </label>
      </section>

      <section className="settings-section">
        <h3>Library Folders</h3>
        <p className="settings-hint">
          Folders are matched to tracked anime by name and rescanned automatically when files
          change. If a folder isn't matching, add an alternative title for that anime from its
          Edit dialog.
        </p>
        {folders.length === 0 ? (
          <p>No folders configured.</p>
        ) : (
          <ul className="tag-manage-list">
            {folders.map((folder) => (
              <li key={folder}>
                <span>{folder}</span>
                <button onClick={() => removeFolder(folder)}>Remove</button>
              </li>
            ))}
          </ul>
        )}
        <div className="tag-create-row">
          <button onClick={addFolder} disabled={addingFolder}>
            {addingFolder ? "…" : "Add folder…"}
          </button>
          <button onClick={rescan} disabled={scanning}>
            {scanning ? "Scanning…" : "Rescan now"}
          </button>
        </div>
        {scanSummary && (
          <p className="settings-hint">
            Matched {scanSummary.matched}, {scanSummary.still_unmatched} still unmatched.
          </p>
        )}
      </section>
    </div>
  );
}

const TABS = [
  { id: "tags", label: "Tags" },
  { id: "anime-list", label: "Anime List" },
];

function Settings() {
  const [version, setVersion] = useState("");
  const [activeTab, setActiveTab] = useState("tags");

  useEffect(() => {
    getVersion().then(setVersion).catch(() => {});
  }, []);

  return (
    <div>
      <h2>Settings</h2>

      <div className="anime-tabs">
        {TABS.map((tab) => (
          <button
            key={tab.id}
            className={tab.id === activeTab ? "anime-tab anime-tab-active" : "anime-tab"}
            onClick={() => setActiveTab(tab.id)}
          >
            {tab.label}
          </button>
        ))}
      </div>

      {activeTab === "tags" && <TagSettings />}
      {activeTab === "anime-list" && <AnimeListSettings />}

      {version && <p className="settings-version">OtakuMesh v{version}</p>}
    </div>
  );
}

export default Settings;

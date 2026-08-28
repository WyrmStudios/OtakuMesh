import { useEffect, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import { getVersion } from "@tauri-apps/api/app";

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

function Settings() {
  const [version, setVersion] = useState("");

  useEffect(() => {
    getVersion().then(setVersion).catch(() => {});
  }, []);

  return (
    <div>
      <h2>Settings</h2>
      <TagSettings />
      {version && <p className="settings-version">OtakuMesh v{version}</p>}
    </div>
  );
}

export default Settings;

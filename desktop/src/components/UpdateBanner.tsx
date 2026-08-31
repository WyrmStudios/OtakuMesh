import { useEffect, useState } from "react";
import { invoke } from "@tauri-apps/api/core";

function UpdateBanner() {
  const [pendingVersion, setPendingVersion] = useState<string | null>(null);
  const [installing, setInstalling] = useState(false);

  useEffect(() => {
    invoke<string | null>("check_for_update")
      .then((v) => {
        if (v) setPendingVersion(v);
      })
      .catch(() => {
        // No network / update server unreachable — stay silent, next launch retries.
      });
  }, []);

  if (!pendingVersion) return null;

  return (
    <div className="update-banner">
      <span>OtakuMesh v{pendingVersion} is available</span>
      <button
        type="button"
        className="update-banner-action"
        disabled={installing}
        onClick={() => {
          setInstalling(true);
          invoke("install_update").catch(() => setInstalling(false));
        }}
      >
        {installing ? "Installing…" : "Update now"}
      </button>
      <button
        type="button"
        className="update-banner-dismiss"
        onClick={() => setPendingVersion(null)}
        aria-label="Dismiss"
      >
        ×
      </button>
    </div>
  );
}

export default UpdateBanner;

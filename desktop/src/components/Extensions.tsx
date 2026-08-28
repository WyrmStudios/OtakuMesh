import { useEffect, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import firefoxLogo from "../assets/icons/firefox.webp";

const STATUS_POLL_MS = 5000;

function Extensions() {
  const [connected, setConnected] = useState(false);
  const [pairingMessage, setPairingMessage] = useState("");

  useEffect(() => {
    let cancelled = false;
    async function poll() {
      const isConnected = await invoke<boolean>("get_connection_status");
      if (!cancelled) setConnected(isConnected);
    }
    poll();
    const interval = setInterval(poll, STATUS_POLL_MS);
    return () => {
      cancelled = true;
      clearInterval(interval);
    };
  }, []);

  async function pairFirefox() {
    await invoke("start_pairing_mode");
    setPairingMessage(
      'Pairing mode active for 60 seconds — click "Connect to desktop app" in the OtakuMesh browser extension popup now.',
    );
    setTimeout(() => setPairingMessage(""), 60000);
  }

  return (
    <div>
      <h2>Extensions</h2>
      <p className="settings-hint">
        Browser extensions detect what you're watching and report it to OtakuMesh. Pair one below to
        get started.
      </p>

      <div className="connections-list">
        <div className="connection-row">
          <div className="connection-icon">
            <img src={firefoxLogo} alt="" />
          </div>
          <div className="connection-name">Firefox</div>
          <span className="connection-website" title="Not published yet — check back soon">
            Extension not published yet
          </span>
          <div className="connection-spacer" />
          {connected && (
            <span className="connection-status connection-status-connected">Connected</span>
          )}
          {connected ? (
            <button onClick={pairFirefox}>Re-pair</button>
          ) : (
            <button onClick={pairFirefox}>Pair</button>
          )}
        </div>
      </div>

      {pairingMessage && <p className="settings-hint">{pairingMessage}</p>}
    </div>
  );
}

export default Extensions;

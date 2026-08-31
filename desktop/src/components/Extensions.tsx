import { useEffect, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import chromeLogo from "../assets/icons/chrome.webp";
import edgeLogo from "../assets/icons/edge.png";
import firefoxLogo from "../assets/icons/firefox.webp";

const STATUS_POLL_MS = 5000;

interface BrowserEntry {
  name: string;
  logo?: string;
  initial?: string;
  note: string;
}

// Every Chromium browser here (Chrome/Edge/Opera/Brave) loads the same MV3
// build (extension/dist/chrome — see CLAUDE.md) and Firefox loads its own
// (extension/dist/firefox), but each still gets its own row: users install
// from whichever storefront belongs to the browser they're actually using
// (Chrome Web Store, Edge Add-ons, Opera Add-ons), except Brave — it has no
// storefront of its own and always installs Chrome Web Store extensions
// directly. No brand-logo asset exists yet for Opera/Brave, so those two
// fall back to a plain initial in the same circle the image logos sit in
// (.connection-icon already styles for exactly this).
const BROWSERS: BrowserEntry[] = [
  { name: "Chrome", logo: chromeLogo, note: "Chrome Web Store" },
  { name: "Edge", logo: edgeLogo, note: "Microsoft Edge Add-ons" },
  { name: "Opera", initial: "O", note: "Opera Add-ons" },
  { name: "Brave", initial: "B", note: "Installs from the Chrome Web Store" },
  { name: "Firefox", logo: firefoxLogo, note: "Firefox Add-ons (AMO)" },
];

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

  async function startPairing() {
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
        Browser extensions detect what you're watching and report it to OtakuMesh. Install one of
        the builds below (from{" "}
        <a href="https://github.com/WyrmStudios/OtakuMesh/releases/latest" target="_blank" rel="noreferrer">
          Releases
        </a>
        ), then pair it — pairing works the same way for every browser, and you can pair more than
        one at once.
      </p>
      <p className="settings-hint">
        {connected ? (
          <span className="connection-status connection-status-connected">
            An extension is connected
          </span>
        ) : (
          <span className="connection-status">No extension connected yet</span>
        )}
      </p>

      <div className="connections-list">
        {BROWSERS.map((browser) => (
          <div className="connection-row" key={browser.name}>
            <div className="connection-icon">
              {browser.logo ? <img src={browser.logo} alt="" /> : browser.initial}
            </div>
            <div className="connection-name">{browser.name}</div>
            <span className="connection-website">{browser.note}</span>
            <div className="connection-spacer" />
            <button onClick={startPairing}>{connected ? "Re-pair" : "Pair"}</button>
          </div>
        ))}
      </div>

      {pairingMessage && <p className="settings-hint">{pairingMessage}</p>}
    </div>
  );
}

export default Extensions;

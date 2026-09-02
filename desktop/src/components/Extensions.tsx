import { useEffect, useState, type MouseEvent } from "react";
import { invoke } from "@tauri-apps/api/core";
import chromeLogo from "../assets/icons/chrome.webp";
import edgeLogo from "../assets/icons/edge.png";
import operaLogo from "../assets/icons/opera.png";
import braveLogo from "../assets/icons/brave.png";
import firefoxLogo from "../assets/icons/firefox.webp";

const STATUS_POLL_MS = 5000;

interface BrowserEntry {
  name: string;
  logo?: string;
  initial?: string;
  note: string;
  storeUrl?: string;
  // Windows' own `HKCU/HKLM\...\App Paths\<exe>` registry convention —
  // passed to the `open_url_in_browser` command so a row's store link opens
  // in the browser that row is actually about, not the OS default. Brave
  // has no storefront of its own (see the note below) but still gets its
  // own exe name so its CHROME_STORE_URL link opens in Brave, not Chrome.
  exe?: string;
}

const CHROME_STORE_URL = "https://chromewebstore.google.com/detail/jbahnoommojkalfpmbncbokenhedjdpd";

// Every Chromium browser here (Chrome/Edge/Opera/Brave) loads the same MV3
// build (extension/dist/chrome — see CLAUDE.md) and Firefox loads its own
// (extension/dist/firefox), but each still gets its own row: users install
// from whichever storefront belongs to the browser they're actually using
// (Chrome Web Store, Edge Add-ons, Opera Add-ons), except Brave — it has no
// storefront of its own and always installs Chrome Web Store extensions
// directly, so it reuses CHROME_STORE_URL. Opera and Firefox are both
// submitted but still awaiting store review, so neither has a storeUrl yet
// — once each goes live, add the same way Chrome/Edge are wired here.
const BROWSERS: BrowserEntry[] = [
  { name: "Chrome", logo: chromeLogo, note: "Chrome Web Store", storeUrl: CHROME_STORE_URL, exe: "chrome.exe" },
  {
    name: "Edge",
    logo: edgeLogo,
    note: "Microsoft Edge Add-ons",
    storeUrl: "https://microsoftedge.microsoft.com/addons/detail/otakumesh/lgggmbjhmleaagagknpegldkaloekckk",
    exe: "msedge.exe",
  },
  { name: "Opera", logo: operaLogo, note: "Opera Add-ons — pending review", exe: "opera.exe" },
  {
    name: "Brave",
    logo: braveLogo,
    note: "Installs from the Chrome Web Store",
    storeUrl: CHROME_STORE_URL,
    exe: "brave.exe",
  },
  { name: "Firefox", logo: firefoxLogo, note: "Firefox Add-ons (AMO) — pending review", exe: "firefox.exe" },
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

  async function openInBrowser(e: MouseEvent<HTMLAnchorElement>, url: string, exe?: string) {
    e.preventDefault();
    if (exe) {
      await invoke("open_url_in_browser", { browser: exe, url });
    } else {
      window.open(url, "_blank", "noreferrer");
    }
  }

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
        Browser extensions detect what you're watching and report it to OtakuMesh. Install from
        your browser's store below (click its name), or for one still pending review, load it
        unpacked from{" "}
        <a href="https://github.com/WyrmStudios/OtakuMesh/releases/latest" target="_blank" rel="noreferrer">
          Releases
        </a>
        . Then pair it — pairing works the same way for every browser, and you can pair more than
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
            <span className="connection-website">
              {browser.storeUrl ? (
                <a
                  href={browser.storeUrl}
                  target="_blank"
                  rel="noreferrer"
                  onClick={(e) => openInBrowser(e, browser.storeUrl!, browser.exe)}
                >
                  {browser.note}
                </a>
              ) : (
                browser.note
              )}
            </span>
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

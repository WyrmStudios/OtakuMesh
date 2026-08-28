import { useEffect, useState, type FormEvent } from "react";
import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import { openUrl } from "@tauri-apps/plugin-opener";
import anilistLogo from "../assets/icons/anilist.webp";
import malLogo from "../assets/icons/mal.png";
import kitsuLogo from "../assets/icons/kitsu.png";

const ANILIST_REDIRECT_URL = "http://localhost:42821/anilist/callback";
const ANILIST_CLIENT_ID = import.meta.env.VITE_ANILIST_CLIENT_ID as string | undefined;

const MAL_REDIRECT_URL = "http://localhost:42821/mal/callback";
const MAL_CLIENT_ID = import.meta.env.VITE_MAL_CLIENT_ID as string | undefined;

interface ConnectionStatus {
  connected: boolean;
  username: string | null;
}

function Connections() {
  const [anilistStatus, setAnilistStatus] = useState<ConnectionStatus>({ connected: false, username: null });
  const [anilistError, setAnilistError] = useState("");
  const [anilistSyncMessage, setAnilistSyncMessage] = useState("");
  const [anilistSyncing, setAnilistSyncing] = useState(false);

  const [malStatus, setMalStatus] = useState<ConnectionStatus>({ connected: false, username: null });
  const [malError, setMalError] = useState("");
  const [malSyncMessage, setMalSyncMessage] = useState("");
  const [malSyncing, setMalSyncing] = useState(false);

  const [kitsuStatus, setKitsuStatus] = useState<ConnectionStatus>({ connected: false, username: null });
  const [kitsuError, setKitsuError] = useState("");
  const [kitsuSyncMessage, setKitsuSyncMessage] = useState("");
  const [kitsuSyncing, setKitsuSyncing] = useState(false);
  const [kitsuConnecting, setKitsuConnecting] = useState(false);
  const [kitsuUsername, setKitsuUsername] = useState("");
  const [kitsuPassword, setKitsuPassword] = useState("");

  function reloadAnilist() {
    return invoke<ConnectionStatus>("get_anilist_connection_status").then(setAnilistStatus);
  }

  function reloadMal() {
    return invoke<ConnectionStatus>("get_mal_connection_status").then(setMalStatus);
  }

  function reloadKitsu() {
    return invoke<ConnectionStatus>("get_kitsu_connection_status").then(setKitsuStatus);
  }

  async function syncAnilist() {
    setAnilistSyncing(true);
    setAnilistError("");
    try {
      const count = await invoke<number>("sync_anilist_list");
      setAnilistSyncMessage(`Synced ${count} entries from AniList.`);
    } catch (e) {
      setAnilistError(String(e));
    } finally {
      setAnilistSyncing(false);
    }
  }

  async function syncMal() {
    setMalSyncing(true);
    setMalError("");
    try {
      const count = await invoke<number>("sync_mal_list");
      setMalSyncMessage(`Synced ${count} entries from MyAnimeList.`);
    } catch (e) {
      setMalError(String(e));
    } finally {
      setMalSyncing(false);
    }
  }

  async function syncKitsu() {
    setKitsuSyncing(true);
    setKitsuError("");
    try {
      const count = await invoke<number>("sync_kitsu_list");
      setKitsuSyncMessage(`Synced ${count} entries from Kitsu.`);
    } catch (e) {
      setKitsuError(String(e));
    } finally {
      setKitsuSyncing(false);
    }
  }

  useEffect(() => {
    reloadAnilist().catch((e) => setAnilistError(String(e)));
    reloadMal().catch((e) => setMalError(String(e)));
    reloadKitsu().catch((e) => setKitsuError(String(e)));
  }, []);

  useEffect(() => {
    const unlisten = listen<{ username: string }>("anilist-connected", (event) => {
      setAnilistStatus({ connected: true, username: event.payload.username });
      syncAnilist();
    });
    return () => {
      unlisten.then((f) => f());
    };
  }, []);

  useEffect(() => {
    const unlisten = listen<{ username: string }>("mal-connected", (event) => {
      setMalStatus({ connected: true, username: event.payload.username });
      syncMal();
    });
    return () => {
      unlisten.then((f) => f());
    };
  }, []);

  async function connectAnilist() {
    if (!ANILIST_CLIENT_ID) return;
    const authorizeUrl = `https://anilist.co/api/v2/oauth/authorize?client_id=${encodeURIComponent(
      ANILIST_CLIENT_ID,
    )}&response_type=token`;
    await openUrl(authorizeUrl);
  }

  async function disconnectAnilist() {
    try {
      await invoke("disconnect_anilist");
      setAnilistStatus({ connected: false, username: null });
      setAnilistSyncMessage("");
    } catch (e) {
      setAnilistError(String(e));
    }
  }

  async function connectMal() {
    if (!MAL_CLIENT_ID) return;
    try {
      const authorizeUrl = await invoke<string>("start_mal_pairing", { clientId: MAL_CLIENT_ID });
      await openUrl(authorizeUrl);
    } catch (e) {
      setMalError(String(e));
    }
  }

  async function disconnectMal() {
    try {
      await invoke("disconnect_mal");
      setMalStatus({ connected: false, username: null });
      setMalSyncMessage("");
    } catch (e) {
      setMalError(String(e));
    }
  }

  async function connectKitsu(e: FormEvent) {
    e.preventDefault();
    if (!kitsuUsername.trim() || !kitsuPassword) return;
    setKitsuConnecting(true);
    setKitsuError("");
    try {
      const status = await invoke<ConnectionStatus>("connect_kitsu", {
        username: kitsuUsername.trim(),
        password: kitsuPassword,
      });
      setKitsuStatus(status);
      setKitsuPassword("");
      await syncKitsu();
    } catch (e) {
      setKitsuError(String(e));
    } finally {
      setKitsuConnecting(false);
    }
  }

  async function disconnectKitsu() {
    try {
      await invoke("disconnect_kitsu");
      setKitsuStatus({ connected: false, username: null });
      setKitsuSyncMessage("");
      setKitsuUsername("");
    } catch (e) {
      setKitsuError(String(e));
    }
  }

  return (
    <div>
      <h2>Sync Websites</h2>

      <div className="connections-list">
        <div className="connection-row">
          <div className="connection-icon">
            <img src={anilistLogo} alt="" />
          </div>
          <div className="connection-name">AniList</div>
          <a
            className="connection-website"
            href="#"
            onClick={(e) => {
              e.preventDefault();
              openUrl("https://anilist.co");
            }}
          >
            anilist.co
          </a>
          <div className="connection-spacer" />
          {anilistStatus.connected && (
            <span className="connection-status connection-status-connected">
              Connected as {anilistStatus.username}
            </span>
          )}
          {anilistStatus.connected ? (
            <>
              <button onClick={syncAnilist} disabled={anilistSyncing}>
                {anilistSyncing ? "Syncing…" : "Sync now"}
              </button>
              <button onClick={disconnectAnilist}>Disconnect</button>
            </>
          ) : (
            <button
              onClick={connectAnilist}
              disabled={!ANILIST_CLIENT_ID}
              title={!ANILIST_CLIENT_ID ? "Not configured for this build" : undefined}
            >
              Connect
            </button>
          )}
        </div>

        <div className="connection-row">
          <div className="connection-icon">
            <img src={malLogo} alt="" />
          </div>
          <div className="connection-name">MyAnimeList</div>
          <a
            className="connection-website"
            href="#"
            onClick={(e) => {
              e.preventDefault();
              openUrl("https://myanimelist.net");
            }}
          >
            myanimelist.net
          </a>
          <div className="connection-spacer" />
          {malStatus.connected && (
            <span className="connection-status connection-status-connected">
              Connected as {malStatus.username}
            </span>
          )}
          {malStatus.connected ? (
            <>
              <button onClick={syncMal} disabled={malSyncing}>
                {malSyncing ? "Syncing…" : "Sync now"}
              </button>
              <button onClick={disconnectMal}>Disconnect</button>
            </>
          ) : (
            <button
              onClick={connectMal}
              disabled={!MAL_CLIENT_ID}
              title={!MAL_CLIENT_ID ? "Not configured for this build" : undefined}
            >
              Connect
            </button>
          )}
        </div>

        <div className="connection-card">
          <div className="connection-row">
            <div className="connection-icon">
              <img src={kitsuLogo} alt="" />
            </div>
            <div className="connection-name">Kitsu</div>
            <a
              className="connection-website"
              href="#"
              onClick={(e) => {
                e.preventDefault();
                openUrl("https://kitsu.io");
              }}
            >
              kitsu.io
            </a>
            <div className="connection-spacer" />
            {kitsuStatus.connected && (
              <span className="connection-status connection-status-connected">
                Connected as {kitsuStatus.username}
              </span>
            )}
            {kitsuStatus.connected && (
              <>
                <button onClick={syncKitsu} disabled={kitsuSyncing}>
                  {kitsuSyncing ? "Syncing…" : "Sync now"}
                </button>
                <button onClick={disconnectKitsu}>Disconnect</button>
              </>
            )}
          </div>
          {!kitsuStatus.connected && (
            <form className="connection-login-row" onSubmit={connectKitsu}>
              <input
                type="text"
                placeholder="Kitsu username or email"
                value={kitsuUsername}
                onChange={(e) => setKitsuUsername(e.target.value)}
                autoComplete="username"
              />
              <input
                type="password"
                placeholder="Password"
                value={kitsuPassword}
                onChange={(e) => setKitsuPassword(e.target.value)}
                autoComplete="current-password"
              />
              <button type="submit" disabled={kitsuConnecting || !kitsuUsername.trim() || !kitsuPassword}>
                {kitsuConnecting ? "Connecting…" : "Connect"}
              </button>
            </form>
          )}
        </div>
      </div>

      {anilistSyncMessage && <p className="settings-hint">{anilistSyncMessage}</p>}
      {malSyncMessage && <p className="settings-hint">{malSyncMessage}</p>}
      {kitsuSyncMessage && <p className="settings-hint">{kitsuSyncMessage}</p>}

      {!ANILIST_CLIENT_ID && (
        <p className="settings-hint">
          This build isn't configured for AniList — set <code>VITE_ANILIST_CLIENT_ID</code> in{" "}
          <code>desktop/.env</code> (see <code>desktop/.env.example</code>) and rebuild. Redirect URL to
          register on the client: <code>{ANILIST_REDIRECT_URL}</code>
        </p>
      )}
      {!MAL_CLIENT_ID && (
        <p className="settings-hint">
          This build isn't configured for MyAnimeList — set <code>VITE_MAL_CLIENT_ID</code> in{" "}
          <code>desktop/.env</code> (see <code>desktop/.env.example</code>) and rebuild. Redirect URL to
          register on the client: <code>{MAL_REDIRECT_URL}</code>
        </p>
      )}
      {anilistError && <p>Failed: {anilistError}</p>}
      {malError && <p>Failed: {malError}</p>}
      {kitsuError && <p>Failed: {kitsuError}</p>}
    </div>
  );
}

export default Connections;

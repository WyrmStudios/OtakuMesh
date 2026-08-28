const statusEl = document.getElementById("status") as HTMLDivElement;
const connectBtn = document.getElementById("connect") as HTMLButtonElement;

function refreshStatus(): void {
  chrome.runtime.sendMessage({ type: "get-status" }, (response: { connected: boolean }) => {
    statusEl.textContent = response?.connected
      ? "Connected to desktop app"
      : "Not connected";
  });
}

connectBtn.addEventListener("click", () => {
  statusEl.textContent = "Pairing…";
  chrome.runtime.sendMessage({ type: "pair" }, (response: { paired: boolean }) => {
    statusEl.textContent = response?.paired
      ? "Paired! Connecting…"
      : "Pairing failed — is the desktop app open and pairing mode active?";
    setTimeout(refreshStatus, 1000);
  });
});

refreshStatus();

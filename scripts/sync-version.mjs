// Propagates the desktop app's canonical version (desktop/src-tauri/tauri.conf.json)
// to every other file that carries its own copy of it, so a single edit before running
// Build&Release.bat keeps the Tauri auto-updater, Cargo.toml, both package.json files,
// both extension manifests, and the README title all in agreement.
//
// Usage: node scripts/sync-version.mjs

import { readFileSync, writeFileSync } from "node:fs";
import { fileURLToPath } from "node:url";
import { dirname, join } from "node:path";

const ROOT = dirname(dirname(fileURLToPath(import.meta.url)));

function readJson(path) {
  return JSON.parse(readFileSync(path, "utf8"));
}

function writeJsonVersion(path, version) {
  const text = readFileSync(path, "utf8");
  const pattern = /"version"\s*:\s*"[^"]*"/;
  if (!pattern.test(text)) {
    console.warn(`  (no "version" field found in ${path}, skipped)`);
    return;
  }
  writeFileSync(path, text.replace(pattern, `"version": "${version}"`));
  console.log(`  synced ${path}`);
}

const tauriConfPath = join(ROOT, "desktop", "src-tauri", "tauri.conf.json");
const version = readJson(tauriConfPath).version;
if (!version) {
  console.error(`ERROR: no "version" field in ${tauriConfPath}`);
  process.exit(1);
}

console.log(`Syncing version ${version} (from desktop/src-tauri/tauri.conf.json)...`);

writeJsonVersion(join(ROOT, "desktop", "package.json"), version);
writeJsonVersion(join(ROOT, "extension", "package.json"), version);
writeJsonVersion(join(ROOT, "extension", "manifest.chrome.json"), version);
writeJsonVersion(join(ROOT, "extension", "manifest.firefox.json"), version);

const cargoPath = join(ROOT, "desktop", "src-tauri", "Cargo.toml");
const cargoText = readFileSync(cargoPath, "utf8");
const cargoPattern = /^version = "[^"]*"/m;
if (!cargoPattern.test(cargoText)) {
  console.warn(`  (no top-level version line found in ${cargoPath}, skipped)`);
} else {
  writeFileSync(cargoPath, cargoText.replace(cargoPattern, `version = "${version}"`));
  console.log(`  synced ${cargoPath}`);
}

const readmePath = join(ROOT, "README.md");
try {
  const readmeText = readFileSync(readmePath, "utf8");
  const readmePattern = /^# OtakuMesh.*$/m;
  if (!readmePattern.test(readmeText)) {
    console.warn(`  (no "# OtakuMesh ..." title line found in ${readmePath}, skipped)`);
  } else {
    writeFileSync(readmePath, readmeText.replace(readmePattern, `# OtakuMesh \`v${version}\``));
    console.log(`  synced ${readmePath}`);
  }
} catch {
  console.warn(`  (${readmePath} not found, skipped)`);
}

console.log("Version sync complete.");

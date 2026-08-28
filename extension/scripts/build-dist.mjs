import { fileURLToPath } from "node:url";
import { dirname, join } from "node:path";
import { mkdirSync, copyFileSync, rmSync } from "node:fs";

const extRoot = join(dirname(fileURLToPath(import.meta.url)), "..");
const compiledFiles = ["background.js", "content.js", "popup.js"];
const sharedFiles = ["popup.html"];
const browsers = ["chrome", "firefox"];

for (const browser of browsers) {
  const outDir = join(extRoot, "dist", browser);
  rmSync(outDir, { recursive: true, force: true });
  mkdirSync(outDir, { recursive: true });

  for (const file of [...compiledFiles, ...sharedFiles]) {
    copyFileSync(join(extRoot, file), join(outDir, file));
  }
  copyFileSync(join(extRoot, `manifest.${browser}.json`), join(outDir, "manifest.json"));
}

console.log(`Built: ${browsers.map((b) => `dist/${b}`).join(", ")}`);

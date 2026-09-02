import { fileURLToPath } from "node:url";
import { dirname, join } from "node:path";
import { mkdirSync, copyFileSync, readdirSync, rmSync, createWriteStream } from "node:fs";
import { ZipArchive } from "archiver";

const extRoot = join(dirname(fileURLToPath(import.meta.url)), "..");
const compiledFiles = ["background.js", "content.js", "popup.js"];
const sharedFiles = ["popup.html"];
const browsers = ["chrome", "firefox"];

// Store-upload zips need forward-slash path separators inside the archive
// regardless of host OS — Windows zip tools (e.g. PowerShell's
// Compress-Archive) can emit backslash separators, which AMO's validator
// rejects outright ("Invalid file name in archive"). archiver always
// writes POSIX-style entry names, so building the zip here sidesteps that
// per-platform footgun entirely.
function zipDir(dir, zipPath) {
  return new Promise((resolve, reject) => {
    const output = createWriteStream(zipPath);
    const archive = new ZipArchive();
    output.on("close", resolve);
    archive.on("error", reject);
    archive.pipe(output);
    archive.directory(dir, false);
    archive.finalize();
  });
}

for (const browser of browsers) {
  const outDir = join(extRoot, "dist", browser);
  rmSync(outDir, { recursive: true, force: true });
  mkdirSync(outDir, { recursive: true });

  for (const file of [...compiledFiles, ...sharedFiles]) {
    copyFileSync(join(extRoot, file), join(outDir, file));
  }
  copyFileSync(join(extRoot, `manifest.${browser}.json`), join(outDir, "manifest.json"));

  const iconsOutDir = join(outDir, "icons");
  mkdirSync(iconsOutDir, { recursive: true });
  for (const icon of readdirSync(join(extRoot, "icons"))) {
    copyFileSync(join(extRoot, "icons", icon), join(iconsOutDir, icon));
  }

  await zipDir(outDir, join(extRoot, "dist", `otakumesh-${browser}.zip`));
}

console.log(`Built: ${browsers.map((b) => `dist/${b}, dist/otakumesh-${b}.zip`).join(", ")}`);

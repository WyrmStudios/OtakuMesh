import { fileURLToPath } from "node:url";
import { dirname, join } from "node:path";
import { createWriteStream } from "node:fs";
import { ZipArchive } from "archiver";

const extRoot = join(dirname(fileURLToPath(import.meta.url)), "..");
const outZip = join(extRoot, "dist", "otakumesh-firefox-source.zip");

const files = [
  "README.md",
  "package.json",
  "pnpm-lock.yaml",
  "tsconfig.json",
  "popup.html",
  "manifest.chrome.json",
  "manifest.firefox.json",
  "scripts/build-dist.mjs",
];
const dirs = ["src", "icons"];

const output = createWriteStream(outZip);
const archive = new ZipArchive();
output.on("close", () => console.log(`Wrote ${outZip}`));
archive.on("error", (err) => {
  throw err;
});
archive.pipe(output);
for (const file of files) archive.file(join(extRoot, file), { name: file });
for (const dir of dirs) archive.directory(join(extRoot, dir), dir);
archive.finalize();

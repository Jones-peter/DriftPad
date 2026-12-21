#!/usr/bin/env node
// Synchronizes semantic version (X.Y.Z) across Rust workspace, Desktop UI, Tauri config, and WinGet manifest.
// Usage: node scripts/bump-version.mjs 1.0.1

import fs from "node:fs";
import path from "node:path";

const nextVersion = process.argv[2]?.trim();
if (!nextVersion || !/^\d+\.\d+\.\d+$/.test(nextVersion)) {
  console.error("Usage: node scripts/bump-version.mjs <X.Y.Z>  (example: 1.0.1)");
  process.exit(1);
}

const root = process.cwd();

function replaceInFile(relPath, replacer) {
  const full = path.join(root, relPath);
  const before = fs.readFileSync(full, "utf8");
  const after = replacer(before);
  if (before === after) {
    console.warn(`No change in ${relPath}`);
    return;
  }
  fs.writeFileSync(full, after, "utf8");
  console.log(`Updated ${relPath} -> ${nextVersion}`);
}

replaceInFile("Cargo.toml", (src) =>
  src.replace(/(^\[workspace\.package\][\s\S]*?^version\s*=\s*")[^"]+(")/m, `$1${nextVersion}$2`),
);

replaceInFile("apps/desktop/package.json", (src) =>
  src.replace(/("version"\s*:\s*")[^"]+(")/, `$1${nextVersion}$2`),
);

replaceInFile("apps/desktop/src-tauri/tauri.conf.json", (src) =>
  src.replace(/("version"\s*:\s*")[^"]+(")/, `$1${nextVersion}$2`),
);

replaceInFile("packaging/winget/Driftpad.Driftpad.yaml", (src) =>
  src
    .replace(/(^PackageVersion:\s*).+$/m, `$1${nextVersion}`)
    .replace(/\/releases\/download\/v[^/]+\/Driftpad_[^_]+_x64-setup\.exe/g, `/releases/download/v${nextVersion}/Driftpad_${nextVersion}_x64-setup.exe`),
);

console.log(`
Next steps to publish stable release v${nextVersion}:
  git add -A
  git commit -m "chore(release): bump version to v${nextVersion}"
  git tag v${nextVersion}
  git push origin main --tags
`);

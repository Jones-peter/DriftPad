// Run: node --test scripts/bump-version.test.mjs
import assert from "node:assert/strict";
import test from "node:test";

import {
  TARGETS,
  formatVersion,
  isStable,
  nextBeta,
  parseVersion,
  toStable,
} from "./bump-version.mjs";

test("parse/format round-trips stable and beta", () => {
  assert.equal(formatVersion(parseVersion("1.0.0")), "1.0.0");
  assert.equal(formatVersion(parseVersion("v1.2.3-beta.4")), "1.2.3-beta.4");
  assert.equal(parseVersion("1.2"), null);
  assert.equal(parseVersion("1.2.3-rc.1"), null);
  assert.equal(parseVersion(""), null);
});

test("beta increments, stable strips", () => {
  assert.equal(nextBeta("1.1.0"), "1.1.0-beta.1");
  assert.equal(nextBeta("1.1.0-beta.1"), "1.1.0-beta.2");
  assert.equal(nextBeta("1.1.0-beta.9"), "1.1.0-beta.10");
  assert.equal(toStable("1.1.0-beta.3"), "1.1.0");
  assert.equal(toStable("1.1.0"), "1.1.0");
  assert.equal(isStable("1.1.0"), true);
  assert.equal(isStable("1.1.0-beta.1"), false);
});

test("every target rewrites and re-reads a beta version", () => {
  const samples = {
    "Cargo.toml":
      '[workspace.package]\nversion = "1.0.0"\nedition = "2024"\n',
    "package.json": '{\n  "name": "driftpad-monorepo",\n  "private": true\n}\n',
    "apps/desktop/package.json":
      '{\n  "name": "@driftpad/desktop",\n  "version": "1.0.0"\n}\n',
    "site/package.json": '{\n  "name": "@driftpad/site",\n  "version": "1.0.0"\n}\n',
    "apps/desktop/src-tauri/tauri.conf.json":
      '{\n  "productName": "Driftpad",\n  "version": "1.0.0"\n}\n',
    "site/src/version.ts": "",
    "packaging/winget/Driftpad.Driftpad.yaml":
      "PackageVersion: 1.0.0\n    InstallerUrl: https://github.com/Jones-peter/DriftPad/releases/download/v1.0.0/Driftpad_1.0.0_x64-setup.exe\n",
  };
  for (const target of TARGETS) {
    const version = target.stableOnly ? "1.1.0" : "1.1.0-beta.2";
    const after = target.write(samples[target.file], version);
    assert.equal(target.read(after), version, target.file);
    if (target.file.endsWith(".json")) JSON.parse(after);
  }
  const winget = TARGETS.find((t) => t.stableOnly);
  assert.match(
    winget.write(samples[winget.file], "1.1.0"),
    /download\/v1\.1\.0\/Driftpad_1\.1\.0_x64-setup\.exe/,
  );
});

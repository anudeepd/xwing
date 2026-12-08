#!/usr/bin/env node
// Read, calculate, and synchronize X-wing release versions.
//
// The Cargo manifest is the source of truth. The lockfile and the scripts
// package metadata carry the same version so an installed toolchain and the
// release job agree on what was built.

import { readFileSync, writeFileSync } from "node:fs";
import { dirname, resolve } from "node:path";
import { fileURLToPath } from "node:url";

const ROOT = resolve(dirname(fileURLToPath(import.meta.url)), "..");
const VERSION_RE = /^(?:0|[1-9][0-9]*)\.(?:0|[1-9][0-9]*)\.(?:0|[1-9][0-9]*)$/;

function sectionValue(contents, section, key) {
  const header = new RegExp(`^\\[${section.replace(/[.*+?^${}()|[\]\\]/g, "\\$&")}\\]\\s*$`, "m").exec(contents);
  if (!header) throw new Error(`Missing TOML section [${section}]`);
  const rest = contents.slice(header.index + header[0].length);
  const next = /^\[/m.exec(rest);
  const body = next ? rest.slice(0, next.index) : rest;
  const match = new RegExp(`^${key}\\s*=\\s*"([^"]+)"\\s*$`, "m").exec(body);
  if (!match) throw new Error(`Missing quoted ${key} in [${section}]`);
  return match[1];
}

function replaceSectionValue(contents, section, key, value) {
  const header = new RegExp(`^\\[${section.replace(/[.*+?^${}()|[\]\\]/g, "\\$&")}\\]\\s*$`, "m").exec(contents);
  if (!header) throw new Error(`Missing TOML section [${section}]`);
  const start = header.index + header[0].length;
  const rest = contents.slice(start);
  const next = /^\[/m.exec(rest);
  const end = start + (next ? next.index : rest.length);
  const body = contents.slice(start, end);
  const pattern = new RegExp(`^(${key}\\s*=\\s*)"[^"]+"\\s*$`, "m");
  if (!pattern.test(body)) throw new Error(`Missing quoted ${key} in [${section}]`);
  const updated = body.replace(pattern, `$1"${value}"`);
  return contents.slice(0, start) + updated + contents.slice(end);
}

function read() {
  const manifest = readFileSync(resolve(ROOT, "Cargo.toml"), "utf8");
  const lock = readFileSync(resolve(ROOT, "Cargo.lock"), "utf8");
  const packageJson = JSON.parse(readFileSync(resolve(ROOT, "scripts/package.json"), "utf8"));
  const packageLock = JSON.parse(
    readFileSync(resolve(ROOT, "scripts/package-lock.json"), "utf8"),
  );
  const name = sectionValue(manifest, "package", "name");
  const version = sectionValue(manifest, "package", "version");
  if (name !== "xwing") throw new Error(`Expected crate 'xwing', got ${JSON.stringify(name)}`);
  if (!VERSION_RE.test(version)) {
    throw new Error(`Expected a stable MAJOR.MINOR.PATCH version, got ${JSON.stringify(version)}`);
  }
  const lockMatch = /^\[\[package\]\]\r?\nname = "xwing"\r?\nversion = "([^"]+)"\s*$/m.exec(lock);
  const lockRoot = packageLock.packages?.[""] ?? {};
  const versions = {
    "Cargo.lock": lockMatch?.[1],
    "scripts/package.json": packageJson.version,
    "scripts/package-lock.json": packageLock.version,
    "scripts/package-lock.json packages root": lockRoot.version,
  };
  const wrongNames = {
    "scripts/package.json": packageJson.name === "xwing-frontend" ? null : packageJson.name,
    "scripts/package-lock.json":
      packageLock.name === "xwing-frontend" ? null : packageLock.name,
    "scripts/package-lock.json packages root":
      lockRoot.name === "xwing-frontend" ? null : lockRoot.name,
  };
  const wrong = Object.fromEntries(Object.entries(wrongNames).filter(([, value]) => value));
  const mismatched = Object.fromEntries(
    Object.entries(versions).filter(([, value]) => value !== version),
  );
  if (Object.keys(wrong).length) throw new Error(`Unexpected package names: ${JSON.stringify(wrong)}`);
  if (Object.keys(mismatched).length) {
    throw new Error(
      `Release versions are not synchronized with ${JSON.stringify(version)}: ${JSON.stringify(mismatched)}`,
    );
  }
  return { version, manifest, lock, packageJson, packageLock };
}

function current() {
  return read().version;
}

function next(bump) {
  const [major, minor, patch] = current().split(".").map(Number);
  if (bump === "major") return `${major + 1}.0.0`;
  if (bump === "minor") return `${major}.${minor + 1}.0`;
  if (bump === "patch") return `${major}.${minor}.${patch + 1}`;
  throw new Error(`Unsupported version bump: ${JSON.stringify(bump)}`);
}

function set(version) {
  if (!VERSION_RE.test(version)) {
    throw new Error(`Expected a stable MAJOR.MINOR.PATCH version, got ${JSON.stringify(version)}`);
  }
  const previous = current();
  const { manifest, lock, packageJson, packageLock } = read();
  const updatedManifest = replaceSectionValue(manifest, "package", "version", version);
  const lockPattern = /^(\[\[package\]\]\r?\nname = "xwing"\r?\nversion = ")[^"]+("\s*$)/m;
  if (!lockPattern.test(lock)) throw new Error("Could not update the xwing version in Cargo.lock");
  const updatedLock = lock.replace(lockPattern, `$1${version}$2`);
  packageJson.version = version;
  packageLock.version = version;
  packageLock.packages ??= {};
  packageLock.packages[""] ??= {};
  packageLock.packages[""].version = version;
  writeFileSync(resolve(ROOT, "Cargo.toml"), updatedManifest);
  writeFileSync(resolve(ROOT, "Cargo.lock"), updatedLock);
  writeFileSync(resolve(ROOT, "scripts/package.json"), `${JSON.stringify(packageJson, null, 2)}\n`);
  writeFileSync(
    resolve(ROOT, "scripts/package-lock.json"),
    `${JSON.stringify(packageLock, null, 2)}\n`,
  );
  if (current() !== version) throw new Error(`Version update failed: ${previous} -> ${version}`);
  console.log(`Synchronized X-wing release version ${previous} -> ${version}`);
}

const [command, ...args] = process.argv.slice(2);
try {
  if (command === "current") {
    console.log(current());
  } else if (command === "next") {
    const index = args.indexOf("--bump");
    console.log(next(index >= 0 ? args[index + 1] : "patch"));
  } else if (command === "set" && args[0]) {
    set(args[0]);
  } else {
    console.error("Usage: release_version.mjs current|next [--bump patch|minor|major]|set VERSION");
    process.exit(2);
  }
} catch (error) {
  console.error(error instanceof Error ? error.message : String(error));
  process.exit(1);
}

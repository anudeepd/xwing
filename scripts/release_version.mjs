#!/usr/bin/env bun
// Read, calculate, and synchronize X-wing release versions.
//
// The Cargo manifest is the source of truth. Cargo.lock and the scripts
// package metadata carry the same version so an installed toolchain and the
// release job agree on what was built. Bun's lockfile does not record
// workspace package versions.

import { existsSync, readFileSync, writeFileSync } from "node:fs";
import { dirname, resolve } from "node:path";

const VERSION_RE = /^(?:0|[1-9][0-9]*)\.(?:0|[1-9][0-9]*)\.(?:0|[1-9][0-9]*)$/;

function findRoot() {
  let dir = process.cwd();
  while (true) {
    if (
      existsSync(resolve(dir, "Cargo.toml")) &&
      existsSync(resolve(dir, "scripts/package.json"))
    ) {
      return dir;
    }
    const parent = dirname(dir);
    if (parent === dir) throw new Error("Could not find the X-wing repository root");
    dir = parent;
  }
}

function sectionValue(contents, section, key) {
  const header = new RegExp(
    `^\\[${section.replace(/[.*+?^${}()|[\]\\]/g, "\\$&")}\\]\\s*$`,
    "m",
  ).exec(contents);
  if (!header) throw new Error(`Missing TOML section [${section}]`);
  const rest = contents.slice(header.index + header[0].length);
  const next = /^\[/m.exec(rest);
  const body = next ? rest.slice(0, next.index) : rest;
  const match = new RegExp(`^${key}\\s*=\\s*"([^"]+)"\\s*$`, "m").exec(body);
  if (!match) throw new Error(`Missing quoted ${key} in [${section}]`);
  return match[1];
}

function replaceSectionValue(contents, section, key, value) {
  const header = new RegExp(
    `^\\[${section.replace(/[.*+?^${}()|[\]\\]/g, "\\$&")}\\]\\s*$`,
    "m",
  ).exec(contents);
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
  const root = findRoot();
  const manifest = readFileSync(resolve(root, "Cargo.toml"), "utf8");
  const lock = readFileSync(resolve(root, "Cargo.lock"), "utf8");
  const packageJson = JSON.parse(readFileSync(resolve(root, "scripts/package.json"), "utf8"));
  const name = sectionValue(manifest, "package", "name");
  const version = sectionValue(manifest, "package", "version");
  if (name !== "xwing") throw new Error(`Expected crate 'xwing', got ${JSON.stringify(name)}`);
  if (!VERSION_RE.test(version)) {
    throw new Error(`Expected a stable MAJOR.MINOR.PATCH version, got ${JSON.stringify(version)}`);
  }
  const lockMatch = /^\[\[package\]\]\r?\nname = "xwing"\r?\nversion = "([^"]+)"\s*$/m.exec(lock);
  const versions = {
    "Cargo.lock": lockMatch?.[1],
    "scripts/package.json": packageJson.version,
  };
  const wrongNames = {
    "scripts/package.json": packageJson.name === "xwing-frontend" ? null : packageJson.name,
  };
  const wrong = Object.fromEntries(Object.entries(wrongNames).filter(([, value]) => value));
  const mismatched = Object.fromEntries(
    Object.entries(versions).filter(([, value]) => value !== version),
  );
  if (Object.keys(wrong).length)
    throw new Error(`Unexpected package names: ${JSON.stringify(wrong)}`);
  if (Object.keys(mismatched).length) {
    throw new Error(
      `Release versions are not synchronized with ${JSON.stringify(version)}: ${JSON.stringify(mismatched)}`,
    );
  }
  return { root, version, manifest, lock, packageJson };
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
  const { root, manifest, lock, packageJson } = read();
  const updatedManifest = replaceSectionValue(manifest, "package", "version", version);
  const lockPattern = /^(\[\[package\]\]\r?\nname = "xwing"\r?\nversion = ")[^"]+("\s*$)/m;
  if (!lockPattern.test(lock)) throw new Error("Could not update the xwing version in Cargo.lock");
  const updatedLock = lock.replace(lockPattern, `$1${version}$2`);
  packageJson.version = version;
  writeFileSync(resolve(root, "Cargo.toml"), updatedManifest);
  writeFileSync(resolve(root, "Cargo.lock"), updatedLock);
  writeFileSync(resolve(root, "scripts/package.json"), `${JSON.stringify(packageJson, null, 2)}\n`);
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

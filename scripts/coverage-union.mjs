// Union line and branch coverage by source location.
//
// cargo-llvm-cov's JSON summary counts the same source region separately in
// every test binary that links it. That double-counts branches when, for
// example, the library test binary and an integration test binary compile the
// same function. This gate unions the counters by source location instead:
// a line is covered when any segment on it ran, and a branch outcome is
// covered when any instantiation took it. The result is the coverage of the
// source, not of the build artifacts.
//
// Usage:
//   bun scripts/coverage-union.mjs coverage-default.json coverage-ldap.json \
//     --root "$PWD" --min-lines 100 --min-branches 100 \
//     --merged target/coverage.json --lcov coverage/rust-lcov.info
//   bun scripts/coverage-union.mjs target/coverage.json --missing

import { readFileSync, writeFileSync, mkdirSync } from "node:fs";
import { dirname, relative, resolve } from "node:path";

const args = process.argv.slice(2);
const inputs = [];
let root = process.cwd();
let minLines = 100;
let minBranches = 100;
let missing = false;
let mergedPath = null;
let lcovPath = null;

for (let index = 0; index < args.length; index += 1) {
  const arg = args[index];
  if (arg === "--root") {
    root = resolve(args[(index += 1)]);
  } else if (arg === "--min-lines") {
    minLines = Number(args[(index += 1)]);
  } else if (arg === "--min-branches") {
    minBranches = Number(args[(index += 1)]);
  } else if (arg === "--missing") {
    missing = true;
  } else if (arg === "--merged") {
    mergedPath = resolve(args[(index += 1)]);
  } else if (arg === "--lcov") {
    lcovPath = resolve(args[(index += 1)]);
  } else if (arg.startsWith("-")) {
    console.error(`unknown option ${arg}`);
    process.exit(2);
  } else {
    inputs.push(resolve(arg));
  }
}

if (inputs.length === 0) {
  console.error("Usage: coverage-union.mjs COVERAGE.json... [options]");
  process.exit(2);
}

const rootPrefix = `${root.replace(/\/+$/, "")}/`;
const files = [];

for (const input of inputs) {
  const data = JSON.parse(readFileSync(input, "utf8")).data[0];
  const totals = data.totals;
  console.log(
    `${input.split("/").pop()}: ` +
      `lines ${totals.lines.percent.toFixed(2)}% ` +
      `branches ${totals.branches.percent.toFixed(2)}% ` +
      `regions ${totals.regions.percent.toFixed(2)}%`,
  );
  for (const file of data.files) {
    if (file.filename.startsWith(rootPrefix)) files.push(file);
  }
}

const merged = new Map();
for (const file of files) {
  let target = merged.get(file.filename);
  if (!target) {
    target = { segments: new Map(), branches: new Map() };
    merged.set(file.filename, target);
  }
  for (const segment of file.segments) {
    const [line, , count, hasCount] = segment;
    if (!hasCount) continue;
    target.segments.set(line, Math.max(target.segments.get(line) ?? 0, count));
  }
  for (const branch of file.branches ?? []) {
    if (branch.length < 6) continue;
    const key = branch.slice(0, 4).join(":");
    const counts = target.branches.get(key) ?? [0, 0];
    counts[0] = Math.max(counts[0], branch[4]);
    counts[1] = Math.max(counts[1], branch[5]);
    target.branches.set(key, counts);
  }
}

const missingLines = [];
const missingBranches = [];
let linesCovered = 0;
let linesTotal = 0;
let branchesCovered = 0;
let branchesTotal = 0;

for (const [name, file] of merged) {
  for (const [line, count] of file.segments) {
    linesTotal += 1;
    if (count > 0) linesCovered += 1;
    else missingLines.push([name, Number(line)]);
  }
  for (const [key, counts] of file.branches) {
    const [line] = key.split(":");
    for (const [outcome, count] of [
      ["true", counts[0]],
      ["false", counts[1]],
    ]) {
      branchesTotal += 1;
      if (count > 0) branchesCovered += 1;
      else missingBranches.push([name, Number(line), outcome]);
    }
  }
}

missingLines.sort((a, b) => a[0].localeCompare(b[0]) || a[1] - b[1]);
missingBranches.sort((a, b) => a[0].localeCompare(b[0]) || a[1] - b[1] || a[2].localeCompare(b[2]));

const linePercent = linesTotal === 0 ? 100 : (100 * linesCovered) / linesTotal;
const branchPercent = branchesTotal === 0 ? 100 : (100 * branchesCovered) / branchesTotal;

if (mergedPath) {
  const data = [...merged].map(([filename, file]) => ({
    filename,
    segments: [...file.segments].map(([line, count]) => [line, 0, count, true]),
    branches: [...file.branches].map(([key, counts]) => {
      const [line, column, endLine, endColumn] = key.split(":").map(Number);
      return [line, column, endLine, endColumn, counts[0], counts[1]];
    }),
  }));
  mkdirSync(dirname(mergedPath), { recursive: true });
  writeFileSync(mergedPath, `${JSON.stringify({ data: [{ files: data }] })}\n`);
}

if (lcovPath) {
  const records = [];
  for (const [name, file] of [...merged].sort(([a], [b]) => a.localeCompare(b))) {
    const lines = [...file.segments].sort(([a], [b]) => Number(a) - Number(b));
    const branches = [...file.branches].sort(([a], [b]) => {
      const left = a.split(":").map(Number);
      const right = b.split(":").map(Number);
      return left[0] - right[0] || left[1] - right[1];
    });
    const branchLines = new Map();
    let branchTotal = 0;
    let branchCovered = 0;
    for (const [key, counts] of branches) {
      const [line] = key.split(":").map(Number);
      const entries = branchLines.get(line) ?? [];
      for (const count of counts) {
        entries.push(count);
        branchTotal += 1;
        if (count > 0) branchCovered += 1;
      }
      branchLines.set(line, entries);
    }
    const lcovLines = [
      "TN:",
      `SF:${relative(root, name)}`,
      ...lines.map(([line, count]) => `DA:${line},${count}`),
      `LF:${lines.length}`,
      `LH:${lines.filter(([, count]) => count > 0).length}`,
      ...[...branchLines]
        .sort(([a], [b]) => a - b)
        .flatMap(([line, counts]) =>
          counts.map((count, index) => `BRDA:${line},0,${index},${count}`),
        ),
      `BRF:${branchTotal}`,
      `BRH:${branchCovered}`,
      "end_of_record",
    ];
    records.push(...lcovLines);
  }
  mkdirSync(dirname(lcovPath), { recursive: true });
  writeFileSync(lcovPath, `${records.filter(Boolean).join("\n")}\n`);
}

if (missing) {
  const sources = new Map();
  const sourceLines = (name) => {
    if (!sources.has(name)) {
      try {
        sources.set(name, readFileSync(name, "utf8").split(/\r?\n/));
      } catch {
        sources.set(name, []);
      }
    }
    return sources.get(name);
  };
  for (const [name, line] of missingLines) {
    const text = sourceLines(name)[line - 1]?.trim() ?? "";
    console.log(`LINE ${name}:${line}: ${text.slice(0, 120)}`);
  }
  for (const [name, line, outcome] of missingBranches) {
    const text = sourceLines(name)[line - 1]?.trim() ?? "";
    console.log(`BRANCH ${outcome} ${name}:${line}: ${text.slice(0, 120)}`);
  }
  process.exit(0);
}

console.log(
  `lines ${linesCovered}/${linesTotal} (${linePercent.toFixed(2)}%) ` +
    `branches ${branchesCovered}/${branchesTotal} (${branchPercent.toFixed(2)}%)`,
);

if (linePercent < minLines || branchPercent < minBranches) {
  console.error("uncovered source:");
  const sources = new Map();
  const sourceLines = (name) => {
    if (!sources.has(name)) {
      try {
        sources.set(name, readFileSync(name, "utf8").split(/\r?\n/));
      } catch {
        sources.set(name, []);
      }
    }
    return sources.get(name);
  };
  for (const [name, line] of missingLines) {
    const text = sourceLines(name)[line - 1]?.trim() ?? "";
    console.error(`LINE ${name}:${line}: ${text.slice(0, 120)}`);
  }
  for (const [name, line, outcome] of missingBranches) {
    const text = sourceLines(name)[line - 1]?.trim() ?? "";
    console.error(`BRANCH ${outcome} ${name}:${line}: ${text.slice(0, 120)}`);
  }
  process.exit(1);
}

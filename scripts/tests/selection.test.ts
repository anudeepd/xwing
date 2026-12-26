import { describe, expect, it } from "vitest";

import {
  nearestSurvivor,
  selectionRange,
  trackSelectionChange,
} from "../../frontend/src/selection";

describe("file selection transitions", () => {
  it("keeps the Shift anchor attached to its file after sorting", () => {
    const sorted = [{ path: "/release.txt" }, { path: "/README.md" }, { path: "/checksums.txt" }];

    expect(selectionRange(sorted, "/release.txt", 1)).toEqual(["/release.txt", "/README.md"]);
  });

  it("falls back to the target when the anchor disappeared", () => {
    const files = [{ path: "/a.txt" }, { path: "/b.txt" }];

    expect(selectionRange(files, "/deleted.txt", 1)).toEqual(["/b.txt"]);
  });

  it("chooses the nearest surviving row after deletion", () => {
    const files = [{ path: "/a.txt" }, { path: "/b.txt" }, { path: "/c.txt" }, { path: "/d.txt" }];

    expect(nearestSurvivor(files, ["/b.txt", "/c.txt"])).toBe("/d.txt");
    expect(nearestSurvivor(files, ["/d.txt"])).toBe("/c.txt");
    expect(
      nearestSurvivor(
        files,
        files.map((file) => file.path),
      ),
    ).toBeNull();
  });

  it("tracks the selection anchor through additions, removals, and clearing", () => {
    expect(trackSelectionChange({}, { first: true, second: true }, null)).toEqual({
      added: "first",
      anchor: "first",
      keys: ["first", "second"],
    });
    expect(trackSelectionChange({ first: true }, {}, "first")).toEqual({
      added: undefined,
      anchor: null,
      keys: [],
    });
    expect(trackSelectionChange({ first: true, second: true }, { first: true }, "first")).toEqual({
      added: undefined,
      anchor: "first",
      keys: ["first"],
    });
    expect(
      trackSelectionChange(
        { first: true, second: true, third: true },
        { second: true, third: true },
        "first",
      ),
    ).toEqual({
      added: undefined,
      anchor: "third",
      keys: ["second", "third"],
    });
    expect(trackSelectionChange({ first: true }, { first: true }, null)).toEqual({
      added: undefined,
      anchor: null,
      keys: ["first"],
    });
  });
});

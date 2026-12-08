#!/usr/bin/env python3
"""Unit tests for scripts/verify_release_wheels.py."""

from __future__ import annotations

import contextlib
import io
import sys
import tempfile
import unittest
import zipfile
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
import verify_release_wheels as verifier  # noqa: E402

STANDARD_TAGS = [
    "manylinux_2_17_x86_64.manylinux2014_x86_64",
    "manylinux_2_17_aarch64.manylinux2014_aarch64",
    "musllinux_1_2_x86_64",
    "macosx_11_0_arm64",
    "macosx_10_12_x86_64",
    "win_amd64",
]


def write_wheel(
    directory: Path,
    *,
    filename: str,
    metadata_name: str = "xwing",
    metadata_version: str = "0.5.0",
    wheel_tags: list[str] | None = None,
) -> Path:
    path = directory / filename
    tags = (
        wheel_tags
        if wheel_tags is not None
        else [f"py3-none-{t}" for t in filename[:-4].split("-")[4].split(".")]
    )
    metadata = f"Metadata-Version: 2.1\nName: {metadata_name}\nVersion: {metadata_version}\n"
    wheel_info = "Wheel-Version: 1.0\nGenerator: maturin\nRoot-Is-Purelib: false\n" + "".join(
        f"Tag: {tag}\n" for tag in tags
    )
    with zipfile.ZipFile(path, "w") as archive:
        archive.writestr(f"xwing-{metadata_version}.dist-info/METADATA", metadata)
        archive.writestr(f"xwing-{metadata_version}.dist-info/WHEEL", wheel_info)
    return path


def run_verifier(dist: Path, version: str = "0.5.0") -> str:
    old_argv = sys.argv
    stdout = io.StringIO()
    sys.argv = ["verify_release_wheels.py", str(dist), version]
    try:
        with contextlib.redirect_stdout(stdout):
            verifier.main()
    finally:
        sys.argv = old_argv
    return stdout.getvalue()


class VerifyReleaseWheelsTests(unittest.TestCase):
    def test_valid_six_wheel_set_passes(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            dist = Path(tmp)
            for tag in STANDARD_TAGS:
                write_wheel(dist, filename=f"xwing-0.5.0-py3-none-{tag}.whl")
            output = run_verifier(dist)
            self.assertIn("Validated exact release wheel set:", output)
            for target in verifier.EXPECTED_TARGETS:
                self.assertIn(target, output)

    def test_wrong_wheel_count_is_rejected(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            dist = Path(tmp)
            for tag in STANDARD_TAGS[:-1]:
                write_wheel(dist, filename=f"xwing-0.5.0-py3-none-{tag}.whl")
            with self.assertRaises(SystemExit) as ctx:
                run_verifier(dist)
            self.assertIn("Expected six release wheels", str(ctx.exception))

    def test_duplicate_target_is_rejected(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            dist = Path(tmp)
            tags = STANDARD_TAGS[:-1] + ["win_amd64"]
            for idx, tag in enumerate(tags):
                # Distinct filenames would still hit duplicate target; reuse macosx_12_0_arm64.
                actual = "macosx_12_0_arm64" if idx == len(tags) - 1 else tag
                write_wheel(dist, filename=f"xwing-0.5.0-py3-none-{actual}.whl")
            with self.assertRaises(SystemExit) as ctx:
                run_verifier(dist)
            self.assertIn("Two wheels target aarch64-apple-darwin", str(ctx.exception))

    def test_wrong_metadata_name_or_version_is_rejected(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            dist = Path(tmp)
            for idx, tag in enumerate(STANDARD_TAGS):
                write_wheel(
                    dist,
                    filename=f"xwing-0.5.0-py3-none-{tag}.whl",
                    metadata_name="wrong-pkg" if idx == 0 else "xwing",
                )
            with self.assertRaises(SystemExit) as ctx:
                run_verifier(dist)
            self.assertIn("Wheel METADATA does not match xwing 0.5.0", str(ctx.exception))

    def test_mismatched_wheel_tags_are_rejected(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            dist = Path(tmp)
            for idx, tag in enumerate(STANDARD_TAGS):
                write_wheel(
                    dist,
                    filename=f"xwing-0.5.0-py3-none-{tag}.whl",
                    wheel_tags=["py3-none-any"] if idx == 0 else None,
                )
            with self.assertRaises(SystemExit) as ctx:
                run_verifier(dist)
            self.assertIn("Filename and WHEEL tags differ", str(ctx.exception))


if __name__ == "__main__":
    unittest.main()

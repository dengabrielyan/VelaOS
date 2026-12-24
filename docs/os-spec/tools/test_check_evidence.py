#!/usr/bin/env python3
"""Unit tests for check_evidence.py (standard library only)."""

from __future__ import annotations

import hashlib
import json
import os
import sys
import tempfile
import time
import unittest
from pathlib import Path

HERE = Path(__file__).resolve().parent
if str(HERE) not in sys.path:
    sys.path.insert(0, str(HERE))

import check_evidence as ce  # noqa: E402


NOW = "2026-12-24T12:00:00Z"
NOW_TS = ce._parse_utc(NOW).timestamp()


class EvidenceFixture:
    def __init__(self, root: Path) -> None:
        self.root = root
        self.manifest = root / "docs/os-spec/manifest.json"
        self.manifest.parent.mkdir(parents=True, exist_ok=True)
        self.report_dir = root / "docs/os-spec/evidence"

    def write(self, rel: str, data: bytes, mtime_offset: float = -3600.0) -> Path:
        path = self.root / rel
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_bytes(data)
        ts = NOW_TS + mtime_offset
        os.utime(path, (ts, ts))
        return path

    def entry(self, **overrides: object) -> dict[str, object]:
        base: dict[str, object] = {
            "id": "test.required",
            "title": "Test evidence",
            "owner": "qa",
            "kind": "host-test-log",
            "scope": "native-host",
            "path": "logs/test.log",
            "required": True,
            "max_age_hours": 24,
            "min_bytes": 1,
            "contains": ["PASS"],
            "forbidden": ["FAIL"],
            "command": "cargo test --manifest-path test/Cargo.toml",
            "observed": {"exit_code": 0, "passed": True},
            "environment": {"mode": "host"},
        }
        base.update(overrides)
        return base

    def write_manifest(
        self, entries: list[dict[str, object]], defaults: dict[str, object] | None = None
    ) -> None:
        payload: dict[str, object] = {"schema": 1, "evidence": entries}
        if defaults is not None:
            payload["defaults"] = defaults
        self.manifest.write_text(
            json.dumps(payload, ensure_ascii=False, indent=2), encoding="utf-8"
        )

    def run(
        self, *extra: str, now: str = NOW
    ) -> tuple[int, dict[str, object] | None, str, str]:
        argv = [
            "--root",
            str(self.root),
            "--manifest",
            str(self.manifest),
            "--report-dir",
            str(self.report_dir),
            "--now",
            now,
            *extra,
        ]
        import contextlib
        import io

        out = io.StringIO()
        err = io.StringIO()
        with contextlib.redirect_stdout(out), contextlib.redirect_stderr(err):
            code = ce.main(argv)
        report = None
        report_json = self.report_dir / "evidence-report.json"
        if report_json.exists():
            report = json.loads(report_json.read_text(encoding="utf-8"))
        return code, report, out.getvalue(), err.getvalue()


class CheckEvidenceTests(unittest.TestCase):
    def setUp(self) -> None:
        self.tmp = tempfile.TemporaryDirectory(prefix="rustos-spec-evidence-")
        self.fx = EvidenceFixture(Path(self.tmp.name))

    def tearDown(self) -> None:
        self.tmp.cleanup()

    def test_fresh_required_evidence_passes_with_hash_and_source_order(self) -> None:
        self.fx.write("src/kernel.rs", b"fn main() {}\n", mtime_offset=-7200)
        log = self.fx.write("logs/test.log", b"running 3 tests\nPASS\n", -1800)
        sha = hashlib.sha256(log.read_bytes()).hexdigest()
        self.fx.write_manifest(
            [
                self.fx.entry(
                    sha256=sha,
                    newer_than=["src/kernel.rs"],
                    equality_extra="ignored",
                )
            ]
        )
        code, report, out, err = self.fx.run()
        self.assertEqual(code, ce.EXIT_OK, err)
        self.assertEqual(report["overall"], "pass")
        self.assertEqual(report["summary"]["passed"], 1)
        self.assertIn("evidence: PASS", out)
        self.assertTrue((self.fx.report_dir / "evidence-report.md").exists())

    def test_missing_required_evidence_fails(self) -> None:
        self.fx.write_manifest([self.fx.entry()])
        code, report, _, _ = self.fx.run()
        self.assertEqual(code, ce.EXIT_FAIL)
        self.assertEqual(report["entries"][0]["result"]["status"], "missing")
        self.assertEqual(report["summary"]["required_failed"], 1)

    def test_optional_failure_only_fails_in_strict_mode(self) -> None:
        self.fx.write_manifest([self.fx.entry(id="test.optional", required=False)])
        code, report, _, _ = self.fx.run()
        self.assertEqual(code, ce.EXIT_OK)
        self.assertEqual(report["summary"]["optional_failed"], 1)
        code, report, _, _ = self.fx.run("--strict")
        self.assertEqual(code, ce.EXIT_FAIL)
        self.assertEqual(report["overall"], "fail")

    def test_stale_by_entry_and_global_cap(self) -> None:
        self.fx.write("logs/test.log", b"PASS\n", mtime_offset=-10 * 3600)
        self.fx.write_manifest([self.fx.entry(max_age_hours=12)])
        code, report, _, _ = self.fx.run()
        self.assertEqual(code, ce.EXIT_OK)
        code, report, _, _ = self.fx.run("--max-age-hours", "4")
        self.assertEqual(code, ce.EXIT_FAIL)
        self.assertIn("stale", report["entries"][0]["reasons"])

    def test_source_newer_than_evidence_fails(self) -> None:
        self.fx.write("logs/test.log", b"PASS\n", mtime_offset=-7200)
        self.fx.write("src/kernel.rs", b"changed\n", mtime_offset=-60)
        self.fx.write_manifest([self.fx.entry(newer_than=["src/kernel.rs"])])
        code, report, _, _ = self.fx.run()
        self.assertEqual(code, ce.EXIT_FAIL)
        self.assertEqual(report["entries"][0]["result"]["status"], "source_newer")

    def test_newer_than_directory_uses_newest_regular_file(self) -> None:
        self.fx.write("logs/test.log", b"PASS\n", mtime_offset=-7200)
        self.fx.write("src/old.rs", b"old\n", mtime_offset=-6000)
        self.fx.write("src/new.rs", b"new\n", mtime_offset=-60)
        self.fx.write_manifest([self.fx.entry(newer_than=["src"])])
        code, report, _, _ = self.fx.run()
        self.assertEqual(code, ce.EXIT_FAIL)
        self.assertEqual(report["entries"][0]["result"]["status"], "source_newer")

    def test_glob_path_selects_newest_matching_file(self) -> None:
        self.fx.write("runs/old/report.json", b"FAIL\n", mtime_offset=-3600)
        self.fx.write("runs/new/report.json", b"PASS\n", mtime_offset=-60)
        self.fx.write_manifest(
            [self.fx.entry(path="runs/*/report.json")]
        )
        code, report, _, _ = self.fx.run()
        self.assertEqual(code, ce.EXIT_OK)
        entry = report["entries"][0]
        self.assertEqual(entry["path"], "runs/new/report.json")
        self.assertEqual(entry["path_pattern"], "runs/*/report.json")
        self.assertEqual(entry["result"]["status"], "pass")

    def test_glob_without_matches_is_missing(self) -> None:
        self.fx.write_manifest([self.fx.entry(path="runs/*/report.json")])
        code, report, _, _ = self.fx.run()
        self.assertEqual(code, ce.EXIT_FAIL)
        self.assertEqual(report["entries"][0]["result"]["status"], "missing")
        self.assertIn("no files match pattern", report["entries"][0]["result"]["message"])

    def test_glob_with_parent_escape_is_config_error(self) -> None:
        self.fx.write_manifest([self.fx.entry(path="../*/report.json")])
        code, _, _, err = self.fx.run()
        self.assertEqual(code, ce.EXIT_CONFIG)
        self.assertIn("escapes repository root", err)

    def test_missing_source_dependency_fails(self) -> None:
        self.fx.write("logs/test.log", b"PASS\n", mtime_offset=-60)
        self.fx.write_manifest([self.fx.entry(newer_than=["src/not-there.rs"])])
        code, report, _, _ = self.fx.run()
        self.assertEqual(code, ce.EXIT_FAIL)
        self.assertIn("source_missing", report["entries"][0]["reasons"])

    def test_hash_mismatch_fails(self) -> None:
        self.fx.write("logs/test.log", b"PASS\n", mtime_offset=-60)
        self.fx.write_manifest([self.fx.entry(sha256="0" * 64)])
        code, report, _, _ = self.fx.run()
        self.assertEqual(code, ce.EXIT_FAIL)
        self.assertEqual(report["entries"][0]["result"]["status"], "hash_mismatch")

    def test_sha256sums_verifies_listed_artifacts(self) -> None:
        art = self.fx.write("dist/art.img", b"artifact bytes\n", mtime_offset=-120)
        digest = hashlib.sha256(art.read_bytes()).hexdigest()
        self.fx.write(
            "dist/SHA256SUMS",
            f"{digest}  art.img\n".encode(),
            mtime_offset=-60,
        )
        self.fx.write_manifest(
            [
                self.fx.entry(
                    id="hash.list",
                    kind="artifact-hash",
                    path="dist/SHA256SUMS",
                    contains=[],
                    forbidden=[],
                    sha256sums=True,
                )
            ]
        )
        code, report, _, err = self.fx.run()
        self.assertEqual(code, ce.EXIT_OK, err)
        self.assertEqual(report["entries"][0]["digest_checks"][0]["status"], "pass")

    def test_sha256sums_detects_mismatch_and_missing_artifact(self) -> None:
        self.fx.write("dist/art.img", b"changed\n", mtime_offset=-120)
        self.fx.write(
            "dist/SHA256SUMS",
            f"{'0' * 64}  art.img\n{'1' * 64}  gone.img\n".encode(),
            mtime_offset=-60,
        )
        self.fx.write_manifest(
            [
                self.fx.entry(
                    id="hash.list",
                    kind="artifact-hash",
                    path="dist/SHA256SUMS",
                    contains=[],
                    forbidden=[],
                    sha256sums=True,
                )
            ]
        )
        code, report, _, _ = self.fx.run()
        self.assertEqual(code, ce.EXIT_FAIL)
        self.assertIn("digest_mismatch", report["entries"][0]["reasons"])
        self.assertIn("digest_file_missing", report["entries"][0]["reasons"])

    def test_sha256sums_rejects_escaping_target_path(self) -> None:
        self.fx.write("dist/SHA256SUMS", f"{'0' * 64}  ../outside.img\n".encode(), mtime_offset=-60)
        self.fx.write_manifest(
            [
                self.fx.entry(
                    id="hash.list",
                    kind="artifact-hash",
                    path="dist/SHA256SUMS",
                    contains=[],
                    forbidden=[],
                    sha256sums=True,
                )
            ]
        )
        code, report, _, _ = self.fx.run()
        self.assertEqual(code, ce.EXIT_FAIL)
        self.assertIn("digest_path_invalid", report["entries"][0]["reasons"])

    def test_sha256sums_flag_requires_artifact_hash_kind(self) -> None:
        self.fx.write("logs/test.log", b"PASS\n", mtime_offset=-60)
        self.fx.write_manifest([self.fx.entry(sha256sums=True)])
        code, _, _, err = self.fx.run()
        self.assertEqual(code, ce.EXIT_CONFIG)
        self.assertIn("only valid for kind=artifact-hash", err)

    def test_manifest_sha256_values_match_artifacts(self) -> None:
        img = self.fx.write("dist/img.bin", b"image\n", mtime_offset=-120)
        digest = hashlib.sha256(img.read_bytes()).hexdigest()
        self.fx.write(
            "dist/manifest.env",
            f"IMAGE_SHA256={digest}\n".encode(),
            mtime_offset=-60,
        )
        self.fx.write_manifest(
            [
                self.fx.entry(
                    id="manifest.env",
                    kind="release-manifest",
                    path="dist/manifest.env",
                    contains=["IMAGE_SHA256="],
                    forbidden=[],
                    sha256_values=[
                        {"key": "IMAGE_SHA256", "path": "dist/img.bin"}
                    ],
                )
            ]
        )
        code, report, _, err = self.fx.run()
        self.assertEqual(code, ce.EXIT_OK, err)
        check = report["entries"][0]["manifest_sha256_checks"][0]
        self.assertEqual(check["status"], "pass")
        self.assertEqual(check["actual_sha256"], digest)

    def test_manifest_sha256_values_detect_mismatch_and_missing_key(self) -> None:
        self.fx.write("dist/img.bin", b"changed\n", mtime_offset=-120)
        self.fx.write(
            "dist/manifest.env",
            f"IMAGE_SHA256={'0' * 64}\n".encode(),
            mtime_offset=-60,
        )
        self.fx.write_manifest(
            [
                self.fx.entry(
                    id="manifest.env",
                    kind="release-manifest",
                    path="dist/manifest.env",
                    contains=[],
                    forbidden=[],
                    sha256_values=[
                        {"key": "IMAGE_SHA256", "path": "dist/img.bin"},
                        {"key": "MISSING_SHA256", "path": "dist/img.bin"},
                    ],
                )
            ]
        )
        code, report, _, _ = self.fx.run()
        self.assertEqual(code, ce.EXIT_FAIL)
        self.assertIn("manifest_hash_mismatch", report["entries"][0]["reasons"])
        self.assertIn("manifest_key_missing", report["entries"][0]["reasons"])

    def test_manifest_sha256_values_validation(self) -> None:
        self.fx.write("dist/img.bin", b"x\n", mtime_offset=-120)
        self.fx.write("dist/manifest.env", b"IMAGE_SHA256=abc\n", mtime_offset=-60)
        self.fx.write_manifest(
            [
                self.fx.entry(
                    id="manifest.env",
                    kind="release-manifest",
                    path="dist/manifest.env",
                    contains=[],
                    forbidden=[],
                    sha256_values=[
                        {"key": "IMAGE_SHA256", "path": "../outside.bin"}
                    ],
                )
            ]
        )
        code, _, _, err = self.fx.run()
        self.assertEqual(code, ce.EXIT_CONFIG)
        self.assertIn("escapes repository root", err)

        self.fx.write_manifest(
            [
                self.fx.entry(
                    id="manifest.env",
                    kind="release-manifest",
                    path="dist/manifest.env",
                    contains=[],
                    forbidden=[],
                    sha256_values=[
                        {"key": "not-valid-key", "path": "dist/img.bin"}
                    ],
                )
            ]
        )
        code, _, _, err = self.fx.run()
        self.assertEqual(code, ce.EXIT_CONFIG)
        self.assertIn("must be an env identifier", err)

    def test_marker_missing_and_forbidden_marker_fail(self) -> None:
        self.fx.write("logs/test.log", b"FAIL\n", mtime_offset=-60)
        self.fx.write_manifest([self.fx.entry()])
        code, report, _, _ = self.fx.run()
        self.assertEqual(code, ce.EXIT_FAIL)
        self.assertIn("marker_missing", report["entries"][0]["reasons"])
        self.assertIn("forbidden_marker", report["entries"][0]["reasons"])

    def test_empty_file_fails_even_if_marker_list_empty(self) -> None:
        self.fx.write("logs/test.log", b"", mtime_offset=-60)
        self.fx.write_manifest([self.fx.entry(contains=[], forbidden=[])])
        code, report, _, _ = self.fx.run()
        self.assertEqual(code, ce.EXIT_FAIL)
        self.assertIn("too_small", report["entries"][0]["reasons"])

    def test_future_mtime_is_rejected(self) -> None:
        self.fx.write("logs/test.log", b"PASS\n", mtime_offset=3600)
        self.fx.write_manifest([self.fx.entry()])
        code, report, _, _ = self.fx.run()
        self.assertEqual(code, ce.EXIT_FAIL)
        self.assertIn("future_mtime", report["entries"][0]["reasons"])

    def test_path_escape_is_config_error(self) -> None:
        self.fx.write_manifest([self.fx.entry(path="../outside.log")])
        code, report, _, err = self.fx.run()
        self.assertEqual(code, ce.EXIT_CONFIG)
        self.assertIsNone(report)
        self.assertIn("escapes repository root", err)

    def test_duplicate_ids_are_config_error(self) -> None:
        self.fx.write("logs/test.log", b"PASS\n", mtime_offset=-60)
        self.fx.write_manifest(
            [self.fx.entry(), self.fx.entry(path="logs/test.log")]
        )
        code, _, _, err = self.fx.run()
        self.assertEqual(code, ce.EXIT_CONFIG)
        self.assertIn("duplicate evidence id", err)

    def test_failed_observation_cannot_be_declared_passing(self) -> None:
        self.fx.write("logs/test.log", b"PASS\n", mtime_offset=-60)
        self.fx.write_manifest(
            [
                self.fx.entry(
                    observed={"exit_code": 1, "passed": True},
                )
            ]
        )
        code, _, _, err = self.fx.run()
        self.assertEqual(code, ce.EXIT_CONFIG)
        self.assertIn("observed must record exit_code=0 and passed=true", err)

    def test_scope_mode_and_environment_are_enforced(self) -> None:
        self.fx.write("logs/test.log", b"PASS\n", mtime_offset=-60)
        self.fx.write_manifest(
            [self.fx.entry(scope="emulator", environment={"mode": "host"})]
        )
        code, _, _, err = self.fx.run()
        self.assertEqual(code, ce.EXIT_CONFIG)
        self.assertIn("does not match scope", err)

        self.fx.write_manifest(
            [
                self.fx.entry(
                    scope="emulator",
                    environment={
                        "mode": "qemu-ovmf",
                        "firmware": "OVMF",
                        "machine": "q35",
                        "disk_policy": "snapshot=on",
                    },
                )
            ]
        )
        code, _, _, err = self.fx.run()
        self.assertEqual(code, ce.EXIT_OK, err)

        self.fx.write_manifest(
            [
                self.fx.entry(
                    scope="physical",
                    environment={"mode": "physical", "firmware": "UEFI"},
                )
            ]
        )
        code, _, _, err = self.fx.run()
        self.assertEqual(code, ce.EXIT_CONFIG)
        self.assertIn("environment.hardware", err)

    def test_invalid_schema_and_bad_max_age(self) -> None:
        self.fx.write_manifest([self.fx.entry()])
        self.fx.manifest.write_text('{"schema": 2, "evidence": []}', encoding="utf-8")
        code, _, _, err = self.fx.run()
        self.assertEqual(code, ce.EXIT_CONFIG)
        self.assertIn("unsupported manifest schema", err)

        self.fx.write_manifest([self.fx.entry()])
        code, _, _, err = self.fx.run("--max-age-hours", "0")
        self.assertEqual(code, ce.EXIT_CONFIG)
        self.assertIn("must be positive", err)

    def test_real_time_default_now_smoke(self) -> None:
        ts = time.time() - 60
        p = self.fx.write("logs/test.log", b"PASS\n")
        os.utime(p, (ts, ts))
        self.fx.write_manifest([self.fx.entry(max_age_hours=1)])
        code, report, _, err = self.fx.run(now=time.strftime("%Y-%m-%dT%H:%M:%SZ", time.gmtime()))
        self.assertEqual(code, ce.EXIT_OK, err)
        self.assertEqual(report["overall"], "pass")


if __name__ == "__main__":
    unittest.main(verbosity=2)

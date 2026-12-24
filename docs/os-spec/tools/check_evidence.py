#!/usr/bin/env python3
"""Check presence, freshness and integrity of RustOS MVP evidence.

The checker is intentionally offline: it never downloads files, never runs
QEMU and never modifies anything outside the report directory.  It validates
the declarations in docs/os-spec/manifest.json against files already present
in the repository or produced by release/QA in the isolated test area.
"""

from __future__ import annotations

import argparse
import datetime as dt
import glob
import hashlib
import json
import re
import sys
from dataclasses import dataclass
from pathlib import Path
from typing import Any


EXIT_OK = 0
EXIT_FAIL = 1
EXIT_CONFIG = 2

SCHEMA_VERSION = 1
SHA256_RE = re.compile(r"^[0-9a-f]{64}$")

ALLOWED_KINDS = {
    "host-test-log",
    "uefi-build",
    "qemu-run",
    "qa-report",
    "release-manifest",
    "artifact-hash",
}
ALLOWED_SCOPES = {"native-host", "emulator", "physical"}
ALLOWED_MODES = {
    "native-host": {"host"},
    "emulator": {"qemu-ovmf", "emulator"},
    "physical": {"physical"},
}

DEFAULTS: dict[str, Any] = {
    "max_age_hours": 72.0,
    "min_bytes": 1,
    "future_skew_seconds": 300,
}


class ManifestError(ValueError):
    """The manifest itself is malformed or unsafe."""


@dataclass
class CheckResult:
    entry_id: str
    required: bool
    status: str
    reasons: list[str]
    message: str

    @property
    def passed(self) -> bool:
        return self.status == "pass"


def _utc_now() -> dt.datetime:
    return dt.datetime.now(dt.timezone.utc)


def _parse_utc(value: str) -> dt.datetime:
    if value.endswith("Z"):
        value = value[:-1] + "+00:00"
    parsed = dt.datetime.fromisoformat(value)
    if parsed.tzinfo is None:
        parsed = parsed.replace(tzinfo=dt.timezone.utc)
    return parsed.astimezone(dt.timezone.utc)


def _iso(value: dt.datetime) -> str:
    return value.astimezone(dt.timezone.utc).replace(microsecond=0).isoformat().replace(
        "+00:00", "Z"
    )


def _resolve_inside(root: Path, rel_path: str) -> Path:
    if not isinstance(rel_path, str) or not rel_path.strip():
        raise ManifestError("path must be a non-empty string")
    if Path(rel_path).is_absolute():
        raise ManifestError(f"absolute path is not allowed: {rel_path!r}")
    root_resolved = root.resolve()
    candidate = (root_resolved / rel_path).resolve()
    try:
        candidate.relative_to(root_resolved)
    except ValueError as exc:
        raise ManifestError(f"path escapes repository root: {rel_path!r}") from exc
    return candidate


def _validate_relative_pattern(rel_path: str) -> None:
    if not isinstance(rel_path, str) or not rel_path.strip():
        raise ManifestError("path must be a non-empty string")
    candidate = Path(rel_path)
    if candidate.is_absolute():
        raise ManifestError(f"absolute path is not allowed: {rel_path!r}")
    if any(part == ".." for part in candidate.parts):
        raise ManifestError(f"path escapes repository root: {rel_path!r}")


def _expand_glob_inside(root: Path, rel_pattern: str) -> list[Path]:
    _validate_relative_pattern(rel_pattern)
    root_resolved = root.resolve()
    matches: list[Path] = []
    seen: set[Path] = set()
    for raw_match in root_resolved.glob(rel_pattern):
        resolved = raw_match.resolve()
        try:
            resolved.relative_to(root_resolved)
        except ValueError as exc:
            raise ManifestError(
                f"glob match escapes repository root: {rel_pattern!r}"
            ) from exc
        if resolved.is_file() and resolved not in seen:
            seen.add(resolved)
            matches.append(resolved)
    return matches


def _latest_mtime(path: Path) -> float | None:
    if not path.exists():
        return None
    if path.is_file():
        return path.stat().st_mtime
    if path.is_dir():
        newest: float | None = None
        for child in path.rglob("*"):
            if "target" in child.parts or not child.is_file():
                continue
            mtime = child.stat().st_mtime
            if newest is None or mtime > newest:
                newest = mtime
        return newest
    return None


def _validate_string_list(value: Any, field: str, entry_id: str) -> list[str]:
    if value is None:
        return []
    if not isinstance(value, list) or not all(
        isinstance(item, str) and item for item in value
    ):
        raise ManifestError(f"{entry_id}: {field} must be a list of non-empty strings")
    return value


def _validate_entry(raw: Any, index: int, root: Path, defaults: dict[str, Any]) -> dict[str, Any]:
    if not isinstance(raw, dict):
        raise ManifestError(f"evidence[{index}] must be an object")
    entry_id = raw.get("id")
    if not isinstance(entry_id, str) or not entry_id.strip():
        raise ManifestError(f"evidence[{index}].id must be a non-empty string")
    title = raw.get("title")
    if not isinstance(title, str) or not title.strip():
        raise ManifestError(f"{entry_id}: title must be a non-empty string")
    owner = raw.get("owner")
    if not isinstance(owner, str) or not owner.strip():
        raise ManifestError(f"{entry_id}: owner must be a non-empty string")
    kind = raw.get("kind")
    if kind not in ALLOWED_KINDS:
        raise ManifestError(
            f"{entry_id}: kind must be one of {sorted(ALLOWED_KINDS)}, got {kind!r}"
        )
    scope = raw.get("scope")
    if scope not in ALLOWED_SCOPES:
        raise ManifestError(
            f"{entry_id}: scope must be one of {sorted(ALLOWED_SCOPES)}, got {scope!r}"
        )
    required = raw.get("required", True)
    if not isinstance(required, bool):
        raise ManifestError(f"{entry_id}: required must be boolean")

    command = raw.get("command")
    if not isinstance(command, str) or not command.strip():
        raise ManifestError(f"{entry_id}: command must be a non-empty string")

    path_rel = raw.get("path")
    if not isinstance(path_rel, str) or not path_rel.strip():
        raise ManifestError(f"{entry_id}: path must be a non-empty string")
    is_glob = glob.has_magic(path_rel)
    if is_glob:
        path_candidates = _expand_glob_inside(root, path_rel)
        path = None
    else:
        path = _resolve_inside(root, path_rel)
        path_candidates = []

    max_age_hours = raw.get("max_age_hours", defaults["max_age_hours"])
    if (
        isinstance(max_age_hours, bool)
        or not isinstance(max_age_hours, (int, float))
        or max_age_hours <= 0
    ):
        raise ManifestError(f"{entry_id}: max_age_hours must be a positive number")

    min_bytes = raw.get("min_bytes", defaults["min_bytes"])
    if isinstance(min_bytes, bool) or not isinstance(min_bytes, int) or min_bytes < 0:
        raise ManifestError(f"{entry_id}: min_bytes must be a non-negative integer")

    future_skew_seconds = raw.get(
        "future_skew_seconds", defaults["future_skew_seconds"]
    )
    if (
        isinstance(future_skew_seconds, bool)
        or not isinstance(future_skew_seconds, (int, float))
        or future_skew_seconds < 0
    ):
        raise ManifestError(
            f"{entry_id}: future_skew_seconds must be a non-negative number"
        )

    contains = _validate_string_list(raw.get("contains"), "contains", entry_id)
    forbidden = _validate_string_list(raw.get("forbidden"), "forbidden", entry_id)
    newer_than_raw = _validate_string_list(
        raw.get("newer_than"), "newer_than", entry_id
    )
    newer_than = [_resolve_inside(root, rel) for rel in newer_than_raw]

    expected_sha256 = raw.get("sha256")
    if expected_sha256 is not None:
        if not isinstance(expected_sha256, str) or not SHA256_RE.fullmatch(
            expected_sha256
        ):
            raise ManifestError(f"{entry_id}: sha256 must be 64 lowercase hex characters")

    verify_sha256sums = raw.get("sha256sums", False)
    if not isinstance(verify_sha256sums, bool):
        raise ManifestError(f"{entry_id}: sha256sums must be boolean")
    if verify_sha256sums and kind != "artifact-hash":
        raise ManifestError(
            f"{entry_id}: sha256sums is only valid for kind=artifact-hash"
        )

    sha256_values_raw = raw.get("sha256_values", [])
    if not isinstance(sha256_values_raw, list):
        raise ManifestError(f"{entry_id}: sha256_values must be a list")
    sha256_values: list[dict[str, Any]] = []
    for index, item in enumerate(sha256_values_raw):
        if not isinstance(item, dict):
            raise ManifestError(
                f"{entry_id}: sha256_values[{index}] must be an object"
            )
        key = item.get("key")
        if not isinstance(key, str) or not re.fullmatch(
            r"[A-Za-z_][A-Za-z0-9_]*", key
        ):
            raise ManifestError(
                f"{entry_id}: sha256_values[{index}].key must be an env identifier"
            )
        target_rel = item.get("path")
        if not isinstance(target_rel, str) or not target_rel.strip():
            raise ManifestError(
                f"{entry_id}: sha256_values[{index}].path must be a non-empty string"
            )
        if glob.has_magic(target_rel):
            raise ManifestError(
                f"{entry_id}: sha256_values[{index}].path must not be a glob"
            )
        sha256_values.append(
            {
                "key": key,
                "path_rel": target_rel,
                "path": _resolve_inside(root, target_rel),
            }
        )

    observed = raw.get("observed")
    if not isinstance(observed, dict):
        raise ManifestError(f"{entry_id}: observed must be an object")
    if observed.get("exit_code") != 0 or observed.get("passed") is not True:
        raise ManifestError(
            f"{entry_id}: observed must record exit_code=0 and passed=true; "
            "failed or partial runs cannot be declared as passing evidence"
        )

    environment = raw.get("environment")
    if not isinstance(environment, dict):
        raise ManifestError(f"{entry_id}: environment must be an object")
    mode = environment.get("mode")
    if mode not in ALLOWED_MODES[scope]:
        raise ManifestError(
            f"{entry_id}: environment.mode={mode!r} does not match scope={scope!r}"
        )
    if scope == "emulator":
        for key in ("firmware", "machine", "disk_policy"):
            if not isinstance(environment.get(key), str) or not environment[key].strip():
                raise ManifestError(
                    f"{entry_id}: emulator evidence requires environment.{key}"
                )
    if scope == "physical":
        for key in ("hardware", "firmware"):
            if not isinstance(environment.get(key), str) or not environment[key].strip():
                raise ManifestError(
                    f"{entry_id}: physical evidence requires environment.{key}"
                )

    notes = raw.get("notes", "")
    if not isinstance(notes, str):
        raise ManifestError(f"{entry_id}: notes must be a string")

    return {
        "id": entry_id,
        "title": title,
        "owner": owner,
        "kind": kind,
        "scope": scope,
        "required": required,
        "path_rel": path_rel,
        "path": path,
        "path_candidates": path_candidates,
        "is_glob": is_glob,
        "root": root.resolve(),
        "command": command,
        "max_age_hours": float(max_age_hours),
        "min_bytes": min_bytes,
        "future_skew_seconds": float(future_skew_seconds),
        "contains": contains,
        "forbidden": forbidden,
        "newer_than": newer_than,
        "newer_than_rel": newer_than_raw,
        "sha256": expected_sha256,
        "verify_sha256sums": verify_sha256sums,
        "sha256_values": sha256_values,
        "observed": observed,
        "environment": environment,
        "notes": notes,
    }


def load_manifest(root: Path, manifest_path: Path) -> tuple[dict[str, Any], list[dict[str, Any]]]:
    try:
        raw = json.loads(manifest_path.read_text(encoding="utf-8"))
    except FileNotFoundError as exc:
        raise ManifestError(f"manifest not found: {manifest_path}") from exc
    except (OSError, UnicodeDecodeError, json.JSONDecodeError) as exc:
        raise ManifestError(f"cannot read manifest {manifest_path}: {exc}") from exc

    if not isinstance(raw, dict):
        raise ManifestError("manifest root must be an object")
    if raw.get("schema") != SCHEMA_VERSION:
        raise ManifestError(
            f"unsupported manifest schema {raw.get('schema')!r}; expected {SCHEMA_VERSION}"
        )
    defaults_raw = raw.get("defaults", {})
    if not isinstance(defaults_raw, dict):
        raise ManifestError("defaults must be an object")
    defaults = dict(DEFAULTS)
    for key, value in defaults_raw.items():
        if key not in DEFAULTS:
            raise ManifestError(f"unknown defaults key: {key}")
        defaults[key] = value
    for key in ("max_age_hours", "future_skew_seconds"):
        value = defaults[key]
        if isinstance(value, bool) or not isinstance(value, (int, float)) or value < 0:
            raise ManifestError(f"defaults.{key} must be a non-negative number")
    if defaults["max_age_hours"] <= 0:
        raise ManifestError("defaults.max_age_hours must be positive")
    if (
        isinstance(defaults["min_bytes"], bool)
        or not isinstance(defaults["min_bytes"], int)
        or defaults["min_bytes"] < 0
    ):
        raise ManifestError("defaults.min_bytes must be a non-negative integer")

    evidence_raw = raw.get("evidence")
    if not isinstance(evidence_raw, list) or not evidence_raw:
        raise ManifestError("evidence must be a non-empty list")
    entries: list[dict[str, Any]] = []
    seen_ids: set[str] = set()
    for index, item in enumerate(evidence_raw):
        entry = _validate_entry(item, index, root, defaults)
        if entry["id"] in seen_ids:
            raise ManifestError(f"duplicate evidence id: {entry['id']}")
        seen_ids.add(entry["id"])
        entries.append(entry)
    return raw, entries


def check_entry(
    entry: dict[str, Any],
    now: dt.datetime,
    max_age_override_hours: float | None,
) -> tuple[CheckResult, dict[str, Any]]:
    reasons: list[str] = []
    messages: list[str] = []
    path: Path | None = None
    selected_rel = entry["path_rel"]
    if entry["is_glob"]:
        candidates: list[tuple[float, str, Path]] = []
        for candidate in entry["path_candidates"]:
            try:
                info = candidate.stat()
            except OSError:
                continue
            if candidate.is_file():
                candidates.append((info.st_mtime, str(candidate), candidate))
        if candidates:
            _, _, path = max(candidates, key=lambda item: (item[0], item[1]))
            selected_rel = str(path.relative_to(entry["root"]))
    else:
        path = entry["path"]

    details: dict[str, Any] = {
        "id": entry["id"],
        "title": entry["title"],
        "owner": entry["owner"],
        "kind": entry["kind"],
        "scope": entry["scope"],
        "required": entry["required"],
        "path": selected_rel,
        "command": entry["command"],
        "environment": entry["environment"],
        "notes": entry["notes"],
        "max_age_hours": entry["max_age_hours"],
        "exists": False,
    }
    if entry["is_glob"]:
        details["path_pattern"] = entry["path_rel"]

    if max_age_override_hours is not None:
        details["max_age_hours"] = min(
            entry["max_age_hours"], max_age_override_hours
        )

    if path is None or not path.exists():
        reasons.append("missing")
        if entry["is_glob"]:
            messages.append(f"no files match pattern: {entry['path_rel']}")
        else:
            messages.append(f"file not found: {entry['path_rel']}")
        result = CheckResult(
            entry["id"], entry["required"], "missing", reasons, "; ".join(messages)
        )
        details["result"] = result.__dict__ | {"passed": result.passed}
        details["reasons"] = reasons
        return result, details

    if not path.is_file():
        reasons.append("not_file")
        messages.append(f"not a regular file: {selected_rel}")
        result = CheckResult(
            entry["id"], entry["required"], "invalid", reasons, "; ".join(messages)
        )
        details["result"] = result.__dict__ | {"passed": result.passed}
        details["reasons"] = reasons
        return result, details

    details["exists"] = True
    stat = path.stat()
    size = stat.st_size
    mtime = dt.datetime.fromtimestamp(stat.st_mtime, tz=dt.timezone.utc)
    age_seconds = (now - mtime).total_seconds()
    details.update(
        {
            "size_bytes": size,
            "mtime_utc": _iso(mtime),
            "age_hours": round(age_seconds / 3600.0, 4),
            "sha256_actual": None,
            "reasons": reasons,
        }
    )

    if size < entry["min_bytes"]:
        reasons.append("too_small")
        messages.append(
            f"size {size} < min_bytes {entry['min_bytes']} (empty evidence is rejected)"
        )

    max_age_seconds = details["max_age_hours"] * 3600.0
    if age_seconds > max_age_seconds:
        reasons.append("stale")
        messages.append(
            f"age {age_seconds / 3600.0:.2f} h exceeds limit "
            f"{details['max_age_hours']:.2f} h"
        )
    if age_seconds < -entry["future_skew_seconds"]:
        reasons.append("future_mtime")
        messages.append(
            f"mtime is {-age_seconds:.0f} s in the future "
            f"(allowed skew {entry['future_skew_seconds']:.0f} s)"
        )

    data: bytes | None = None
    if (
        entry["sha256"] is not None
        or entry["contains"]
        or entry["forbidden"]
        or entry["verify_sha256sums"]
        or entry["sha256_values"]
    ):
        data = path.read_bytes()
    if entry["sha256"] is not None:
        assert data is not None
        digest = hashlib.sha256(data).hexdigest()
        details["sha256_actual"] = digest
        if digest != entry["sha256"]:
            reasons.append("hash_mismatch")
            messages.append(
                f"sha256 mismatch: expected {entry['sha256']}, got {digest}"
            )

    if entry["contains"] or entry["forbidden"]:
        assert data is not None
        text = data.decode("utf-8", errors="replace")
        missing_markers = [marker for marker in entry["contains"] if marker not in text]
        if missing_markers:
            reasons.append("marker_missing")
            messages.append(
                "required marker(s) missing: "
                + ", ".join(repr(marker) for marker in missing_markers)
            )
        found_forbidden = [marker for marker in entry["forbidden"] if marker in text]
        if found_forbidden:
            reasons.append("forbidden_marker")
            messages.append(
                "forbidden marker(s) present: "
                + ", ".join(repr(marker) for marker in found_forbidden)
            )

    if entry["verify_sha256sums"]:
        assert data is not None
        text = data.decode("utf-8", errors="replace")
        digest_checks: list[dict[str, Any]] = []
        digest_errors: list[str] = []
        parsed = 0
        sum_re = re.compile(r"^([0-9a-fA-F]{64})[ \t]+\*?(.+?)\s*$")
        for line_no, raw_line in enumerate(text.splitlines(), 1):
            stripped = raw_line.strip()
            if not stripped or stripped.startswith("#"):
                continue
            match = sum_re.fullmatch(raw_line)
            if match is None:
                reasons.append("digest_parse_error")
                digest_errors.append(f"line {line_no}: invalid SHA256SUMS line")
                continue
            parsed += 1
            expected_hex = match.group(1).lower()
            rel_target = match.group(2)
            target_path = Path(rel_target)
            if (
                target_path.is_absolute()
                or any(part == ".." for part in target_path.parts)
            ):
                reasons.append("digest_path_invalid")
                digest_errors.append(
                    f"line {line_no}: unsafe relative path {rel_target!r}"
                )
                continue
            target = (path.parent / target_path).resolve()
            try:
                target.relative_to(entry["root"])
            except ValueError:
                reasons.append("digest_path_invalid")
                digest_errors.append(
                    f"line {line_no}: path escapes repository root: {rel_target!r}"
                )
                continue
            check_item = {
                "path": str(target.relative_to(entry["root"])),
                "expected_sha256": expected_hex,
                "actual_sha256": None,
                "status": "pass",
            }
            if not target.is_file():
                reasons.append("digest_file_missing")
                check_item["status"] = "missing"
                digest_errors.append(
                    f"line {line_no}: listed artifact not found: {rel_target!r}"
                )
                digest_checks.append(check_item)
                continue
            hasher = hashlib.sha256()
            with target.open("rb") as handle:
                while True:
                    chunk = handle.read(1024 * 1024)
                    if not chunk:
                        break
                    hasher.update(chunk)
            actual_hex = hasher.hexdigest()
            check_item["actual_sha256"] = actual_hex
            if actual_hex != expected_hex:
                reasons.append("digest_mismatch")
                check_item["status"] = "mismatch"
                digest_errors.append(
                    f"line {line_no}: sha256 mismatch for {rel_target!r}"
                )
            digest_checks.append(check_item)
        if parsed == 0 and not digest_errors:
            reasons.append("digest_parse_error")
            digest_errors.append("SHA256SUMS contains no entries")
        details["digest_checks"] = digest_checks
        if digest_errors:
            messages.extend(digest_errors)

    if entry["sha256_values"]:
        assert data is not None
        env_values: dict[str, str] = {}
        for line in data.decode("utf-8", errors="replace").splitlines():
            stripped = line.strip()
            if not stripped or stripped.startswith("#") or "=" not in line:
                continue
            key, value = line.split("=", 1)
            env_values[key.strip()] = value.strip()
        kv_checks: list[dict[str, Any]] = []
        for item in entry["sha256_values"]:
            key = item["key"]
            target = item["path"]
            kv_check = {
                "key": key,
                "path": item["path_rel"],
                "expected_sha256": env_values.get(key),
                "actual_sha256": None,
                "status": "pass",
            }
            if key not in env_values:
                reasons.append("manifest_key_missing")
                kv_check["status"] = "missing_key"
                messages.append(f"manifest key {key!r} is missing")
            elif not target.is_file():
                reasons.append("manifest_hash_file_missing")
                kv_check["status"] = "missing_file"
                messages.append(
                    f"artifact for {key!r} not found: {item['path_rel']!r}"
                )
            else:
                hasher = hashlib.sha256()
                with target.open("rb") as handle:
                    while True:
                        chunk = handle.read(1024 * 1024)
                        if not chunk:
                            break
                        hasher.update(chunk)
                actual_hex = hasher.hexdigest()
                kv_check["actual_sha256"] = actual_hex
                if env_values[key].lower() != actual_hex:
                    reasons.append("manifest_hash_mismatch")
                    kv_check["status"] = "mismatch"
                    messages.append(
                        f"manifest {key} does not match {item['path_rel']!r}"
                    )
            kv_checks.append(kv_check)
        details["manifest_sha256_checks"] = kv_checks

    if entry["newer_than"]:
        stale_sources: list[str] = []
        missing_sources: list[str] = []
        for rel, dependency in zip(entry["newer_than_rel"], entry["newer_than"]):
            dependency_mtime = _latest_mtime(dependency)
            if dependency_mtime is None:
                missing_sources.append(rel)
            elif dependency_mtime > stat.st_mtime + 1e-6:
                stale_sources.append(rel)
        if missing_sources:
            reasons.append("source_missing")
            messages.append(
                "newer_than path(s) missing: " + ", ".join(missing_sources)
            )
        if stale_sources:
            reasons.append("source_newer")
            messages.append(
                "evidence predates source change(s): " + ", ".join(stale_sources)
            )

    if not reasons:
        status = "pass"
        message = "ok"
    else:
        priority = [
            "too_small",
            "stale",
            "future_mtime",
            "hash_mismatch",
            "digest_mismatch",
            "digest_file_missing",
            "digest_parse_error",
            "digest_path_invalid",
            "manifest_hash_mismatch",
            "manifest_hash_file_missing",
            "manifest_key_missing",
            "marker_missing",
            "forbidden_marker",
            "source_missing",
            "source_newer",
        ]
        status = next((name for name in priority if name in reasons), "invalid")
        message = "; ".join(messages)

    result = CheckResult(entry["id"], entry["required"], status, reasons, message)
    details["result"] = result.__dict__ | {"passed": result.passed}
    details["reasons"] = reasons
    details["message"] = message
    return result, details


def _markdown_report(report: dict[str, Any]) -> str:
    summary = report["summary"]
    lines = [
        "# RustOS · проверка свидетельств",
        "",
        f"- Сформировано: `{report['generated_at']}`",
        f"- Манифест: `{report['manifest']}`",
        f"- Режим: `{'strict' if report['strict'] else 'normal'}`",
        f"- Ограничение возраста: `{report['max_age_override_hours']}` ч"
        if report["max_age_override_hours"] is not None
        else "- Ограничение возраста: по записям манифеста",
        f"- Итог: **{report['overall'].upper()}**",
        "",
        "## Сводка",
        "",
        "| Всего | PASS | FAIL | Обязательных FAIL | Необязательных FAIL |",
        "|---:|---:|---:|---:|---:|",
        f"| {summary['total']} | {summary['passed']} | {summary['failed']} | "
        f"{summary['required_failed']} | {summary['optional_failed']} |",
        "",
        "## Записи",
        "",
        "| ID | Обязательно | Область | Вид | Владелец | Статус | Возраст, ч | Файл | Причина |",
        "|---|---|---|---|---|---|---:|---|---|",
    ]
    for item in report["entries"]:
        age = (
            f"{item['age_hours']:.2f}"
            if isinstance(item.get("age_hours"), (int, float))
            else "—"
        )
        status = item["result"]["status"].upper()
        reason = item["result"]["message"]
        reason = "ok" if reason == "ok" else reason.replace("|", "\\|")
        lines.append(
            f"| `{item['id']}` | {'да' if item['required'] else 'нет'} | "
            f"`{item['scope']}` | `{item['kind']}` | `{item['owner']}` | "
            f"**{status}** | {age} | `{item['path']}` | {reason} |"
        )

    lines += [
        "",
        "## Команды воспроизведения",
        "",
    ]
    for item in report["entries"]:
        lines.append(f"- `{item['id']}`: `{item['command']}`")

    lines += [
        "",
        "## Правило интерпретации",
        "",
        "Код 0 означает, что все обязательные (а в strict-режиме — все) "
        "свидетельства существуют, не старше допустимого возраста, не датированы "
        "будущим временем, соответствуют SHA-256 (если задан), содержат нужные "
        "маркеры, не содержат запрещённых маркеров и новее перечисленных "
        "исходников. Это проверка деклараций и артефактов, а не повторный запуск "
        "QEMU; независимую приёмку выполняет QA.",
        "",
    ]
    return "\n".join(lines)


def run_check(
    root: Path,
    manifest_path: Path,
    report_dir: Path,
    *,
    now: dt.datetime,
    strict: bool,
    max_age_override_hours: float | None,
) -> tuple[int, dict[str, Any]]:
    _, entries = load_manifest(root, manifest_path)
    details_list: list[dict[str, Any]] = []
    results: list[CheckResult] = []
    for entry in entries:
        result, details = check_entry(entry, now, max_age_override_hours)
        results.append(result)
        details_list.append(details)

    required_failed = sum(
        1 for result in results if result.required and not result.passed
    )
    optional_failed = sum(
        1 for result in results if not result.required and not result.passed
    )
    passed = sum(1 for result in results if result.passed)
    any_failed = bool(required_failed or (strict and optional_failed))
    overall = "fail" if any_failed else "pass"

    report = {
        "schema": SCHEMA_VERSION,
        "generated_at": _iso(now),
        "manifest": str(manifest_path.relative_to(root.resolve()))
        if manifest_path.resolve().is_relative_to(root.resolve())
        else str(manifest_path),
        "strict": strict,
        "max_age_override_hours": max_age_override_hours,
        "overall": overall,
        "summary": {
            "total": len(results),
            "passed": passed,
            "failed": len(results) - passed,
            "required_failed": required_failed,
            "optional_failed": optional_failed,
        },
        "entries": details_list,
    }

    report_dir.mkdir(parents=True, exist_ok=True)
    json_path = report_dir / "evidence-report.json"
    md_path = report_dir / "evidence-report.md"
    json_path.write_text(
        json.dumps(report, ensure_ascii=False, indent=2) + "\n", encoding="utf-8"
    )
    md_path.write_text(_markdown_report(report), encoding="utf-8")
    return (EXIT_FAIL if any_failed else EXIT_OK), report


def build_parser() -> argparse.ArgumentParser:
    parser = argparse.ArgumentParser(
        description="Validate presence/freshness/integrity of RustOS evidence."
    )
    parser.add_argument(
        "--root",
        default=".",
        help="repository root (default: current directory)",
    )
    parser.add_argument(
        "--manifest",
        default="docs/os-spec/manifest.json",
        help="manifest path, absolute or relative to --root",
    )
    parser.add_argument(
        "--report-dir",
        default="docs/os-spec/evidence",
        help="directory for evidence-report.json/.md, relative to --root",
    )
    parser.add_argument(
        "--max-age-hours",
        type=float,
        default=None,
        help="optional global age cap; effective limit is min(entry, cap)",
    )
    parser.add_argument(
        "--strict",
        action="store_true",
        help="treat failed optional evidence as failure too",
    )
    parser.add_argument(
        "--now",
        default=None,
        help="ISO-8601 UTC time override (for tests only)",
    )
    parser.add_argument(
        "--quiet",
        action="store_true",
        help="print only the one-line summary",
    )
    return parser


def main(argv: list[str] | None = None) -> int:
    parser = build_parser()
    args = parser.parse_args(argv)
    try:
        root = Path(args.root).resolve()
        if not root.is_dir():
            raise ManifestError(f"root is not a directory: {root}")
        manifest_path = Path(args.manifest)
        if not manifest_path.is_absolute():
            manifest_path = (root / manifest_path).resolve()
        report_dir = Path(args.report_dir)
        if not report_dir.is_absolute():
            report_dir = (root / report_dir).resolve()
        if args.max_age_hours is not None and args.max_age_hours <= 0:
            raise ManifestError("--max-age-hours must be positive")
        now = _parse_utc(args.now) if args.now else _utc_now()
        code, report = run_check(
            root,
            manifest_path,
            report_dir,
            now=now,
            strict=args.strict,
            max_age_override_hours=args.max_age_hours,
        )
    except (ManifestError, ValueError) as exc:
        print(f"CONFIG ERROR: {exc}", file=sys.stderr)
        return EXIT_CONFIG

    summary = report["summary"]
    line = (
        f"evidence: {report['overall'].upper()} "
        f"total={summary['total']} passed={summary['passed']} "
        f"required_failed={summary['required_failed']} "
        f"optional_failed={summary['optional_failed']}"
    )
    print(line)
    if not args.quiet:
        for item in report["entries"]:
            result = item["result"]
            if result["status"] != "pass":
                req = "required" if item["required"] else "optional"
                print(
                    f"  {result['status'].upper()} {item['id']} ({req}): "
                    f"{result['message']}"
                )
        print(
            "report:",
            str((report_dir / "evidence-report.md").relative_to(root))
            if (report_dir / "evidence-report.md").is_relative_to(root)
            else str(report_dir / "evidence-report.md"),
        )
    return code


if __name__ == "__main__":
    raise SystemExit(main())

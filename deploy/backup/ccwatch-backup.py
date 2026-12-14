#!/usr/bin/env python3
"""ccwatch 허브 SQLite WAL 온라인 백업 및 검증 도구입니다.

Python 3 표준 라이브러리와 PATH의 `zstd` 실행 파일만 사용합니다.
실행 중인 허브의 쓰기를 오래 막지 않으면서 일관된 스냅샷을 만들고,
무결성 검사(`PRAGMA integrity_check`), 압축, 매니페스트, SHA256SUMS,
보관 주기 정리를 수행합니다.
"""

from __future__ import annotations

import argparse
import datetime
import hashlib
import hmac
import json
import os
import re
import shutil
import socket
import sqlite3
import subprocess
import sys
import tempfile
import time
import urllib.parse
from pathlib import Path
from typing import Any

TOOL_NAME = "ccwatch-backup.py"
TOOL_VERSION = "1.0.0"

DEFAULT_DB = "/var/lib/ccwatch/hub.db"
DEFAULT_CONFIG = "/etc/ccwatch/hub.toml"
DEFAULT_OUT = "/var/lib/ccwatch/snapshots"
DEFAULT_KEEP = 7
DEFAULT_ZSTD_LEVEL = 10

SNAPSHOT_NAME_RE = re.compile(r"^\d{8}-\d{6}Z$")
SHA256_LINE_RE = re.compile(r"^([0-9a-fA-F]{64})  (.+)$")
STALE_TMP_AGE_SECS = 86400  # 1일
BACKUP_PAGES_PER_STEP = 256
BACKUP_SLEEP_SECS = 0.05
SQLITE_TIMEOUT_SECS = 30.0
STAT_TABLES = ("hosts", "sessions", "events")


class BackupError(Exception):
    """백업 또는 검증 실패를 나타내는 예외입니다."""


def log_info(message: str) -> None:
    """journald로 수집되는 표준 출력에 간결한 로그를 남깁니다."""
    ts = datetime.datetime.now(datetime.timezone.utc).strftime("%Y-%m-%dT%H:%M:%SZ")
    print(f"{ts} [INFO] {message}", flush=True)


def log_warn(message: str) -> None:
    """경고 메시지를 표준 오류로 남깁니다."""
    ts = datetime.datetime.now(datetime.timezone.utc).strftime("%Y-%m-%dT%H:%M:%SZ")
    print(f"{ts} [WARN] {message}", file=sys.stderr, flush=True)


def log_error(message: str) -> None:
    """오류 메시지를 표준 오류로 남깁니다."""
    ts = datetime.datetime.now(datetime.timezone.utc).strftime("%Y-%m-%dT%H:%M:%SZ")
    print(f"{ts} [ERROR] {message}", file=sys.stderr, flush=True)


def require_zstd() -> str:
    """PATH에서 zstd 실행 파일을 찾습니다."""
    zstd_bin = shutil.which("zstd")
    if not zstd_bin:
        raise BackupError(
            "zstd 실행 파일을 PATH에서 찾을 수 없습니다. zstd 패키지를 설치해 주십시오."
        )
    return zstd_bin


def sha256_file(path: Path) -> str:
    """파일의 SHA-256 해시(소문자 16진수)를 계산합니다."""
    digest = hashlib.sha256()
    with path.open("rb") as fh:
        while True:
            chunk = fh.read(1024 * 1024)
            if not chunk:
                break
            digest.update(chunk)
    return digest.hexdigest()


def build_ro_uri(db_path: Path) -> str:
    """SQLite 읽기 전용 URI(file:...?mode=ro)를 만듭니다."""
    encoded = urllib.parse.quote(str(db_path.resolve()), safe="/")
    return f"file:{encoded}?mode=ro"


def build_immutable_ro_uri(db_path: Path) -> str:
    """잠금과 -wal/-shm 생성을 막는 SQLite 불변 읽기 전용 URI를 만듭니다."""
    encoded = urllib.parse.quote(str(db_path.resolve()), safe="/")
    return f"file:{encoded}?mode=ro&immutable=1"


def _sqlite_sidecar_paths(db_path: Path) -> tuple[Path, Path]:
    """SQLite WAL 부속 파일(<db>-wal, <db>-shm) 경로를 반환합니다."""
    return (
        db_path.with_name(f"{db_path.name}-wal"),
        db_path.with_name(f"{db_path.name}-shm"),
    )


def cleanup_sqlite_sidecars(db_path: Path, *, warn_if_found: bool = False) -> None:
    """<db>-wal, <db>-shm 형제 파일만 정확히 제거하고 남아 있지 않음을 확인합니다."""
    for sidecar in _sqlite_sidecar_paths(db_path):
        if sidecar.exists() or sidecar.is_symlink():
            if warn_if_found:
                log_warn(f"예상치 못한 SQLite 부속 파일을 제거합니다: {sidecar.name}")
            sidecar.unlink()
        if sidecar.exists() or sidecar.is_symlink():
            raise BackupError(f"SQLite 부속 파일이 남아 있습니다: {sidecar}")


def normalize_journal_mode_delete(db_path: Path) -> None:
    """복사된 DB의 저널 모드를 DELETE로 전환해 자체 완결된 단일 파일로 만듭니다."""
    conn: sqlite3.Connection | None = None
    try:
        conn = sqlite3.connect(str(db_path), timeout=SQLITE_TIMEOUT_SECS)
        row = conn.execute("PRAGMA journal_mode=DELETE").fetchone()
        mode = str(row[0]).lower() if row and row[0] is not None else ""
        if mode != "delete":
            raise BackupError(
                f"복사된 DB의 journal_mode를 DELETE로 전환하지 못했습니다: {mode or '빈 응답'}"
            )
    except sqlite3.Error as err:
        raise BackupError(f"복사된 DB의 journal_mode=DELETE 전환에 실패했습니다: {err}") from err
    finally:
        if conn is not None:
            conn.close()
        for sidecar in _sqlite_sidecar_paths(db_path):
            try:
                if sidecar.exists() or sidecar.is_symlink():
                    sidecar.unlink()
            except OSError:
                pass
    cleanup_sqlite_sidecars(db_path)


def _copy_sqlite_once(src: sqlite3.Connection, dst_path: Path) -> None:
    """열린 원본 SQLite 연결에서 대상 파일로 온라인 백업을 수행합니다."""
    if dst_path.exists():
        dst_path.unlink()
    cleanup_sqlite_sidecars(dst_path)
    dst = sqlite3.connect(str(dst_path), timeout=SQLITE_TIMEOUT_SECS)
    try:
        # 페이지 단위로 나누어 짧은 대기(sleep)를 두어 라이브 허브 쓰기 차단을 최소화합니다.
        src.backup(dst, pages=BACKUP_PAGES_PER_STEP, sleep=BACKUP_SLEEP_SECS)
        dst.commit()
    finally:
        dst.close()


def backup_sqlite_db(src_path: Path, dst_path: Path) -> str:
    """SQLite 온라인 백업을 수행합니다.

    먼저 `file:...?mode=ro` URI로 열기를 시도합니다.
    WAL 모드 DB에서 `-shm` 파일 생성·갱신이 필요해 읽기 전용 열기가 실패하는 경우,
    일반 모드로 연 뒤 `PRAGMA query_only = ON`을 설정하여 읽기 전용 의도를 유지한 채
    백업을 재시도합니다.
    """
    if not src_path.is_file():
        raise BackupError(f"원본 DB 파일을 찾을 수 없습니다: {src_path}")

    backup_mode: str
    ro_uri = build_ro_uri(src_path)
    try:
        src = sqlite3.connect(ro_uri, uri=True, timeout=SQLITE_TIMEOUT_SECS)
        try:
            _copy_sqlite_once(src, dst_path)
            backup_mode = "ro"
        finally:
            src.close()
    except sqlite3.OperationalError as ro_err:
        log_warn(
            f"mode=ro 열기 또는 백업에 실패하여 query_only 폴백으로 재시도합니다: {ro_err}"
        )
        # 부분 복사본과 부속 파일이 남았다면 정리합니다.
        if dst_path.exists():
            dst_path.unlink()
        cleanup_sqlite_sidecars(dst_path)

        try:
            src = sqlite3.connect(str(src_path), timeout=SQLITE_TIMEOUT_SECS)
            try:
                src.execute("PRAGMA query_only = ON")
                _copy_sqlite_once(src, dst_path)
                backup_mode = "rw-query-only-fallback"
            finally:
                src.close()
        except sqlite3.Error as fb_err:
            raise BackupError(
                f"SQLite 백업에 실패했습니다 (mode=ro 오류: {ro_err}; 폴백 오류: {fb_err})"
            ) from fb_err
    except sqlite3.Error as err:
        raise BackupError(f"SQLite 백업에 실패했습니다: {err}") from err

    # Connection.backup() 복사본은 원본의 WAL 헤더를 상속할 수 있으므로
    # DELETE 저널 모드로 전환해 자체 완결된 단일 파일로 고정합니다.
    normalize_journal_mode_delete(dst_path)
    cleanup_sqlite_sidecars(dst_path)
    return backup_mode


def check_integrity_and_collect_stats(db_path: Path) -> dict[str, Any]:
    """복사된 DB의 무결성을 검사하고 통계 정보를 수집합니다."""
    uri = build_immutable_ro_uri(db_path)
    conn: sqlite3.Connection | None = None
    try:
        conn = sqlite3.connect(uri, uri=True, timeout=SQLITE_TIMEOUT_SECS)
        conn.execute("PRAGMA query_only = ON")

        rows = conn.execute("PRAGMA integrity_check").fetchall()
        if rows != [("ok",)]:
            detail = "; ".join(str(r[0]) for r in rows[:5]) if rows else "빈 응답"
            raise BackupError(f"PRAGMA integrity_check 실패: {detail}")

        page_count_row = conn.execute("PRAGMA page_count").fetchone()
        page_size_row = conn.execute("PRAGMA page_size").fetchone()
        page_count = int(page_count_row[0]) if page_count_row else 0
        page_size = int(page_size_row[0]) if page_size_row else 0
        db_bytes = page_count * page_size

        existing_tables = {
            row[0]
            for row in conn.execute(
                "SELECT name FROM sqlite_master WHERE type='table'"
            ).fetchall()
        }

        row_counts: dict[str, int] = {}
        for table in STAT_TABLES:
            if table in existing_tables:
                try:
                    cnt_row = conn.execute(f'SELECT COUNT(*) FROM "{table}"').fetchone()
                    row_counts[table] = int(cnt_row[0]) if cnt_row else 0
                except sqlite3.Error as err:
                    log_warn(f"테이블 {table} 행 수 조회를 건너뜁니다: {err}")

        latest_event_column: str | None = None
        latest_event_at: Any = None
        if "events" in existing_tables:
            try:
                cols = {
                    row[1]
                    for row in conn.execute("PRAGMA table_info(events)").fetchall()
                }
                for candidate in ("received_at", "ts"):
                    if candidate in cols:
                        max_row = conn.execute(
                            f'SELECT MAX("{candidate}") FROM "events"'
                        ).fetchone()
                        latest_event_column = candidate
                        latest_event_at = max_row[0] if max_row else None
                        break
            except sqlite3.Error as err:
                log_warn(f"events 최신 시각 조회를 건너뜁니다: {err}")

        result = {
            "page_count": page_count,
            "page_size": page_size,
            "db_bytes": db_bytes,
            "row_counts": row_counts,
            "latest_event_column": latest_event_column,
            "latest_event_at": latest_event_at,
        }
    except sqlite3.Error as err:
        raise BackupError(f"DB 무결성 검사 중 오류가 발생했습니다: {err}") from err
    finally:
        if conn is not None:
            conn.close()
        for sidecar in _sqlite_sidecar_paths(db_path):
            try:
                if sidecar.exists() or sidecar.is_symlink():
                    sidecar.unlink()
            except OSError:
                pass
    cleanup_sqlite_sidecars(db_path)
    return result


def compress_db(zstd_bin: str, db_path: Path, level: int) -> Path:
    """복사된 DB를 zstd로 압축하고 원본 비압축 파일을 제거합니다."""
    cleanup_sqlite_sidecars(db_path, warn_if_found=True)
    cmd = [zstd_bin, "-q", f"-{level}", "--rm", str(db_path)]
    proc = subprocess.run(cmd, capture_output=True, text=True, check=False)
    if proc.returncode != 0:
        stderr = proc.stderr.strip() or "상세 메시지 없음"
        raise BackupError(f"zstd 압축에 실패했습니다 (종료 코드 {proc.returncode}): {stderr}")

    zst_path = Path(f"{db_path}.zst")
    if not zst_path.is_file():
        raise BackupError(f"압축 결과 파일을 찾을 수 없습니다: {zst_path}")
    os.chmod(zst_path, 0o600)
    return zst_path


def allocate_snapshot_timestamp(out_dir: Path) -> tuple[datetime.datetime, str, Path]:
    """충돌하지 않는 UTC 스냅샷 시각과 디렉터리 이름을 확보합니다."""
    for _ in range(5):
        now = datetime.datetime.now(datetime.timezone.utc).replace(microsecond=0)
        name = now.strftime("%Y%m%d-%H%M%SZ")
        target = out_dir / name
        if not target.exists():
            return now, name, target
        time.sleep(1.0)
    raise BackupError(f"동일 시각 스냅샷 디렉터리가 이미 존재합니다: {out_dir}")


def update_latest_symlink(out_dir: Path, snapshot_name: str) -> None:
    """<out>/latest 심볼릭 링크를 원자적으로 교체합니다."""
    tmp_link = out_dir / f".tmp-latest-{os.getpid()}-{int(time.time() * 1000)}"
    latest_link = out_dir / "latest"
    try:
        os.symlink(snapshot_name, tmp_link)
        os.replace(tmp_link, latest_link)
    except OSError as err:
        if tmp_link.is_symlink() or tmp_link.exists():
            tmp_link.unlink(missing_ok=True)
        raise BackupError(f"latest 심볼릭 링크 갱신에 실패했습니다: {err}") from err


def plan_retention(out_dir: Path, keep: int) -> tuple[list[Path], list[Path]]:
    """보관 개수를 초과한 오래된 스냅샷과 1일 지난 .tmp-* 항목 목록을 계산합니다."""
    if not out_dir.is_dir():
        return [], []

    now_ts = time.time()
    snapshots: list[Path] = []
    stale_tmps: list[Path] = []

    for entry in out_dir.iterdir():
        name = entry.name
        if name.startswith(".tmp-"):
            try:
                st = entry.lstat()
            except OSError:
                continue
            if now_ts - st.st_mtime > STALE_TMP_AGE_SECS:
                stale_tmps.append(entry)
            continue

        if SNAPSHOT_NAME_RE.match(name) and entry.is_dir() and not entry.is_symlink():
            snapshots.append(entry)

    snapshots.sort(key=lambda p: p.name)
    to_delete = snapshots[:-keep] if len(snapshots) > keep else []
    stale_tmps.sort(key=lambda p: p.name)
    return to_delete, stale_tmps


def apply_retention(out_dir: Path, keep: int) -> tuple[int, int]:
    """오래된 스냅샷과 만료된 .tmp-* 항목을 삭제합니다."""
    to_delete, stale_tmps = plan_retention(out_dir, keep)
    removed_snaps = 0
    removed_tmps = 0

    for snap in to_delete:
        # 패턴과 디렉터리 여부를 삭제 직전에 다시 확인합니다.
        if not SNAPSHOT_NAME_RE.match(snap.name) or snap.is_symlink() or not snap.is_dir():
            continue
        shutil.rmtree(snap)
        log_info(f"보관 기한 초과 스냅샷을 삭제했습니다: {snap.name}")
        removed_snaps += 1

    for tmp_entry in stale_tmps:
        if not tmp_entry.name.startswith(".tmp-"):
            continue
        if tmp_entry.is_symlink() or tmp_entry.is_file():
            tmp_entry.unlink(missing_ok=True)
        elif tmp_entry.is_dir():
            shutil.rmtree(tmp_entry)
        log_info(f"1일 지난 임시 항목을 정리했습니다: {tmp_entry.name}")
        removed_tmps += 1

    return removed_snaps, removed_tmps


def run_dry_run(args: argparse.Namespace) -> int:
    """실제 파일을 쓰지 않고 백업 계획을 점검·출력합니다."""
    zstd_bin = require_zstd()
    db_path = Path(args.db)
    config_path = Path(args.config)
    out_dir = Path(args.out)

    if not db_path.is_file():
        raise BackupError(f"원본 DB 파일을 찾을 수 없습니다: {db_path}")
    if not os.access(db_path, os.R_OK):
        raise BackupError(f"원본 DB 파일을 읽을 수 없습니다: {db_path}")

    config_status = "복사 예정"
    if not config_path.is_file() or not os.access(config_path, os.R_OK):
        config_status = "없음 또는 읽기 불가 (경고 후 건너뜀)"

    now = datetime.datetime.now(datetime.timezone.utc).replace(microsecond=0)
    planned_name = now.strftime("%Y%m%d-%H%M%SZ")

    log_info(f"[dry-run] zstd 확인: {zstd_bin} (압축 레벨 {args.zstd_level})")
    log_info(f"[dry-run] 원본 DB: {db_path} ({db_path.stat().st_size} bytes)")
    log_info(f"[dry-run] 원본 설정: {config_path} ({config_status})")
    log_info(f"[dry-run] 생성 예정 스냅샷: {out_dir / planned_name}")

    # 새 스냅샷 1개가 추가될 것을 가정해 보관 정책 대상을 미리 보여 줍니다.
    if out_dir.is_dir():
        existing = sorted(
            p.name
            for p in out_dir.iterdir()
            if SNAPSHOT_NAME_RE.match(p.name) and p.is_dir() and not p.is_symlink()
        )
        projected = existing + [planned_name]
        to_delete = projected[:-args.keep] if len(projected) > args.keep else []
        _, stale_tmps = plan_retention(out_dir, args.keep)
        log_info(
            f"[dry-run] 보관 정책(--keep {args.keep}): "
            f"삭제 예정 스냅샷 {len(to_delete)}개 {to_delete}, "
            f"정리 예정 임시 항목 {len(stale_tmps)}개"
        )
    else:
        log_info(f"[dry-run] 출력 디렉터리가 아직 없어 새로 생성할 예정입니다: {out_dir}")

    return 0


def run_backup(args: argparse.Namespace) -> int:
    """실제 스냅샷 생성, 검증, 압축, 원자적 교체 및 보관 정리를 수행합니다."""
    if args.dry_run:
        return run_dry_run(args)

    zstd_bin = require_zstd()
    db_path = Path(args.db)
    config_path = Path(args.config)
    out_dir = Path(args.out)

    out_dir.mkdir(parents=True, exist_ok=True)
    os.chmod(out_dir, 0o700)

    tmp_dir = Path(tempfile.mkdtemp(prefix=".tmp-", dir=str(out_dir)))
    os.chmod(tmp_dir, 0o700)
    renamed = False

    try:
        tmp_db = tmp_dir / "hub.db"
        backup_mode = backup_sqlite_db(db_path, tmp_db)
        os.chmod(tmp_db, 0o600)

        raw_db_bytes = tmp_db.stat().st_size
        stats = check_integrity_and_collect_stats(tmp_db)

        zst_path = compress_db(zstd_bin, tmp_db, args.zstd_level)
        zst_bytes = zst_path.stat().st_size

        config_meta: dict[str, Any] | None = None
        checksum_targets: list[str] = ["hub.db.zst"]

        if config_path.is_file() and os.access(config_path, os.R_OK):
            dst_config = tmp_dir / "hub.toml"
            shutil.copyfile(config_path, dst_config)
            os.chmod(dst_config, 0o600)
            config_bytes = dst_config.stat().st_size
            config_meta = {
                "source": str(config_path),
                "file": "hub.toml",
                "size_bytes": config_bytes,
            }
            checksum_targets.append("hub.toml")
        else:
            log_warn(
                f"설정 파일을 찾을 수 없거나 읽을 수 없어 건너뜁니다: {config_path}"
            )

        created_dt, snapshot_name, final_dir = allocate_snapshot_timestamp(out_dir)
        created_iso = created_dt.strftime("%Y-%m-%dT%H:%M:%SZ")

        manifest: dict[str, Any] = {
            "created_at": created_iso,
            "snapshot_name": snapshot_name,
            "hostname": socket.gethostname(),
            "tool": {
                "name": TOOL_NAME,
                "version": TOOL_VERSION,
            },
            "sources": {
                "db": str(db_path),
                "config": str(config_path) if config_meta is not None else None,
            },
            "config": config_meta,
            "compression": {
                "tool": "zstd",
                "level": args.zstd_level,
            },
            "backup_mode": backup_mode,
            "sizes": {
                "db_logical_bytes": stats["db_bytes"],
                "db_raw_bytes": raw_db_bytes,
                "db_compressed_bytes": zst_bytes,
                "config_bytes": config_meta["size_bytes"] if config_meta else None,
            },
            "integrity": "ok",
            "stats": stats,
        }

        manifest_path = tmp_dir / "manifest.json"
        manifest_path.write_text(
            json.dumps(manifest, indent=2, ensure_ascii=False) + "\n",
            encoding="utf-8",
        )
        os.chmod(manifest_path, 0o600)
        checksum_targets.append("manifest.json")

        sha_lines: list[str] = []
        for fname in checksum_targets:
            digest = sha256_file(tmp_dir / fname)
            sha_lines.append(f"{digest}  {fname}\n")

        sha_path = tmp_dir / "SHA256SUMS"
        sha_path.write_text("".join(sha_lines), encoding="utf-8")
        os.chmod(sha_path, 0o600)

        os.rename(tmp_dir, final_dir)
        renamed = True

        update_latest_symlink(out_dir, snapshot_name)
        apply_retention(out_dir, args.keep)

        counts_text = ", ".join(
            f"{k}={v}" for k, v in stats["row_counts"].items()
        ) or "none"
        log_info(
            f"백업 완료: snapshot={snapshot_name} mode={backup_mode} "
            f"raw={raw_db_bytes}B zst={zst_bytes}B integrity=ok rows=({counts_text})"
        )
        return 0
    finally:
        if not renamed and tmp_dir.exists():
            shutil.rmtree(tmp_dir, ignore_errors=True)


def run_verify(verify_dir_str: str) -> int:
    """스냅샷 디렉터리의 체크섬과 DB 무결성을 검증합니다."""
    zstd_bin = require_zstd()
    snap_dir = Path(verify_dir_str)
    if not snap_dir.is_dir():
        raise BackupError(f"스냅샷 디렉터리를 찾을 수 없습니다: {snap_dir}")

    sha_path = snap_dir / "SHA256SUMS"
    if not sha_path.is_file():
        raise BackupError(f"SHA256SUMS 파일이 없습니다: {sha_path}")

    entries: list[tuple[str, str]] = []
    for idx, raw_line in enumerate(sha_path.read_text(encoding="utf-8").splitlines(), start=1):
        line = raw_line.strip()
        if not line:
            continue
        match = SHA256_LINE_RE.match(raw_line)
        if not match:
            raise BackupError(f"SHA256SUMS {idx}행 형식이 올바르지 않습니다.")
        expected_hex, filename = match.group(1).lower(), match.group(2)
        if "/" in filename or "\\" in filename or filename in (".", ".."):
            raise BackupError(f"SHA256SUMS에 허용되지 않은 파일 경로가 있습니다: {filename}")
        entries.append((expected_hex, filename))

    if not entries:
        raise BackupError("SHA256SUMS 파일이 비어 있습니다.")

    listed_names = {name for _, name in entries}
    for required in ("hub.db.zst", "manifest.json"):
        if required not in listed_names:
            raise BackupError(f"SHA256SUMS에 필수 항목이 빠져 있습니다: {required}")

    for expected_hex, filename in entries:
        file_path = snap_dir / filename
        if not file_path.is_file():
            raise BackupError(f"체크섬 대상 파일이 없습니다: {file_path}")
        actual_hex = sha256_file(file_path)
        if not hmac.compare_digest(actual_hex, expected_hex):
            raise BackupError(
                f"SHA-256 불일치: {filename} (기대={expected_hex[:12]}..., 실제={actual_hex[:12]}...)"
            )

    log_info(f"SHA256SUMS 검증 통과 ({len(entries)}개 파일): {snap_dir}")

    zst_path = snap_dir / "hub.db.zst"
    tmp_dir = Path(tempfile.mkdtemp(prefix="ccwatch-verify-"))
    os.chmod(tmp_dir, 0o700)
    try:
        out_db = tmp_dir / "hub.db"
        cmd = [zstd_bin, "-d", "-q", "-o", str(out_db), str(zst_path)]
        proc = subprocess.run(cmd, capture_output=True, text=True, check=False)
        if proc.returncode != 0:
            stderr = proc.stderr.strip() or "상세 메시지 없음"
            raise BackupError(
                f"hub.db.zst 압축 해제에 실패했습니다 (종료 코드 {proc.returncode}): {stderr}"
            )
        os.chmod(out_db, 0o600)

        # 압축 해제된 DB가 구버전 WAL 헤더를 가졌더라도 DELETE 모드로 정규화하고 부속 파일을 제거합니다.
        normalize_journal_mode_delete(out_db)
        cleanup_sqlite_sidecars(out_db, warn_if_found=True)

        stats = check_integrity_and_collect_stats(out_db)
        cleanup_sqlite_sidecars(out_db, warn_if_found=True)
        counts_text = ", ".join(
            f"{k}={v}" for k, v in stats["row_counts"].items()
        ) or "none"
        latest_info = ""
        if stats["latest_event_column"] is not None:
            latest_info = (
                f" latest_{stats['latest_event_column']}={stats['latest_event_at']}"
            )
        log_info(
            f"DB 무결성 검증 통과: integrity=ok db_bytes={stats['db_bytes']} "
            f"pages={stats['page_count']}x{stats['page_size']} rows=({counts_text}){latest_info}"
        )
        return 0
    finally:
        shutil.rmtree(tmp_dir, ignore_errors=True)


def run_self_test() -> int:
    """임시 WAL 모드 DB로 백업·검증·손상 감지를 자체 테스트합니다."""
    zstd_bin = require_zstd()
    expected_files = {"hub.db.zst", "hub.toml", "manifest.json", "SHA256SUMS"}

    with tempfile.TemporaryDirectory(prefix="ccwatch-selftest-") as work_str:
        work = Path(work_str)
        src_dir = work / "src"
        out_dir = work / "snapshots"
        verify_tmp = work / "verify-tmp"
        src_dir.mkdir(mode=0o700)
        verify_tmp.mkdir(mode=0o700)

        src_db = src_dir / "hub.db"
        src_cfg = src_dir / "hub.toml"
        src_cfg.write_text('listen = "127.0.0.1:7878"\n', encoding="utf-8")

        writer = sqlite3.connect(str(src_db), timeout=SQLITE_TIMEOUT_SECS)
        try:
            mode_row = writer.execute("PRAGMA journal_mode=WAL").fetchone()
            if not mode_row or str(mode_row[0]).lower() != "wal":
                raise BackupError(f"셀프 테스트 DB를 WAL 모드로 열지 못했습니다: {mode_row}")
            writer.execute("PRAGMA wal_autocheckpoint=0")
            writer.execute("CREATE TABLE hosts (id TEXT PRIMARY KEY)")
            writer.execute("CREATE TABLE sessions (id TEXT PRIMARY KEY)")
            writer.execute("CREATE TABLE events (id INTEGER PRIMARY KEY, received_at TEXT)")
            writer.execute("INSERT INTO hosts (id) VALUES ('host-1')")
            writer.execute("INSERT INTO sessions (id) VALUES ('sess-1')")
            writer.execute(
                "INSERT INTO events (received_at) VALUES ('2026-12-12T00:00:00Z')"
            )
            writer.commit()

            if not Path(f"{src_db}-wal").is_file():
                raise BackupError("셀프 테스트 실패: 원본 DB의 -wal 파일이 생성되지 않았습니다.")

            # 1) WAL 활성 상태에서 백업 실행 및 스냅샷 디렉터리 파일 집합 확인
            backup_args = parse_args(
                [
                    "--db",
                    str(src_db),
                    "--config",
                    str(src_cfg),
                    "--out",
                    str(out_dir),
                    "--keep",
                    "7",
                    "--zstd-level",
                    "3",
                ]
            )
            if run_backup(backup_args) != 0:
                raise BackupError("셀프 테스트 실패: 백업 실행이 0이 아닌 코드를 반환했습니다.")
        finally:
            writer.close()

        latest_link = out_dir / "latest"
        if not latest_link.is_symlink():
            raise BackupError("셀프 테스트 실패: latest 심볼릭 링크가 생성되지 않았습니다.")
        snap_dir = latest_link.resolve()
        actual_files = {p.name for p in snap_dir.iterdir()}
        if actual_files != expected_files:
            raise BackupError(
                f"셀프 테스트 실패: 스냅샷 파일 집합 불일치 "
                f"(기대={sorted(expected_files)}, 실제={sorted(actual_files)})"
            )

        manifest = json.loads((snap_dir / "manifest.json").read_text(encoding="utf-8"))
        expected_counts = {"hosts": 1, "sessions": 1, "events": 1}
        if manifest.get("stats", {}).get("row_counts") != expected_counts:
            raise BackupError(
                f"셀프 테스트 실패: 백업 통계 행 수 불일치 "
                f"(기대={expected_counts}, 실제={manifest.get('stats', {}).get('row_counts')})"
            )

        # 압축된 hub.db가 DELETE 모드 단일 파일인지 확인
        inspect_db = work / "inspect.db"
        proc = subprocess.run(
            [zstd_bin, "-d", "-q", "-o", str(inspect_db), str(snap_dir / "hub.db.zst")],
            capture_output=True,
            text=True,
            check=False,
        )
        if proc.returncode != 0:
            raise BackupError(f"셀프 테스트 실패: hub.db.zst 압축 해제 오류: {proc.stderr}")
        inspect_conn = sqlite3.connect(
            build_immutable_ro_uri(inspect_db), uri=True, timeout=SQLITE_TIMEOUT_SECS
        )
        try:
            jm_row = inspect_conn.execute("PRAGMA journal_mode").fetchone()
            jm = str(jm_row[0]).lower() if jm_row and jm_row[0] is not None else ""
            if jm != "delete":
                raise BackupError(
                    f"셀프 테스트 실패: 백업 DB journal_mode가 delete가 아닙니다: {jm}"
                )
        finally:
            inspect_conn.close()
        for sidecar in _sqlite_sidecar_paths(inspect_db):
            if sidecar.exists():
                raise BackupError(
                    f"셀프 테스트 실패: 불변 읽기 검사 중 부속 파일이 생성되었습니다: {sidecar.name}"
                )

        # 2) --verify 통과 및 임시 경로·스냅샷 디렉터리 무잔류 확인
        prev_tempdir = tempfile.tempdir
        tempfile.tempdir = str(verify_tmp)
        try:
            if run_verify(str(snap_dir)) != 0:
                raise BackupError("셀프 테스트 실패: 정상 스냅샷 --verify가 실패했습니다.")
        finally:
            tempfile.tempdir = prev_tempdir

        if list(verify_tmp.iterdir()):
            raise BackupError(
                f"셀프 테스트 실패: --verify 임시 디렉터리에 잔여물이 남았습니다: "
                f"{[p.name for p in verify_tmp.iterdir()]}"
            )
        if {p.name for p in snap_dir.iterdir()} != expected_files:
            raise BackupError("셀프 테스트 실패: --verify 후 스냅샷 파일 집합이 변경되었습니다.")

        # 2-b) WAL 헤더를 가진 기존 백업본을 --verify 해도 잔여물 없이 통과하는지 확인
        legacy_dir = work / "legacy-wal-snap"
        shutil.copytree(snap_dir, legacy_dir)
        legacy_db = work / "legacy-wal.db"
        shutil.copyfile(inspect_db, legacy_db)
        legacy_conn = sqlite3.connect(str(legacy_db), timeout=SQLITE_TIMEOUT_SECS)
        try:
            legacy_conn.execute("PRAGMA journal_mode=WAL")
        finally:
            legacy_conn.close()
        cleanup_sqlite_sidecars(legacy_db)
        legacy_zst = legacy_dir / "hub.db.zst"
        legacy_zst.unlink()
        proc = subprocess.run(
            [zstd_bin, "-q", "-3", "-o", str(legacy_zst), str(legacy_db)],
            capture_output=True,
            text=True,
            check=False,
        )
        if proc.returncode != 0:
            raise BackupError(f"셀프 테스트 실패: legacy WAL zst 생성 오류: {proc.stderr}")
        legacy_sha_path = legacy_dir / "SHA256SUMS"
        legacy_hex = sha256_file(legacy_zst)
        legacy_sha_lines = [
            f"{legacy_hex}  hub.db.zst" if line.endswith("  hub.db.zst") else line
            for line in legacy_sha_path.read_text(encoding="utf-8").splitlines()
        ]
        legacy_sha_path.write_text("\n".join(legacy_sha_lines) + "\n", encoding="utf-8")

        prev_tempdir = tempfile.tempdir
        tempfile.tempdir = str(verify_tmp)
        try:
            if run_verify(str(legacy_dir)) != 0:
                raise BackupError("셀프 테스트 실패: WAL 헤더 스냅샷 --verify가 실패했습니다.")
        finally:
            tempfile.tempdir = prev_tempdir

        if list(verify_tmp.iterdir()):
            raise BackupError(
                f"셀프 테스트 실패: WAL 헤더 --verify 후 임시 잔여물이 남았습니다: "
                f"{[p.name for p in verify_tmp.iterdir()]}"
            )

        # 3) 손상된 hub.db.zst가 체크섬 단계와 zstd 압축 해제 단계 모두에서 실패하는지 확인
        corrupt_dir = work / "corrupt-snap"
        shutil.copytree(snap_dir, corrupt_dir)
        corrupt_zst = corrupt_dir / "hub.db.zst"
        corrupt_zst.write_bytes(b"corrupted-zstd-payload")

        prev_tempdir = tempfile.tempdir
        tempfile.tempdir = str(verify_tmp)
        try:
            try:
                run_verify(str(corrupt_dir))
            except BackupError:
                pass
            else:
                raise BackupError("셀프 테스트 실패: 변조된 hub.db.zst가 체크섬 검증을 통과했습니다.")

            # SHA256SUMS를 손상된 파일 해시로 맞춰 zstd -d 실패 경로까지 검증합니다.
            sha_path = corrupt_dir / "SHA256SUMS"
            bad_hex = sha256_file(corrupt_zst)
            updated_lines: list[str] = []
            for raw_line in sha_path.read_text(encoding="utf-8").splitlines():
                if raw_line.endswith("  hub.db.zst"):
                    updated_lines.append(f"{bad_hex}  hub.db.zst")
                else:
                    updated_lines.append(raw_line)
            sha_path.write_text("\n".join(updated_lines) + "\n", encoding="utf-8")

            try:
                run_verify(str(corrupt_dir))
            except BackupError:
                pass
            else:
                raise BackupError("셀프 테스트 실패: 손상된 zst 스트림이 --verify를 통과했습니다.")
        finally:
            tempfile.tempdir = prev_tempdir

        if list(verify_tmp.iterdir()):
            raise BackupError(
                f"셀프 테스트 실패: 실패한 --verify 후 임시 잔여물이 남았습니다: "
                f"{[p.name for p in verify_tmp.iterdir()]}"
            )

    log_info("셀프 테스트 통과: WAL 백업 파일 집합·DELETE 모드·--verify·손상 zst 실패 모두 확인")
    return 0


def parse_args(argv: list[str]) -> argparse.Namespace:
    """CLI 인자를 해석하고 범위를 검증합니다."""
    parser = argparse.ArgumentParser(
        prog=TOOL_NAME,
        description="ccwatch 허브 SQLite WAL DB와 설정을 일일 스냅샷으로 백업·검증합니다.",
    )
    parser.add_argument(
        "--db",
        default=DEFAULT_DB,
        help=f"원본 SQLite DB 경로 (기본값: {DEFAULT_DB})",
    )
    parser.add_argument(
        "--config",
        default=DEFAULT_CONFIG,
        help=f"원본 hub.toml 경로 (기본값: {DEFAULT_CONFIG})",
    )
    parser.add_argument(
        "--out",
        default=DEFAULT_OUT,
        help=f"스냅샷 출력 디렉터리 (기본값: {DEFAULT_OUT})",
    )
    parser.add_argument(
        "--keep",
        type=int,
        default=DEFAULT_KEEP,
        help=f"보관할 최신 스냅샷 개수 (기본값: {DEFAULT_KEEP})",
    )
    parser.add_argument(
        "--zstd-level",
        type=int,
        default=DEFAULT_ZSTD_LEVEL,
        help=f"zstd 압축 레벨 1~19 (기본값: {DEFAULT_ZSTD_LEVEL})",
    )
    parser.add_argument(
        "--dry-run",
        action="store_true",
        help="파일을 쓰거나 삭제하지 않고 백업 계획만 출력합니다.",
    )
    parser.add_argument(
        "--verify",
        metavar="DIR",
        help="지정한 스냅샷 디렉터리의 체크섬과 DB 무결성을 검증합니다.",
    )
    parser.add_argument(
        "--self-test",
        action="store_true",
        help="임시 WAL 모드 DB로 백업·검증·손상 감지를 자체 테스트합니다.",
    )

    args = parser.parse_args(argv)
    if args.keep < 1:
        parser.error("--keep 값은 1 이상이어야 합니다.")
    if not (1 <= args.zstd_level <= 19):
        parser.error("--zstd-level 값은 1~19 범위여야 합니다.")
    return args


def main(argv: list[str] | None = None) -> int:
    """진입점입니다."""
    os.umask(0o077)
    args = parse_args(argv if argv is not None else sys.argv[1:])
    try:
        if args.self_test:
            return run_self_test()
        if args.verify is not None:
            return run_verify(args.verify)
        return run_backup(args)
    except BackupError as err:
        log_error(str(err))
        return 1
    except Exception as err:  # noqa: BLE001
        log_error(f"예기치 않은 오류가 발생했습니다: {err}")
        return 1


if __name__ == "__main__":
    sys.exit(main())

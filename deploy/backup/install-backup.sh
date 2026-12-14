#!/usr/bin/env bash
# ccwatch 허브 일일 백업(systemd service + timer) 설치 스크립트입니다.
# 허브 VM에서 root 권한으로 실행합니다. 여러 번 실행해도 안전합니다(멱등성).

set -euo pipefail

SCRIPT_DIR="$(CDPATH='' cd -- "$(dirname -- "$0")" && pwd)"

INSTALL_LIB_DIR="/usr/local/lib/ccwatch"
INSTALL_SCRIPT_PATH="${INSTALL_LIB_DIR}/ccwatch-backup.py"
SYSTEMD_DIR="/etc/systemd/system"
SNAPSHOT_DIR="/var/lib/ccwatch/snapshots"
BACKUP_USER="ccwatch"
BACKUP_GROUP="ccwatch"

DRY_RUN=0
RUN_NOW=0

usage() {
    cat <<'EOF'
사용법: install-backup.sh [--dry-run] [--run-now]

ccwatch 허브 VM에 일일 SQLite 백업 스크립트와 systemd 타이머를 설치합니다.

옵션:
  --dry-run   실제 변경 없이 수행할 작업만 출력합니다.
  --run-now   설치 후 ccwatch-backup.service를 1회 즉시 실행하고 상태와 로그를 출력합니다.
  -h, --help  이 도움말을 출력합니다.
EOF
}

log() {
    printf '[install-backup] %s\n' "$*"
}

die() {
    printf '[install-backup] 오류: %s\n' "$*" >&2
    exit 1
}

run_cmd() {
    if [ "$DRY_RUN" -eq 1 ]; then
        printf '[dry-run]'
        printf ' %q' "$@"
        printf '\n'
    else
        "$@"
    fi
}

while [ "$#" -gt 0 ]; do
    case "$1" in
        --dry-run)
            DRY_RUN=1
            ;;
        --run-now)
            RUN_NOW=1
            ;;
        -h|--help)
            usage
            exit 0
            ;;
        *)
            die "알 수 없는 옵션입니다: $1"
            ;;
    esac
    shift
done

SRC_PY="${SCRIPT_DIR}/ccwatch-backup.py"
SRC_SVC="${SCRIPT_DIR}/ccwatch-backup.service"
SRC_TMR="${SCRIPT_DIR}/ccwatch-backup.timer"

for src in "$SRC_PY" "$SRC_SVC" "$SRC_TMR"; do
    [ -f "$src" ] || die "필수 소스 파일을 찾을 수 없습니다: $src"
done

if [ "$DRY_RUN" -eq 0 ] && [ "$(id -u)" -ne 0 ]; then
    die "이 스크립트는 root 권한으로 실행해야 합니다 (예: sudo $0)."
fi

if ! command -v python3 >/dev/null 2>&1; then
    if [ "$DRY_RUN" -eq 1 ]; then
        log "경고: python3을 PATH에서 찾지 못했습니다."
    else
        die "python3이 설치되어 있지 않습니다."
    fi
fi

if ! command -v zstd >/dev/null 2>&1; then
    if [ "$DRY_RUN" -eq 1 ]; then
        log "경고: zstd를 PATH에서 찾지 못했습니다. 실제 실행 전에 zstd 패키지가 필요합니다."
    else
        die "zstd가 설치되어 있지 않습니다 (예: apt install zstd)."
    fi
fi

if [ "$DRY_RUN" -eq 0 ]; then
    if ! id -u "$BACKUP_USER" >/dev/null 2>&1; then
        die "시스템 사용자 '${BACKUP_USER}'가 존재하지 않습니다. 허브를 먼저 설치해 주십시오."
    fi
fi

log "백업 스크립트를 설치합니다: ${INSTALL_SCRIPT_PATH}"
run_cmd install -d -m 0755 "$INSTALL_LIB_DIR"
run_cmd install -m 0755 "$SRC_PY" "$INSTALL_SCRIPT_PATH"

log "systemd 유닛 파일을 설치합니다: ${SYSTEMD_DIR}"
run_cmd install -m 0644 "$SRC_SVC" "${SYSTEMD_DIR}/ccwatch-backup.service"
run_cmd install -m 0644 "$SRC_TMR" "${SYSTEMD_DIR}/ccwatch-backup.timer"

log "스냅샷 디렉터리를 준비합니다: ${SNAPSHOT_DIR} (${BACKUP_USER}:${BACKUP_GROUP}, 0700)"
run_cmd install -d -o "$BACKUP_USER" -g "$BACKUP_GROUP" -m 0700 "$SNAPSHOT_DIR"

log "systemd 데몬을 다시 읽고 타이머를 활성화합니다."
run_cmd systemctl daemon-reload
run_cmd systemctl enable --now ccwatch-backup.timer

if [ "$RUN_NOW" -eq 1 ]; then
    log "ccwatch-backup.service를 즉시 1회 실행합니다."
    run_cmd systemctl start ccwatch-backup.service
    if [ "$DRY_RUN" -eq 1 ]; then
        run_cmd systemctl status --no-pager ccwatch-backup.service
        run_cmd journalctl -u ccwatch-backup.service -n 30 --no-pager
    else
        systemctl status --no-pager ccwatch-backup.service || true
        journalctl -u ccwatch-backup.service -n 30 --no-pager || true
    fi
fi

log "설치가 완료되었습니다."

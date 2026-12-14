#!/usr/bin/env bash
# ccwatch 허브 VM 배포 백업 정리 스크립트
# 그룹(db, bin, config)별로 최신 N개(기본 3개) 배포 백업만 유지하고
# 오래된 항목을 정리합니다. 기본 모드는 dry-run입니다.

set -euo pipefail

# 기본 경로 및 옵션
STATE_DIR="/var/lib/ccwatch"
BIN_DIR="/usr/local/bin"
CONFIG_DIR="/etc/ccwatch"
KEEP=3
APPLY=0
TARGET_GROUPS=()

usage() {
  cat <<'EOF'
사용법: prune-deploy-backups.sh [옵션]

허브 VM의 배포 시점 백업을 그룹별로 최신 N개만 유지하고 오래된 항목을 정리합니다.
기본 동작은 dry-run이며, 실제 삭제하려면 --apply를 지정해야 합니다.

옵션:
  --keep N            그룹별 유지 개수 (1 이상의 정수, 기본값: 3)
  --apply             실제 삭제를 수행합니다 (root 권한 필요)
  --dry-run           삭제하지 않고 대상 목록만 출력합니다 (기본값)
  --group NAME        정리할 그룹 지정 (db|bin|config, 반복 가능, 기본값: 전체)
  --state-dir DIR     상태 디렉터리 경로 (기본값: /var/lib/ccwatch)
  --bin-dir DIR       바이너리 디렉터리 경로 (기본값: /usr/local/bin)
  --config-dir DIR    설정 디렉터리 경로 (기본값: /etc/ccwatch)
  -h, --help          이 도움말을 출력합니다
EOF
}

die() {
  printf '오류: %s\n' "$*" >&2
  exit 1
}

# 절대 실경로 계산 (realpath 우선, 미지원 시 cd/pwd -P 폴백)
resolve_path() {
  local target="$1"
  if command -v realpath >/dev/null 2>&1; then
    realpath "$target"
    return
  fi
  if [[ -d "$target" ]]; then
    (cd "$target" && pwd -P)
  else
    local dir base
    dir="$(dirname -- "$target")"
    base="$(basename -- "$target")"
    printf '%s/%s\n' "$(cd "$dir" && pwd -P)" "$base"
  fi
}

# 수정 시각(epoch 초) 조회 (GNU stat 우선, macOS BSD stat 폴백)
get_mtime_epoch() {
  local p="$1"
  if stat -c '%Y' "$p" >/dev/null 2>&1; then
    stat -c '%Y' "$p"
  else
    stat -f '%m' "$p"
  fi
}

# epoch 초를 YYYY-MM-DD HH:MM 형식으로 변환 (GNU date 우선, macOS BSD date 폴백)
format_mtime() {
  local epoch="$1"
  if date -d "@${epoch}" '+%Y-%m-%d %H:%M' >/dev/null 2>&1; then
    date -d "@${epoch}" '+%Y-%m-%d %H:%M'
  else
    date -r "$epoch" '+%Y-%m-%d %H:%M'
  fi
}

# 파일/디렉터리 크기(바이트) 조회
get_size_bytes() {
  local p="$1"
  if [[ -d "$p" ]]; then
    if du -sb "$p" >/dev/null 2>&1; then
      du -sb "$p" | awk '{print $1}'
    else
      local kb
      kb="$(du -sk "$p" | awk '{print $1}')"
      printf '%s\n' "$((kb * 1024))"
    fi
  else
    if stat -c '%s' "$p" >/dev/null 2>&1; then
      stat -c '%s' "$p"
    else
      stat -f '%z' "$p"
    fi
  fi
}

# 바이트를 사람이 읽기 쉬운 단위로 변환
human_size() {
  local bytes="$1"
  awk -v b="$bytes" 'BEGIN {
    if (b >= 1073741824)      printf "%.1fG", b / 1073741824
    else if (b >= 1048576)    printf "%.1fM", b / 1048576
    else if (b >= 1024)       printf "%.1fK", b / 1024
    else                      printf "%dB", b
  }'
}

# 후보 경로가 기준 디렉터리 내부에 있고 심볼릭 링크가 아닌지 검증
validate_candidate() {
  local base_dir="$1"
  local candidate="$2"
  local base_real cand_real

  if [[ -L "$candidate" ]]; then
    die "심볼릭 링크는 정리 대상이 될 수 없습니다: $candidate"
  fi

  base_real="$(resolve_path "$base_dir")"
  cand_real="$(resolve_path "$candidate")"

  if [[ "$cand_real" == "$base_real" ]] || [[ "$cand_real" != "${base_real}/"* ]]; then
    die "기준 디렉터리(${base_real}) 바깥의 경로가 감지되어 중단합니다: ${candidate} -> ${cand_real}"
  fi
}

# 인자 파싱
while [[ $# -gt 0 ]]; do
  case "$1" in
    --keep)
      [[ $# -ge 2 ]] || die "--keep 옵션에는 정수가 필요합니다."
      KEEP="$2"
      shift 2
      ;;
    --apply)
      APPLY=1
      shift
      ;;
    --dry-run)
      APPLY=0
      shift
      ;;
    --group)
      [[ $# -ge 2 ]] || die "--group 옵션에는 db, bin, config 중 하나가 필요합니다."
      case "$2" in
        db|bin|config) TARGET_GROUPS+=("$2") ;;
        *) die "알 수 없는 그룹입니다: $2 (허용: db, bin, config)" ;;
      esac
      shift 2
      ;;
    --state-dir)
      [[ $# -ge 2 ]] || die "--state-dir 옵션에는 경로가 필요합니다."
      STATE_DIR="$2"
      shift 2
      ;;
    --bin-dir)
      [[ $# -ge 2 ]] || die "--bin-dir 옵션에는 경로가 필요합니다."
      BIN_DIR="$2"
      shift 2
      ;;
    --config-dir)
      [[ $# -ge 2 ]] || die "--config-dir 옵션에는 경로가 필요합니다."
      CONFIG_DIR="$2"
      shift 2
      ;;
    -h|--help)
      usage
      exit 0
      ;;
    *)
      die "알 수 없는 옵션입니다: $1 (도움말: -h)"
      ;;
  esac
done

# --keep 검증
if [[ ! "$KEEP" =~ ^[0-9]+$ ]] || [[ "$KEEP" -lt 1 ]]; then
  die "--keep 값은 1 이상의 정수여야 합니다: $KEEP"
fi

# --apply 권한 검증 (PRUNE_ALLOW_NONROOT=1은 자동 테스트 전용)
if [[ "$APPLY" -eq 1 ]] && [[ "${EUID}" -ne 0 ]]; then
  if [[ "${PRUNE_ALLOW_NONROOT:-0}" != "1" ]]; then
    die "--apply 모드는 root 권한(sudo)으로 실행해야 합니다."
  fi
fi

# 기본 그룹 설정 및 중복 제거
if [[ "${#TARGET_GROUPS[@]}" -eq 0 ]]; then
  TARGET_GROUPS=(db bin config)
else
  UNIQUE_GROUPS=()
  for g in "${TARGET_GROUPS[@]}"; do
    seen=0
    for u in "${UNIQUE_GROUPS[@]+"${UNIQUE_GROUPS[@]}"}"; do
      if [[ "$u" == "$g" ]]; then
        seen=1
        break
      fi
    done
    if [[ "$seen" -eq 0 ]]; then
      UNIQUE_GROUPS+=("$g")
    fi
  done
  TARGET_GROUPS=("${UNIQUE_GROUPS[@]}")
fi

# 그룹별 후보 수집 (전역 배열 CANDIDATES에 저장)
collect_group_candidates() {
  local group="$1"
  local p
  CANDIDATES=()

  case "$group" in
    db)
      [[ -d "$STATE_DIR" ]] || return 0
      # <state>/hub.db.bak-* 및 <state>/hub.db.m* (일반 파일만, 라이브 -wal/-shm 제외)
      while IFS= read -r -d '' p; do
        local base
        base="$(basename -- "$p")"
        case "$base" in
          hub.db|hub.db-wal|hub.db-shm|*-wal|*-shm) continue ;;
        esac
        CANDIDATES+=("$p")
      done < <(find "$STATE_DIR" -maxdepth 1 -type f \( -name 'hub.db.bak-*' -o -name 'hub.db.m*' \) -print0)

      # <state>/backup/ 하위 백업 파일 및 snapshot-pre-* 디렉터리
      if [[ -d "${STATE_DIR}/backup" && ! -L "${STATE_DIR}/backup" ]]; then
        while IFS= read -r -d '' p; do
          CANDIDATES+=("$p")
        done < <(find "${STATE_DIR}/backup" -maxdepth 1 -type f \( -name 'hub.db.pre-*' -o -name 'hub.db-wal.pre-*' -o -name 'hub.db-shm.pre-*' \) -print0)

        while IFS= read -r -d '' p; do
          CANDIDATES+=("$p")
        done < <(find "${STATE_DIR}/backup" -maxdepth 1 -type d -name 'snapshot-pre-*' -print0)
      fi
      ;;
    bin)
      [[ -d "$BIN_DIR" ]] || return 0
      # <bin>/ccwatch.* 일반 파일만 수집 (심볼릭 링크 및 ccwatch 원본 제외)
      while IFS= read -r -d '' p; do
        CANDIDATES+=("$p")
      done < <(find "$BIN_DIR" -maxdepth 1 -type f -name 'ccwatch.*' -print0)
      ;;
    config)
      [[ -d "$CONFIG_DIR" ]] || return 0
      # <config>/hub.toml.* 일반 파일만 수집 (hub.toml 원본 및 토큰/비밀 파일 제외)
      while IFS= read -r -d '' p; do
        CANDIDATES+=("$p")
      done < <(find "$CONFIG_DIR" -maxdepth 1 -type f -name 'hub.toml.*' -print0)
      ;;
  esac
}

# mtime 내림차순, 동률 시 경로 오름차순(LC_ALL=C)으로 정렬
# 입력: CANDIDATES 배열, 출력: SORTED_PATHS 및 SORTED_MTIMES 배열
sort_candidates() {
  local count="${#CANDIDATES[@]}"
  SORTED_PATHS=()
  SORTED_MTIMES=()

  local i j m p tmp_m tmp_p
  for ((i = 0; i < count; i++)); do
    p="${CANDIDATES[$i]}"
    m="$(get_mtime_epoch "$p")"
    SORTED_PATHS+=("$p")
    SORTED_MTIMES+=("$m")
  done

  # 삽입 정렬 (null-safe, macOS/Linux bash 3.2+ 호환)
  for ((i = 1; i < count; i++)); do
    tmp_m="${SORTED_MTIMES[$i]}"
    tmp_p="${SORTED_PATHS[$i]}"
    j=$((i - 1))
    while [[ "$j" -ge 0 ]]; do
      local should_move=0
      if [[ "${SORTED_MTIMES[$j]}" -lt "$tmp_m" ]]; then
        should_move=1
      elif [[ "${SORTED_MTIMES[$j]}" -eq "$tmp_m" ]]; then
        if [[ "$(LC_ALL=C printf '%s\n%s\n' "${SORTED_PATHS[$j]}" "$tmp_p" | LC_ALL=C sort | head -n 1)" != "${SORTED_PATHS[$j]}" ]]; then
          should_move=1
        fi
      fi
      if [[ "$should_move" -eq 1 ]]; then
        SORTED_MTIMES[j + 1]="${SORTED_MTIMES[$j]}"
        SORTED_PATHS[j + 1]="${SORTED_PATHS[$j]}"
        j=$((j - 1))
      else
        break
      fi
    done
    SORTED_MTIMES[j + 1]="$tmp_m"
    SORTED_PATHS[j + 1]="$tmp_p"
  done
}

# 삭제 수행 (매칭된 snapshot-pre-* 디렉터리만 rm -rf 허용)
delete_item() {
  local group="$1"
  local target="$2"
  local base
  base="$(basename -- "$target")"

  if [[ -d "$target" ]]; then
    if [[ "$group" == "db" && "$base" == snapshot-pre-* ]]; then
      rm -rf -- "$target"
    else
      die "허용되지 않은 디렉터리 삭제 시도입니다: $target"
    fi
  else
    rm -f -- "$target"
  fi
}

# 전체 집계
TOTAL_KEEP=0
TOTAL_DELETE=0
TOTAL_FREED_BYTES=0

if [[ "$APPLY" -eq 1 ]]; then
  printf '=== ccwatch 배포 백업 정리 (실제 삭제 모드, 그룹별 최신 %d개 유지) ===\n' "$KEEP"
else
  printf '=== ccwatch 배포 백업 정리 (dry-run 모드, 그룹별 최신 %d개 유지) ===\n' "$KEEP"
fi

for group in "${TARGET_GROUPS[@]}"; do
  case "$group" in
    db) base_dir="$STATE_DIR" ;;
    bin) base_dir="$BIN_DIR" ;;
    config) base_dir="$CONFIG_DIR" ;;
  esac

  printf '\n[그룹: %s] 기준 경로: %s\n' "$group" "$base_dir"

  if [[ ! -d "$base_dir" ]]; then
    printf '  (디렉터리가 존재하지 않아 건너뜁니다)\n'
    continue
  fi

  collect_group_candidates "$group"
  count="${#CANDIDATES[@]}"

  if [[ "$count" -eq 0 ]]; then
    printf '  (정리 대상 백업이 없습니다)\n'
    continue
  fi

  # 모든 후보 경로 안전성 선검증
  for p in "${CANDIDATES[@]}"; do
    validate_candidate "$base_dir" "$p"
  done

  sort_candidates

  printf '%-8s %-16s %10s  %s\n' "상태" "수정시각" "크기" "경로"
  printf '%-8s %-16s %10s  %s\n' "--------" "----------------" "----------" "----"

  group_keep=0
  group_del=0
  group_freed=0

  for ((i = 0; i < count; i++)); do
    p="${SORTED_PATHS[$i]}"
    m="${SORTED_MTIMES[$i]}"
    mtime_str="$(format_mtime "$m")"
    sz_bytes="$(get_size_bytes "$p")"
    sz_human="$(human_size "$sz_bytes")"

    if [[ "$i" -lt "$KEEP" ]]; then
      action="KEEP"
      group_keep=$((group_keep + 1))
      TOTAL_KEEP=$((TOTAL_KEEP + 1))
    else
      action="DELETE"
      group_del=$((group_del + 1))
      group_freed=$((group_freed + sz_bytes))
      TOTAL_DELETE=$((TOTAL_DELETE + 1))
      TOTAL_FREED_BYTES=$((TOTAL_FREED_BYTES + sz_bytes))
      if [[ "$APPLY" -eq 1 ]]; then
        delete_item "$group" "$p"
      fi
    fi

    printf '%-8s %-16s %10s  %s\n' "$action" "$mtime_str" "$sz_human" "$p"
  done

  printf '소계 (%s): 유지 %d건, 삭제 %d건, 확보 용량 %s (%d bytes)\n' \
    "$group" "$group_keep" "$group_del" "$(human_size "$group_freed")" "$group_freed"
done

printf '\n=== 전체 합계 ===\n'
printf '유지: %d건 | 삭제: %d건 | 확보 용량: %s (%d bytes)\n' \
  "$TOTAL_KEEP" "$TOTAL_DELETE" "$(human_size "$TOTAL_FREED_BYTES")" "$TOTAL_FREED_BYTES"

if [[ "$APPLY" -eq 0 ]]; then
  apply_cmd="sudo bash $0 --keep ${KEEP}"
  if [[ "$STATE_DIR" != "/var/lib/ccwatch" ]]; then
    apply_cmd+=" --state-dir $(printf '%q' "$STATE_DIR")"
  fi
  if [[ "$BIN_DIR" != "/usr/local/bin" ]]; then
    apply_cmd+=" --bin-dir $(printf '%q' "$BIN_DIR")"
  fi
  if [[ "$CONFIG_DIR" != "/etc/ccwatch" ]]; then
    apply_cmd+=" --config-dir $(printf '%q' "$CONFIG_DIR")"
  fi
  if [[ "${#TARGET_GROUPS[@]}" -ne 3 ]]; then
    for g in "${TARGET_GROUPS[@]}"; do
      apply_cmd+=" --group ${g}"
    done
  fi
  apply_cmd+=" --apply"

  printf '\n실제 삭제를 적용하려면 다음 명령을 실행하십시오:\n  %s\n' "$apply_cmd"
else
  printf '\n배포 백업 정리를 완료했습니다.\n'
fi

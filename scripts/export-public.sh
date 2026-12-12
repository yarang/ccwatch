#!/usr/bin/env bash
# 비공개 작업 저장소에서 공개 배포용 트리를 내보내는 스크립트.
#
# 사용법:
#   scripts/export-public.sh [--no-git] <대상 폴더>
#
# 옵션:
#   --no-git  파일 복사와 check-public.sh 검사까지만 수행하고 git init/commit 은 건너뜁니다.
#             (scripts/sync-public.sh 에서 임시 내보내기용으로 사용)
#
# 동작:
#   1. <대상 폴더>가 없거나 비어 있는지 확인합니다.
#   2. `git ls-files` 결과에서 제외 경로(ops/, docs/linkedin/, docs/tasks/,
#      및 .public-exclude에 적은 경로)를 뺀 파일을 파일 모드를 보존해 복사합니다.
#   3. scripts/check-public.sh 로 대상 폴더를 검사합니다(실패하면 커밋하지 않고
#      대상 폴더를 남겨 둔 채 exit 1).
#   4. --no-git 이 없으면 대상 폴더에 새 git 이력(단일 커밋 "Initial public release",
#      원격 없음, Co-Authored-By 없음)을 만듭니다.
#
# 환경 변수:
#   GIT_AUTHOR_NAME / GIT_AUTHOR_EMAIL (또는 CCWATCH_EXPORT_AUTHOR_NAME / _EMAIL):
#     커밋 작성자 (기본값: "ccwatch maintainers <noreply@example.com>")
#   CCWATCH_DENY_FILE:
#     check-public.sh 에 넘길 운영 금지 패턴 파일 경로 (미지정 시 ops/public-deny.txt)

set -euo pipefail

usage() {
    printf 'Usage: %s [--no-git] <dest-dir>\n' "$0" >&2
    exit "${1:-2}"
}

NO_GIT=0
DEST_INPUT=""

while [ "$#" -gt 0 ]; do
    case "$1" in
        --no-git)
            NO_GIT=1
            shift
            ;;
        -h|--help)
            usage 0
            ;;
        --)
            shift
            break
            ;;
        -*)
            printf 'error: unknown option: %s\n' "$1" >&2
            usage 2
            ;;
        *)
            if [ -n "$DEST_INPUT" ]; then
                usage 2
            fi
            DEST_INPUT="$1"
            shift
            ;;
    esac
done

if [ "$#" -gt 0 ]; then
    if [ -n "$DEST_INPUT" ] || [ "$#" -ne 1 ]; then
        usage 2
    fi
    DEST_INPUT="$1"
fi

if [ -z "$DEST_INPUT" ]; then
    usage 2
fi

SCRIPT_DIR=$(CDPATH='' cd -- "$(dirname -- "$0")" && pwd)
REPO_ROOT=$(CDPATH='' cd -- "$SCRIPT_DIR/.." && pwd)

# 대상 폴더 검증: 없거나 빈 디렉터리여야 합니다.
if [ -e "$DEST_INPUT" ]; then
    if [ ! -d "$DEST_INPUT" ]; then
        printf 'error: destination exists and is not a directory: %s\n' "$DEST_INPUT" >&2
        exit 1
    fi
    if [ -n "$(ls -A "$DEST_INPUT")" ]; then
        printf 'error: destination directory is not empty: %s\n' "$DEST_INPUT" >&2
        exit 1
    fi
else
    mkdir -p "$DEST_INPUT"
fi

DEST_DIR=$(CDPATH='' cd -- "$DEST_INPUT" && pwd)

# 제외 경로 목록: 내장 접두사 + .public-exclude
EXCLUDES=("ops/" "docs/linkedin/" "docs/tasks/")
EXCLUDE_FILE="$REPO_ROOT/.public-exclude"
if [ -f "$EXCLUDE_FILE" ]; then
    while IFS= read -r raw_line || [ -n "$raw_line" ]; do
        line="${raw_line%$'\r'}"
        # 앞뒤 공백 제거
        line="${line#"${line%%[![:space:]]*}"}"
        line="${line%"${line##*[![:space:]]}"}"
        case "$line" in
            ''|'#'*) continue ;;
        esac
        EXCLUDES+=("$line")
    done < "$EXCLUDE_FILE"
fi

is_excluded() {
    local rel="$1"
    local pat
    for pat in "${EXCLUDES[@]}"; do
        case "$pat" in
            */)
                case "$rel" in
                    "$pat"*) return 0 ;;
                esac
                ;;
            *)
                case "$rel" in
                    "$pat"|"$pat"/*) return 0 ;;
                esac
                ;;
        esac
    done
    return 1
}

# git ls-files 기준으로 파일 복사 (모드 보존)
COPIED=0
EXCLUDED=0
MISSING=0

while IFS= read -r -d '' rel; do
    if is_excluded "$rel"; then
        EXCLUDED=$((EXCLUDED + 1))
        continue
    fi
    src="$REPO_ROOT/$rel"
    if [ ! -e "$src" ] && [ ! -L "$src" ]; then
        MISSING=$((MISSING + 1))
        continue
    fi
    dst="$DEST_DIR/$rel"
    mkdir -p "$(dirname -- "$dst")"
    cp -Pp "$src" "$dst"
    COPIED=$((COPIED + 1))
done < <(cd "$REPO_ROOT" && git ls-files -z)

printf 'export-public: copied %d files (excluded %d, missing %d) -> %s\n' \
    "$COPIED" "$EXCLUDED" "$MISSING" "$DEST_DIR"

if [ "$COPIED" -eq 0 ]; then
    printf 'error: no files were copied\n' >&2
    exit 1
fi

# 공개 검사 실행 — 실패하면 git init / commit 없이 대상 폴더를 남겨 두고 종료합니다.
if ! bash "$SCRIPT_DIR/check-public.sh" "$DEST_DIR"; then
    printf 'error: check-public.sh failed; leaving %s for inspection without git commit\n' "$DEST_DIR" >&2
    exit 1
fi

if [ "$NO_GIT" -eq 1 ]; then
    printf 'export-public: exported and verified clean tree at %s (%d files, --no-git)\n' \
        "$DEST_DIR" "$COPIED"
    exit 0
fi

AUTHOR_NAME="${CCWATCH_EXPORT_AUTHOR_NAME:-${GIT_AUTHOR_NAME:-ccwatch maintainers}}"
AUTHOR_EMAIL="${CCWATCH_EXPORT_AUTHOR_EMAIL:-${GIT_AUTHOR_EMAIL:-noreply@example.com}}"
COMMITTER_NAME="${GIT_COMMITTER_NAME:-$AUTHOR_NAME}"
COMMITTER_EMAIL="${GIT_COMMITTER_EMAIL:-$AUTHOR_EMAIL}"

(
    cd "$DEST_DIR"
    git init -q -b main
    git add -A
    GIT_AUTHOR_NAME="$AUTHOR_NAME" \
    GIT_AUTHOR_EMAIL="$AUTHOR_EMAIL" \
    GIT_COMMITTER_NAME="$COMMITTER_NAME" \
    GIT_COMMITTER_EMAIL="$COMMITTER_EMAIL" \
    git commit -q --no-gpg-sign -m "Initial public release"
)

printf 'export-public: initialized clean git repository at %s (%d files, 1 commit)\n' \
    "$DEST_DIR" "$COPIED"

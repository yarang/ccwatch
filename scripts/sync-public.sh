#!/usr/bin/env bash
# 비공개 작업 저장소의 변경 사항을 기존 공개 저장소 클론에 동기화하는 스크립트.
#
# 사용법:
#   scripts/sync-public.sh [-m "<커밋 메시지>"] <공개-클론-디렉터리>
#
# 동작:
#   1. <공개-클론-디렉터리>가 branch main 의 깨끗한 git 작업 트리인지 확인합니다.
#   2. 임시 디렉터리에 scripts/export-public.sh --no-git 으로 내보내고
#      scripts/check-public.sh (ops/public-deny.txt 존재 시 포함) 검사를 통과시킵니다.
#   3. 임시 트리를 공개 클론에 미러링합니다(내보내기에 없는 파일 삭제, .git 은 유지).
#   4. 변경이 없으면 커밋하지 않고 0으로 종료합니다.
#   5. 변경이 있으면 `git status --short` 요약을 출력하고 커밋을 만듭니다.
#   6. push 는 절대 실행하지 않고, 검토 후 실행할 push 명령만 출력합니다.
#
# 환경 변수:
#   CCWATCH_PUBLIC_AUTHOR:
#     "Name <email>" 형식의 커밋 작성자 (기본값: "ccwatch maintainers <noreply@example.com>")
#   CCWATCH_DENY_FILE:
#     check-public.sh 에 넘길 금지 패턴 파일 경로 (미지정 시 ops/public-deny.txt)

set -euo pipefail

usage() {
    printf 'Usage: %s [-m <message>] <public-clone-dir>\n' "$0" >&2
    exit "${1:-2}"
}

COMMIT_MSG=""
CLONE_INPUT=""

while [ "$#" -gt 0 ]; do
    case "$1" in
        -m|--message)
            if [ "$#" -lt 2 ] || [ -z "$2" ]; then
                printf 'error: %s requires a non-empty commit message\n' "$1" >&2
                usage 2
            fi
            COMMIT_MSG="$2"
            shift 2
            ;;
        --message=*)
            COMMIT_MSG="${1#--message=}"
            if [ -z "$COMMIT_MSG" ]; then
                printf 'error: --message requires a non-empty commit message\n' >&2
                usage 2
            fi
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
            if [ -n "$CLONE_INPUT" ]; then
                usage 2
            fi
            CLONE_INPUT="$1"
            shift
            ;;
    esac
done

if [ "$#" -gt 0 ]; then
    if [ -n "$CLONE_INPUT" ] || [ "$#" -ne 1 ]; then
        usage 2
    fi
    CLONE_INPUT="$1"
fi

if [ -z "$CLONE_INPUT" ]; then
    usage 2
fi

SCRIPT_DIR=$(CDPATH='' cd -- "$(dirname -- "$0")" && pwd)
REPO_ROOT=$(CDPATH='' cd -- "$SCRIPT_DIR/.." && pwd)

if [ ! -d "$CLONE_INPUT" ]; then
    printf 'error: public clone directory does not exist: %s\n' "$CLONE_INPUT" >&2
    exit 1
fi

CLONE_DIR=$(CDPATH='' cd -- "$CLONE_INPUT" && pwd)

if [ "$CLONE_DIR" = "$REPO_ROOT" ]; then
    printf 'error: public clone directory must not be the private repository itself\n' >&2
    exit 1
fi

if [ ! -e "$CLONE_DIR/.git" ]; then
    printf 'error: not a git repository root: %s\n' "$CLONE_DIR" >&2
    exit 1
fi

IS_WORKTREE=$(cd "$CLONE_DIR" && git rev-parse --is-inside-work-tree 2>/dev/null || true)
if [ "$IS_WORKTREE" != "true" ]; then
    printf 'error: not a git working tree: %s\n' "$CLONE_DIR" >&2
    exit 1
fi

BRANCH=$(cd "$CLONE_DIR" && git symbolic-ref --quiet --short HEAD || true)
if [ "$BRANCH" != "main" ]; then
    printf 'error: public clone must be on branch main (currently: %s)\n' "${BRANCH:-detached HEAD}" >&2
    exit 1
fi

DIRTY=$(cd "$CLONE_DIR" && git status --porcelain)
if [ -n "$DIRTY" ]; then
    printf 'error: public clone working tree is not clean:\n%s\n' "$DIRTY" >&2
    exit 1
fi

# 작성자 파싱 ("Name <email>")
AUTHOR_RAW="${CCWATCH_PUBLIC_AUTHOR:-ccwatch maintainers <noreply@example.com>}"
case "$AUTHOR_RAW" in
    *" <"*">" )
        AUTHOR_NAME="${AUTHOR_RAW% <*}"
        AUTHOR_EMAIL="${AUTHOR_RAW##*<}"
        AUTHOR_EMAIL="${AUTHOR_EMAIL%>}"
        ;;
    *)
        printf 'error: CCWATCH_PUBLIC_AUTHOR must be in "Name <email>" format: %s\n' "$AUTHOR_RAW" >&2
        exit 2
        ;;
esac

if [ -z "$AUTHOR_NAME" ] || [ -z "$AUTHOR_EMAIL" ]; then
    printf 'error: CCWATCH_PUBLIC_AUTHOR has empty name or email: %s\n' "$AUTHOR_RAW" >&2
    exit 2
fi

if [ -z "$COMMIT_MSG" ]; then
    SHORT_SHA=$(cd "$REPO_ROOT" && git rev-parse --short HEAD)
    COMMIT_MSG="Sync from private repo $SHORT_SHA"
fi

TMP_DIR=$(mktemp -d "${TMPDIR:-/tmp}/ccwatch-sync-public.XXXXXX")
cleanup() {
    if [ -n "${TMP_DIR:-}" ] && [ -d "$TMP_DIR" ]; then
        rm -rf "$TMP_DIR"
    fi
}
trap cleanup EXIT

# 내보내기 + check-public.sh 실행 (실패 시 클론을 건드리지 않고 종료)
bash "$SCRIPT_DIR/export-public.sh" --no-git "$TMP_DIR"

# 임시 트리를 공개 클론에 미러링 (.git 은 절대 건드리지 않음)
if command -v rsync >/dev/null 2>&1; then
    rsync -a --delete --exclude='/.git' "$TMP_DIR/" "$CLONE_DIR/"
else
    find "$CLONE_DIR" -mindepth 1 -maxdepth 1 ! -name .git -exec rm -rf {} +
    cp -PpR "$TMP_DIR/." "$CLONE_DIR/"
fi

STATUS_SUMMARY=$(cd "$CLONE_DIR" && git status --short)
if [ -z "$STATUS_SUMMARY" ]; then
    printf 'sync-public: no changes in %s (nothing to commit)\n' "$CLONE_DIR"
    exit 0
fi

printf 'sync-public: changes in %s:\n%s\n' "$CLONE_DIR" "$STATUS_SUMMARY"

(
    cd "$CLONE_DIR"
    git add -A
    GIT_AUTHOR_NAME="$AUTHOR_NAME" \
    GIT_AUTHOR_EMAIL="$AUTHOR_EMAIL" \
    GIT_COMMITTER_NAME="$AUTHOR_NAME" \
    GIT_COMMITTER_EMAIL="$AUTHOR_EMAIL" \
    git commit -q --no-gpg-sign -m "$COMMIT_MSG"
)

NEW_COMMIT=$(cd "$CLONE_DIR" && git log -1 --oneline)
printf 'sync-public: committed %s\n' "$NEW_COMMIT"
printf 'sync-public: review and push manually:\n'
printf '  git -C %s log -1 --stat\n' "$CLONE_DIR"
printf '  git -C %s push origin main\n' "$CLONE_DIR"

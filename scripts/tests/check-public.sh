#!/usr/bin/env bash
# scripts/check-public.sh 스모크 테스트 (긍정/부정 사례).
#
# 사용법:
#   bash scripts/tests/check-public.sh
#
# 동작:
#   1. 내장 일반 패턴(tailnet IP, RFC 1918 IP, 이메일, 홈 경로, 토큰 모양)과
#      사용자 정의 deny 파일(CCWATCH_DENY_FILE)의 허용·차단 동작을 검사합니다.
#   2. 비공개 작업 저장소에 ops/public-deny.txt 와 ops/check-public-ops-test.sh 가
#      있으면 운영 고유 금지 목록 스모크 테스트도 함께 실행합니다.
#
# 이 파일 자체는 공개 저장소에 포함되므로 리터럴 금지 문자열을 직접 적지 않습니다.

set -euo pipefail

SCRIPT_DIR=$(CDPATH='' cd -- "$(dirname -- "$0")" && pwd)
REPO_ROOT=$(CDPATH='' cd -- "$SCRIPT_DIR/../.." && pwd)
CHECK_SCRIPT="$REPO_ROOT/scripts/check-public.sh"

TMP_ROOT=$(mktemp -d "${TMPDIR:-/tmp}/ccwatch-check-public-test.XXXXXX")
trap 'rm -rf "$TMP_ROOT"' EXIT

PASS_COUNT=0
FAIL_COUNT=0
CASE_SEQ=0

run_case() {
    local expect="$1"   # pass | fail
    local label="$2"
    local deny_file="$3"
    local content="$4"

    CASE_SEQ=$((CASE_SEQ + 1))
    local case_dir="$TMP_ROOT/case-$CASE_SEQ"
    mkdir -p "$case_dir"
    printf '%s\n' "$content" > "$case_dir/sample.txt"

    local out=""
    local rc=0
    set +e
    out=$(CCWATCH_DENY_FILE="$deny_file" bash "$CHECK_SCRIPT" "$case_dir" 2>&1)
    rc=$?
    set -e

    if [ "$expect" = "pass" ]; then
        if [ "$rc" -eq 0 ]; then
            PASS_COUNT=$((PASS_COUNT + 1))
        else
            FAIL_COUNT=$((FAIL_COUNT + 1))
            printf 'FAIL [expected pass, got rc=%d]: %s\n  output: %s\n' "$rc" "$label" "$out" >&2
        fi
    else
        if [ "$rc" -ne 0 ]; then
            PASS_COUNT=$((PASS_COUNT + 1))
        else
            FAIL_COUNT=$((FAIL_COUNT + 1))
            printf 'FAIL [expected fail, got rc=0]: %s\n' "$label" >&2
        fi
    fi
}

# ---- 1. 내장 일반 패턴 (CCWATCH_DENY_FILE 비움) ----

run_case pass "example tailnet IP 100.64.0.10" "" "hub = http://100.64.0.10:7878"
run_case fail "real tailnet IP" "" "$(printf 'hub = http://100.64.%d.%d:7878' 0 3)"
run_case pass "example rfc1918 IP 10.0.0.20" "" "addr = 10.0.0.20"
run_case fail "non-example rfc1918 IP" "" "$(printf 'addr = 10.%d.1.5' 20)"
run_case pass "example email" "" "ccwatch maintainers <noreply@example.com>"
run_case fail "non-example email" "" "$(printf '%s@%s.org' 'person' 'corp-mail')"
run_case pass "example home path /Users/alice" "" "cwd = /Users/alice/project-a"
run_case fail "non-example home path" "" "$(printf 'cwd = /%s/%s/work' 'Users' 'someone')"
run_case pass "dummy repeated hex" "" "sha = deadbeefdeadbeefdeadbeefdeadbeefdeadbeef"
run_case fail "40-char hex token" "" "$(printf 'tok = %s%s' '0123456789abcdef0123' '456789abcdef01234567')"

# ---- 2. 사용자 정의 deny 파일 (저장소 슬러그 허용 / 그 외 차단 패턴) ----

SYNTH_DENY="$TMP_ROOT/synth-deny.txt"
cat > "$SYNTH_DENY" <<'EOF'
# 합성 테스트용: octocat/ccwatch 슬러그만 허용하고 그 밖의 octocat 은 차단
[[:alnum:]_.-]octocat
(/users/|/home/)octocat
octocat($|[^/])
octocat/($|[^c])
octocat/c($|[^c])
octocat/cc($|[^w])
octocat/ccw($|[^a])
octocat/ccwa($|[^t])
octocat/ccwat($|[^c])
octocat/ccwatc($|[^h])
octocat/ccwatch[[:alnum:]_-]
EOF

run_case pass "custom deny: bare repo slug" "$SYNTH_DENY" "repo = octocat/ccwatch"
run_case pass "custom deny: github URL" "$SYNTH_DENY" "https://github.com/octocat/ccwatch/releases/latest/download/ccwatch"
run_case pass "custom deny: raw URL" "$SYNTH_DENY" "https://raw.githubusercontent.com/octocat/ccwatch/main/deploy/install.sh"
run_case pass "custom deny: slug twice on same line" "$SYNTH_DENY" "octocat/ccwatch and https://github.com/octocat/ccwatch"
run_case fail "custom deny: home path" "$SYNTH_DENY" "$(printf '/%s/%s/ccwatch' 'Users' 'octocat')"
run_case fail "custom deny: email with account" "$SYNTH_DENY" "octocat@example.com"
run_case fail "custom deny: hyphenated server alias" "$SYNTH_DENY" "srv-octocat"
run_case fail "custom deny: bare account" "$SYNTH_DENY" "maintainer: octocat"
run_case fail "custom deny: other repo" "$SYNTH_DENY" "https://github.com/octocat/private-ops"
run_case fail "custom deny: repo prefix suffix" "$SYNTH_DENY" "https://github.com/octocat/ccwatch-private"
run_case fail "custom deny: slug and bare account on same line" "$SYNTH_DENY" "github.com/octocat/ccwatch by octocat"

# ---- 3. 비공개 저장소의 ops/public-deny.txt 스모크 테스트 (존재 시) ----

OPS_TEST="$REPO_ROOT/ops/check-public-ops-test.sh"
if [ -f "$REPO_ROOT/ops/public-deny.txt" ] && [ -f "$OPS_TEST" ]; then
    # shellcheck source=/dev/null
    . "$OPS_TEST"
fi

if [ "$FAIL_COUNT" -ne 0 ]; then
    printf 'check-public smoke test: %d passed, %d FAILED\n' "$PASS_COUNT" "$FAIL_COUNT" >&2
    exit 1
fi

printf 'check-public smoke test: %d passed, 0 failed\n' "$PASS_COUNT"

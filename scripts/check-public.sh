#!/usr/bin/env bash
# 공개 저장소 유출 검사 스크립트.
#
# 사용법:
#   scripts/check-public.sh <대상 디렉터리>
#   CCWATCH_DENY_FILE=ops/public-deny.txt scripts/check-public.sh <대상 디렉터리>
#
# 동작:
#   - <대상 디렉터리> 아래의 모든 일반 파일을 검사합니다(.git, 빌드 출력 target/, node_modules 는 건너뜁니다).
#   - 바이너리 파일은 내용을 검사하지 않고 stderr에 목록만 남긴 뒤 건너뜁니다.
#   - 금지 패턴에 걸린 줄마다 `상대경로:줄번호:패턴` 형식으로 stdout에 출력합니다.
#   - 하나라도 걸리면 종료 코드 1, 깨끗하면 0을 돌려줍니다.
#
# 내장 일반 패턴과 예외 규칙:
#   1) tailnet-ip: 100.64.0.0/10 (CGNAT / Tailscale 대역)
#      - 예외: 문서 예시 대역 100.64.0.10..100.64.0.19, CIDR 표기 100.64.0.0/10
#   2) rfc1918-ip: RFC 1918 사설 주소 (10.0.0.0/8, 172.16.0.0/12, 192.168.0.0/16)
#      - 예외: 예시 대역 10.0.0.x (10.0.0.0..10.0.0.255), 192.168.0.x (192.168.0.0..192.168.0.255),
#              CIDR 표기 10.0.0.0/8 · 172.16.0.0/12 · 192.168.0.0/16
#   3) email: 이메일 주소 모양
#      - 예외: example.com · example.org · example.net (하위 도메인 포함), noreply@anthropic.com
#   4) home-path: /Users/<이름> 및 /home/<이름>
#      - 예외: alice · bob · user, macOS 공용 디렉터리 /Users/Shared
#   5) token-like:
#      - 40자 이상 16진수 문자열(long-hex)
#        * 예외: SHA256SUMS 파일, Cargo.lock의 `checksum = "<64hex>"` 줄,
#                tests/golden/ 아래 골든 픽스처,
#                단일 문자 반복(aaaa…)·deadbeef 반복 더미,
#                `check-public: allow-test-vector` 주석이 붙은 표준 암호 시험 벡터 줄
#      - 알려진 비밀 접두사(sk-…, ghp_…, github_pat_…, AKIA…, xox?-)
#        * 예외: `check-public: allow-test-vector` 주석 줄 또는
#                가림 시험용 고정 더미(abcdefghijklmnopqrstuvwxyz / EXAMPLE / 1234567890-abcdefghij)
#   6) 운영 고유 패턴 파일: CCWATCH_DENY_FILE 환경 변수가 지정한 파일, 미지정이면
#      `<저장소>/ops/public-deny.txt`가 존재할 때만 추가로 읽습니다(한 줄에 ERE 하나, `#` 주석).

set -euo pipefail

usage() {
    printf 'Usage: %s <dir>\n' "$0" >&2
    exit 2
}

if [ "$#" -ne 1 ]; then
    usage
fi

TARGET_INPUT="$1"
if [ ! -d "$TARGET_INPUT" ]; then
    printf 'error: not a directory: %s\n' "$TARGET_INPUT" >&2
    exit 2
fi

SCRIPT_DIR=$(CDPATH='' cd -- "$(dirname -- "$0")" && pwd)
TARGET_DIR=$(CDPATH='' cd -- "$TARGET_INPUT" && pwd)
DEFAULT_DENY="$SCRIPT_DIR/../ops/public-deny.txt"

DENY_FILE=""
if [ "${CCWATCH_DENY_FILE+set}" = "set" ]; then
    if [ -n "$CCWATCH_DENY_FILE" ]; then
        if [ ! -f "$CCWATCH_DENY_FILE" ]; then
            printf 'error: CCWATCH_DENY_FILE does not exist: %s\n' "$CCWATCH_DENY_FILE" >&2
            exit 2
        fi
        DENY_FILE=$(CDPATH='' cd -- "$(dirname -- "$CCWATCH_DENY_FILE")" && pwd)/$(basename -- "$CCWATCH_DENY_FILE")
    fi
elif [ -f "$DEFAULT_DENY" ]; then
    DENY_FILE=$(CDPATH='' cd -- "$(dirname -- "$DEFAULT_DENY")" && pwd)/$(basename -- "$DEFAULT_DENY")
fi

# 텍스트 파일과 바이너리 파일을 나눕니다(.git 제외).
TEXT_FILES=()
BINARY_FILES=()
TOTAL_FILES=0

while IFS= read -r -d '' file; do
    # deny 파일 자체를 검사 대상 안에 두고 돌리는 경우 자기 자신을 건너뜁니다.
    if [ -n "$DENY_FILE" ] && [ "$file" = "$DENY_FILE" ]; then
        continue
    fi
    TOTAL_FILES=$((TOTAL_FILES + 1))
    rel="${file#"$TARGET_DIR/"}"
    if [ ! -s "$file" ]; then
        continue
    fi
    # NUL 바이트가 없는 일반 텍스트만 검사합니다(macOS/Linux 공통).
    if LC_ALL=C grep -Iq . "$file" 2>/dev/null; then
        TEXT_FILES+=("$file")
    else
        BINARY_FILES+=("$rel")
    fi
done < <(find "$TARGET_DIR" \( -path "$TARGET_DIR/.git" -o -path "$TARGET_DIR/target" -o -name node_modules \) -prune -o -type f -print0 | LC_ALL=C sort -z)

if [ "${#BINARY_FILES[@]}" -gt 0 ]; then
    for rel in "${BINARY_FILES[@]}"; do
        printf 'skipped binary: %s\n' "$rel" >&2
    done
fi

if [ "${#TEXT_FILES[@]}" -eq 0 ]; then
    exit 0
fi

# awk 프로그램 하나로 모든 텍스트 파일을 훑습니다.
# macOS BSD awk 와 GNU awk 모두에서 동작하는 POSIX ERE 와 문자열 연산만 씁니다.
AWK_SCRIPT='
BEGIN {
    deny_count = 0
    hits = 0
    if (deny_file != "") {
        while ((getline dline < deny_file) > 0) {
            sub(/\r$/, "", dline)
            if (dline ~ /^[[:space:]]*$/ || dline ~ /^[[:space:]]*#/) {
                continue
            }
            deny_count++
            deny_raw[deny_count] = dline
            deny_re[deny_count] = tolower(dline)
        }
        close(deny_file)
    }
}

function relpath(path,    r) {
    r = path
    if (index(r, prefix) == 1) {
        r = substr(r, length(prefix) + 1)
    }
    return r
}

function is_word_char(c) {
    return (c ~ /[A-Za-z0-9_]/)
}

function is_alnum(c) {
    return (c ~ /[A-Za-z0-9]/)
}

function is_dummy_hex(tok,    ch, tmp) {
    # 단일 문자 반복 (예: aaaa..., bbbb..., 0000...)
    ch = substr(tok, 1, 1)
    tmp = tok
    if (gsub(ch, "", tmp) == length(tok)) {
        return 1
    }
    # deadbeef 반복 더미
    tmp = tolower(tok)
    gsub(/deadbeef/, "", tmp)
    if (tmp == "") {
        return 1
    }
    return 0
}

function report(rp, lineno, pat) {
    printf "%s:%d:%s\n", rp, lineno, pat
    hits++
}

function check_ips(rp, lineno, line,    rest, m, before, after, o, n, ok, i) {
    rest = line
    while (match(rest, /[0-9]+\.[0-9]+\.[0-9]+\.[0-9]+/)) {
        before = (RSTART > 1) ? substr(rest, RSTART - 1, 1) : ""
        m = substr(rest, RSTART, RLENGTH)
        after = substr(rest, RSTART + RLENGTH)
        next_ch = (length(after) > 0) ? substr(after, 1, 1) : ""
        if (before !~ /[0-9.]/ && next_ch !~ /[0-9.]/) {
            n = split(m, o, ".")
            ok = (n == 4)
            for (i = 1; i <= 4 && ok; i++) {
                if (o[i] + 0 > 255) {
                    ok = 0
                }
            }
            if (ok) {
                o1 = o[1] + 0; o2 = o[2] + 0; o3 = o[3] + 0; o4 = o[4] + 0
                # 1) Tailnet 100.64.0.0/10
                if (o1 == 100 && o2 >= 64 && o2 <= 127) {
                    if ((o2 == 64 && o3 == 0 && o4 >= 10 && o4 <= 19) ||
                        (o2 == 64 && o3 == 0 && o4 == 0 && after ~ /^\/10([^0-9]|$)/)) {
                        # 문서화된 예시 범위 또는 CIDR 표기
                    } else {
                        report(rp, lineno, "tailnet-ip(" m ")")
                    }
                }
                # 2) RFC 1918 사설 대역
                else if (o1 == 10) {
                    if (o2 == 0 && o3 == 0) {
                        # 10.0.0.x 예시 및 10.0.0.0/8 CIDR 허용
                    } else {
                        report(rp, lineno, "rfc1918-ip(" m ")")
                    }
                } else if (o1 == 192 && o2 == 168) {
                    if (o3 == 0) {
                        # 192.168.0.x 예시 및 192.168.0.0/16 CIDR 허용
                    } else {
                        report(rp, lineno, "rfc1918-ip(" m ")")
                    }
                } else if (o1 == 172 && o2 >= 16 && o2 <= 31) {
                    if (o2 == 16 && o3 == 0 && o4 == 0 && after ~ /^\/12([^0-9]|$)/) {
                        # 172.16.0.0/12 CIDR 표기 허용
                    } else {
                        report(rp, lineno, "rfc1918-ip(" m ")")
                    }
                }
            }
        }
        rest = after
    }
}

function check_emails(rp, lineno, line,    rest, m, lm, atpos, dom, after, before) {
    rest = line
    while (match(rest, /[A-Za-z0-9._%+-]+@[A-Za-z0-9-]+(\.[A-Za-z0-9-]+)*\.[A-Za-z][A-Za-z]+/)) {
        before = (RSTART > 1) ? substr(rest, RSTART - 1, 1) : ""
        m = substr(rest, RSTART, RLENGTH)
        after = substr(rest, RSTART + RLENGTH)
        next_ch = (length(after) > 0) ? substr(after, 1, 1) : ""
        if (before !~ /[A-Za-z0-9._%+-]/ && next_ch !~ /[A-Za-z0-9_-]/) {
            lm = tolower(m)
            atpos = index(lm, "@")
            dom = substr(lm, atpos + 1)
            if (lm == "noreply@anthropic.com" ||
                dom == "example.com" || dom ~ /\.example\.com$/ ||
                dom == "example.org" || dom ~ /\.example\.org$/ ||
                dom == "example.net" || dom ~ /\.example\.net$/) {
                # 허용된 예시·공식 주소
            } else {
                report(rp, lineno, "email(" m ")")
            }
        }
        rest = after
    }
}

function check_home_paths(rp, lineno, line,    rest, m, root, uname, after) {
    rest = line
    while (match(rest, /(\/Users\/|\/home\/)[A-Za-z0-9._-]+/)) {
        m = substr(rest, RSTART, RLENGTH)
        after = substr(rest, RSTART + RLENGTH)
        if (index(m, "/Users/") == 1) {
            root = "/Users/"
            uname = substr(m, 8)
        } else {
            root = "/home/"
            uname = substr(m, 7)
        }
        if (uname == "alice" || uname == "bob" || uname == "user" ||
            (root == "/Users/" && uname == "Shared")) {
            # 허용된 예시 사용자 또는 macOS 공용 디렉터리
        } else {
            report(rp, lineno, "home-path(" m ")")
        }
        rest = after
    }
}

function check_tokens(rp, lineno, line,    is_exempt_hex_file, allow_vec, rest, before, after, m, next_ch) {
    allow_vec = (index(line, "check-public: allow-test-vector") > 0)
    is_exempt_hex_file = (rp ~ /(^|\/)SHA256SUMS$/ || rp ~ /(^|\/)tests\/golden\//)

    # 5a) 40자 이상 16진수 문자열
    if (!is_exempt_hex_file && !allow_vec) {
        if (!(rp == "Cargo.lock" && line ~ /^checksum = "[0-9a-f]+"$/)) {
            rest = line
            while (match(rest, /[0-9a-fA-F]+/)) {
                before = (RSTART > 1) ? substr(rest, RSTART - 1, 1) : ""
                m = substr(rest, RSTART, RLENGTH)
                after = substr(rest, RSTART + RLENGTH)
                next_ch = (length(after) > 0) ? substr(after, 1, 1) : ""
                if (RLENGTH >= 40 && !is_alnum(before) && !is_alnum(next_ch)) {
                    if (!is_dummy_hex(m)) {
                        report(rp, lineno, "token-like(long-hex:" RLENGTH ")")
                    }
                }
                rest = after
            }
        }
    }

    # 5b) 알려진 비밀 키 접두사
    if (!allow_vec) {
        rest = line
        while (match(rest, /(ghp_[A-Za-z0-9]{20,}|github_pat_[A-Za-z0-9_]{20,}|AKIA[0-9A-Z]{16}|xox[baprs]-[A-Za-z0-9-]{10,}|sk-[A-Za-z0-9_-]{20,})/)) {
            m = substr(rest, RSTART, RLENGTH)
            after = substr(rest, RSTART + RLENGTH)
            if (index(m, "abcdefghijklmnopqrstuvwxyz") > 0 ||
                index(m, "EXAMPLE") > 0 ||
                index(m, "1234567890-abcdefghij") > 0) {
                # 가림 기능 시험용 고정 더미 값
            } else {
                report(rp, lineno, "token-like(" substr(m, 1, 8) "...)")
            }
            rest = after
        }
    }
}

{
    rp = relpath(FILENAME)
    line = $0
    sub(/\r$/, "", line)

    check_ips(rp, FNR, line)
    check_emails(rp, FNR, line)
    check_home_paths(rp, FNR, line)
    check_tokens(rp, FNR, line)

    if (deny_count > 0) {
        lline = tolower(line)
        for (i = 1; i <= deny_count; i++) {
            if (lline ~ deny_re[i]) {
                report(rp, FNR, "deny:" deny_raw[i])
            }
        }
    }
}

END {
    if (hits > 0) {
        exit 1
    }
}
'

set +e
LC_ALL=C awk -v prefix="$TARGET_DIR/" -v deny_file="$DENY_FILE" "$AWK_SCRIPT" "${TEXT_FILES[@]}"
RC=$?
set -e

if [ "$RC" -ne 0 ]; then
    exit 1
fi
exit 0

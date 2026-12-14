#!/usr/bin/env bash
# ccwatch hub 외부 감시(watchdog) 스크립트입니다.
#
# 별도의 소형 Linux 서버(systemd --user 타이머)에서 1분마다 실행되어
# ccwatch hub의 /healthz 응답을 점검하고, 연속 실패 시 원인을 분류하여
# Mattermost 웹훅 및 ntfy로 알림을 보냅니다.
#
# 종료 코드:
#   0: 정상 실행 (hub 장애 감지 포함 — systemd 유닛 실패로 처리하지 않습니다)
#   1: --test-alert 전송 실패 또는 실행 중 내부 오류
#   2: 설정 파일 또는 CLI 옵션 오류

set -euo pipefail
umask 077

# ---- 기본 경로 및 플래그 ----
CONFIG_FILE="${HOME}/.config/ccwatch-watchdog/env"
STATE_FILE="${HOME}/.local/state/ccwatch-watchdog/state"
VERBOSE=0
DRY_RUN=0
TEST_ALERT=0
SHOW_STATUS=0

# ---- 설정값 (기본값) ----
HUB_URL=""
MM_PING_URL=""
MM_WEBHOOK_URL=""
NTFY_URL=""
NTFY_TOKEN=""
INTERNET_CHECK_URL="https://ntfy.sh/"
CHECK_TIMEOUT="5"
FAIL_THRESHOLD="3"
REMIND_MINUTES="60"
LABEL="ccwatch hub"

# ---- 상태값 ----
STATE_FAILS=0
STATE_ALERTING=0
STATE_SINCE_EPOCH=0
STATE_FIRST_FAIL_EPOCH=0
STATE_LAST_ALERT_EPOCH=0
STATE_LAST_KIND=""

# ---- 전송 결과 집계 ----
LAST_SEND_OK_COUNT=0
LAST_SEND_ATTEMPTED=0
LAST_SEND_SUMMARY="none"

usage() {
    cat <<'EOF'
사용법: ccwatch-watchdog.sh [옵션]

ccwatch hub의 /healthz 상태를 1회 점검하고 필요 시 ntfy 및 Mattermost로 알림을 보냅니다.

옵션:
  --config PATH   설정 파일 경로를 지정합니다 (기본: ~/.config/ccwatch-watchdog/env).
  --state PATH    상태 파일 경로를 지정합니다 (기본: ~/.local/state/ccwatch-watchdog/state).
  --verbose       정상 상태에서도 점검 로그를 출력합니다.
  --dry-run       실제 알림을 전송하지 않고 마스킹된 예정 내용만 출력합니다 (상태 파일 미변경).
  --test-alert    설정된 모든 채널에 시험 알림을 1회 전송하고 결과를 출력합니다 (상태 파일 미변경).
  --status        현재 저장된 감시 상태를 사람이 읽기 쉬운 형식으로 출력합니다.
  -h, --help      이 도움말을 출력합니다.
EOF
}

config_error() {
    printf '[ccwatch-watchdog] 설정 오류: %s\n' "$*" >&2
    exit 2
}

trim_ws() {
    local s="$1"
    s="${s#"${s%%[![:space:]]*}"}"
    s="${s%"${s##*[![:space:]]}"}"
    printf '%s' "$s"
}

is_nonneg_int() {
    case "$1" in
        ''|*[!0-9]*)
            return 1
            ;;
        *)
            return 0
            ;;
    esac
}

is_pos_int() {
    case "$1" in
        ''|0|*[!0-9]*)
            return 1
            ;;
        *)
            return 0
            ;;
    esac
}

validate_http_url() {
    local key_name="$1"
    local url_val="$2"
    case "$url_val" in
        http://?*|https://?*)
            case "$url_val" in
                *[[:space:]]*)
                    config_error "${key_name}에 공백 문자가 포함되어 있습니다."
                    ;;
            esac
            ;;
        *)
            config_error "${key_name}은(는) http:// 또는 https://로 시작해야 합니다."
            ;;
    esac
}

# 비밀 URL을 로그에 노출하지 않기 위해 스킴·호스트만 남기고 마스킹합니다.
mask_url() {
    local url="$1"
    if [ -z "$url" ]; then
        printf '미설정'
        return 0
    fi
    local scheme="${url%%://*}"
    local rest="${url#*://}"
    local host="${rest%%/*}"
    printf '%s://%s/***' "$scheme" "$host"
}

now_epoch() {
    if [ -n "${WATCHDOG_NOW_EPOCH:-}" ]; then
        if is_nonneg_int "$WATCHDOG_NOW_EPOCH"; then
            printf '%s' "$WATCHDOG_NOW_EPOCH"
            return 0
        fi
        config_error "WATCHDOG_NOW_EPOCH는 0 이상의 정수여야 합니다."
    fi
    date +%s
}

format_epoch_iso() {
    local epoch="$1"
    if date -u -d "@${epoch}" '+%Y-%m-%dT%H:%M:%SZ' 2>/dev/null; then
        return 0
    fi
    if date -u -r "${epoch}" '+%Y-%m-%dT%H:%M:%SZ' 2>/dev/null; then
        return 0
    fi
    printf '%s' "$epoch"
}

format_epoch_human() {
    local epoch="$1"
    if ! is_pos_int "$epoch"; then
        printf '없음'
        return 0
    fi
    if date -u -d "@${epoch}" '+%Y-%m-%d %H:%M:%S UTC' 2>/dev/null; then
        return 0
    fi
    if date -u -r "${epoch}" '+%Y-%m-%d %H:%M:%S UTC' 2>/dev/null; then
        return 0
    fi
    printf '%s' "$epoch"
}

kind_to_ko() {
    case "$1" in
        hub-process)
            printf 'hub 프로세스'
            ;;
        vm-or-path)
            printf 'VM 또는 tailnet 경로'
            ;;
        watchdog-network)
            printf '감시 서버 네트워크'
            ;;
        *)
            printf '알 수 없음'
            ;;
    esac
}

elapsed_minutes() {
    local start_epoch="$1"
    local current_epoch="$2"
    local diff=0
    if [ "$start_epoch" -gt 0 ] && [ "$current_epoch" -gt "$start_epoch" ]; then
        diff=$(( current_epoch - start_epoch ))
    fi
    local mins=$(( (diff + 30) / 60 ))
    if [ "$mins" -lt 1 ]; then
        mins=1
    fi
    printf '%s' "$mins"
}

json_escape() {
    local s="$1"
    s="${s//\\/\\\\}"
    s="${s//\"/\\\"}"
    s="${s//$'\n'/\\n}"
    s="${s//$'\r'/\\r}"
    s="${s//$'\t'/\\t}"
    printf '%s' "$s"
}

# 설정 파일을 source하지 않고 알려진 KEY=VALUE 줄만 안전하게 파싱합니다.
load_config() {
    local path="$1"
    if [ ! -f "$path" ]; then
        config_error "설정 파일을 찾을 수 없습니다: ${path}"
    fi
    if [ ! -r "$path" ]; then
        config_error "설정 파일을 읽을 수 없습니다: ${path}"
    fi

    local line_no=0
    local raw_line line key val first_ch last_ch
    while IFS= read -r raw_line || [ -n "$raw_line" ]; do
        line_no=$(( line_no + 1 ))
        line="${raw_line%$'\r'}"
        line="$(trim_ws "$line")"

        if [ -z "$line" ]; then
            continue
        fi
        case "$line" in
            \#*)
                continue
                ;;
            *=*)
                ;;
            *)
                config_error "줄 ${line_no}: KEY=VALUE 형식이 아닙니다."
                ;;
        esac

        key="$(trim_ws "${line%%=*}")"
        val="$(trim_ws "${line#*=}")"

        if [ "${#val}" -ge 2 ]; then
            first_ch="${val:0:1}"
            last_ch="${val: -1}"
            if [ "$first_ch" = '"' ] && [ "$last_ch" = '"' ]; then
                val="${val#\"}"
                val="${val%\"}"
            elif [ "$first_ch" = "'" ] && [ "$last_ch" = "'" ]; then
                val="${val#\'}"
                val="${val%\'}"
            fi
        fi

        case "$key" in
            HUB_URL)
                HUB_URL="$val"
                ;;
            MM_PING_URL)
                MM_PING_URL="$val"
                ;;
            MM_WEBHOOK_URL)
                MM_WEBHOOK_URL="$val"
                ;;
            NTFY_URL)
                NTFY_URL="$val"
                ;;
            NTFY_TOKEN)
                NTFY_TOKEN="$val"
                ;;
            INTERNET_CHECK_URL)
                if [ -n "$val" ]; then
                    INTERNET_CHECK_URL="$val"
                fi
                ;;
            CHECK_TIMEOUT)
                CHECK_TIMEOUT="$val"
                ;;
            FAIL_THRESHOLD)
                FAIL_THRESHOLD="$val"
                ;;
            REMIND_MINUTES)
                REMIND_MINUTES="$val"
                ;;
            LABEL)
                if [ -n "$val" ]; then
                    LABEL="$val"
                fi
                ;;
            *)
                config_error "줄 ${line_no}: 알 수 없는 설정 키입니다: ${key}"
                ;;
        esac
    done < "$path"

    if [ -z "$HUB_URL" ]; then
        config_error "필수 설정 키 HUB_URL이 설정되지 않았습니다."
    fi
    validate_http_url "HUB_URL" "$HUB_URL"
    HUB_URL="${HUB_URL%/}"

    if [ -n "$MM_PING_URL" ]; then
        validate_http_url "MM_PING_URL" "$MM_PING_URL"
    fi
    if [ -n "$MM_WEBHOOK_URL" ]; then
        validate_http_url "MM_WEBHOOK_URL" "$MM_WEBHOOK_URL"
    fi
    if [ -n "$NTFY_URL" ]; then
        validate_http_url "NTFY_URL" "$NTFY_URL"
    fi
    validate_http_url "INTERNET_CHECK_URL" "$INTERNET_CHECK_URL"

    if ! is_pos_int "$CHECK_TIMEOUT"; then
        config_error "CHECK_TIMEOUT은 양의 정수여야 합니다."
    fi
    if ! is_pos_int "$FAIL_THRESHOLD"; then
        config_error "FAIL_THRESHOLD는 양의 정수여야 합니다."
    fi
    if ! is_pos_int "$REMIND_MINUTES"; then
        config_error "REMIND_MINUTES는 양의 정수여야 합니다."
    fi
}

load_state() {
    local path="$1"
    STATE_FAILS=0
    STATE_ALERTING=0
    STATE_SINCE_EPOCH=0
    STATE_FIRST_FAIL_EPOCH=0
    STATE_LAST_ALERT_EPOCH=0
    STATE_LAST_KIND=""

    if [ ! -f "$path" ]; then
        return 0
    fi

    local raw_line line key val
    while IFS= read -r raw_line || [ -n "$raw_line" ]; do
        line="${raw_line%$'\r'}"
        case "$line" in
            ''|\#*)
                continue
                ;;
            *=*)
                ;;
            *)
                continue
                ;;
        esac
        key="${line%%=*}"
        val="${line#*=}"
        case "$key" in
            fails)
                if is_nonneg_int "$val"; then
                    STATE_FAILS="$val"
                fi
                ;;
            alerting)
                if [ "$val" = "0" ] || [ "$val" = "1" ]; then
                    STATE_ALERTING="$val"
                fi
                ;;
            since_epoch)
                if is_nonneg_int "$val"; then
                    STATE_SINCE_EPOCH="$val"
                fi
                ;;
            first_fail_epoch)
                if is_nonneg_int "$val"; then
                    STATE_FIRST_FAIL_EPOCH="$val"
                fi
                ;;
            last_alert_epoch)
                if is_nonneg_int "$val"; then
                    STATE_LAST_ALERT_EPOCH="$val"
                fi
                ;;
            last_kind)
                case "$val" in
                    ''|hub-process|vm-or-path|watchdog-network)
                        STATE_LAST_KIND="$val"
                        ;;
                esac
                ;;
        esac
    done < "$path"
}

save_state() {
    local path="$1"
    if [ "$DRY_RUN" -eq 1 ]; then
        return 0
    fi

    local dir
    dir="$(dirname -- "$path")"
    mkdir -p "$dir"
    chmod 0700 "$dir"

    local tmp_file
    tmp_file="$(mktemp "${dir}/.state.tmp.XXXXXX")"
    if ! {
        printf 'fails=%s\n' "$STATE_FAILS"
        printf 'alerting=%s\n' "$STATE_ALERTING"
        printf 'since_epoch=%s\n' "$STATE_SINCE_EPOCH"
        printf 'first_fail_epoch=%s\n' "$STATE_FIRST_FAIL_EPOCH"
        printf 'last_alert_epoch=%s\n' "$STATE_LAST_ALERT_EPOCH"
        printf 'last_kind=%s\n' "$STATE_LAST_KIND"
    } > "$tmp_file"; then
        rm -f "$tmp_file"
        return 1
    fi
    chmod 0600 "$tmp_file"
    mv -f "$tmp_file" "$path"
}

check_http_200() {
    local url="$1"
    local code=""
    if code="$(curl -fsS -m "$CHECK_TIMEOUT" -o /dev/null -w '%{http_code}' "$url" 2>/dev/null)"; then
        [ "$code" = "200" ]
        return $?
    fi
    return 1
}

check_any_http() {
    local url="$1"
    local code=""
    code="$(curl -sS -m "$CHECK_TIMEOUT" -o /dev/null -w '%{http_code}' "$url" 2>/dev/null || true)"
    case "$code" in
        [1-5][0-9][0-9])
            return 0
            ;;
        *)
            return 1
            ;;
    esac
}

send_ntfy() {
    local priority="$1"
    local tags="$2"
    local msg="$3"

    if [ -z "$NTFY_URL" ]; then
        return 2
    fi
    if [ "$DRY_RUN" -eq 1 ]; then
        printf '[dry-run] would send to ntfy (%s, priority=%s, tags=%s): %s\n' \
            "$(mask_url "$NTFY_URL")" "$priority" "$tags" "$msg"
        return 0
    fi

    local -a curl_args=(
        -fsS -m 10
        -H "Title: ${LABEL}"
        -H "Priority: ${priority}"
        -H "Tags: ${tags}"
        -H "Content-Type: text/plain; charset=utf-8"
        --data-binary "$msg"
        -o /dev/null
    )
    if [ -n "$NTFY_TOKEN" ]; then
        curl_args+=(-H "Authorization: Bearer ${NTFY_TOKEN}")
    fi

    # curl 표준 오류에 비밀 URL이나 토큰이 노출되지 않도록 stderr를 버립니다.
    if curl "${curl_args[@]}" "$NTFY_URL" 2>/dev/null; then
        return 0
    fi
    return 1
}

send_mattermost() {
    local msg="$1"

    if [ -z "$MM_WEBHOOK_URL" ]; then
        return 2
    fi
    if [ "$DRY_RUN" -eq 1 ]; then
        printf '[dry-run] would send to mattermost (%s): %s\n' \
            "$(mask_url "$MM_WEBHOOK_URL")" "$msg"
        return 0
    fi

    local escaped payload
    escaped="$(json_escape "$msg")"
    payload="$(printf '{"text":"%s"}' "$escaped")"

    # curl 표준 오류에 웹훅 URL이 노출되지 않도록 stderr를 버립니다.
    if curl -fsS -m 10 \
        -H 'Content-Type: application/json' \
        --data-binary "$payload" \
        -o /dev/null \
        "$MM_WEBHOOK_URL" 2>/dev/null; then
        return 0
    fi
    return 1
}

# mode: alert | reminder | recovery
# kind: hub-process | vm-or-path | recovery
dispatch_channels() {
    local mode="$1"
    local kind="$2"
    local msg="$3"

    local priority="high"
    local tags="rotating_light"
    if [ "$mode" = "recovery" ]; then
        priority="default"
        tags="white_check_mark"
    fi

    LAST_SEND_OK_COUNT=0
    LAST_SEND_ATTEMPTED=0
    local parts=()
    local rc=0

    if [ -n "$NTFY_URL" ]; then
        LAST_SEND_ATTEMPTED=$(( LAST_SEND_ATTEMPTED + 1 ))
        set +e
        send_ntfy "$priority" "$tags" "$msg"
        rc=$?
        set -e
        if [ "$rc" -eq 0 ]; then
            LAST_SEND_OK_COUNT=$(( LAST_SEND_OK_COUNT + 1 ))
            parts+=("ntfy=ok")
        else
            parts+=("ntfy=fail")
        fi
    fi

    if [ -n "$MM_WEBHOOK_URL" ]; then
        if [ "$kind" = "vm-or-path" ]; then
            # VM 또는 경로 장애 시 Mattermost도 같은 VM에 있어 실패할 가능성이 높습니다.
            # best-effort로 시도하되 실패를 오류로 취급하지 않습니다.
            set +e
            send_mattermost "$msg"
            rc=$?
            set -e
            if [ "$rc" -eq 0 ]; then
                LAST_SEND_OK_COUNT=$(( LAST_SEND_OK_COUNT + 1 ))
                parts+=("mm=ok")
            else
                parts+=("mm=ignored_fail")
            fi
        else
            LAST_SEND_ATTEMPTED=$(( LAST_SEND_ATTEMPTED + 1 ))
            set +e
            send_mattermost "$msg"
            rc=$?
            set -e
            if [ "$rc" -eq 0 ]; then
                LAST_SEND_OK_COUNT=$(( LAST_SEND_OK_COUNT + 1 ))
                parts+=("mm=ok")
            else
                parts+=("mm=fail")
            fi
        fi
    fi

    if [ "${#parts[@]}" -eq 0 ]; then
        LAST_SEND_SUMMARY="no_channels"
    else
        local joined=""
        local item
        for item in "${parts[@]}"; do
            if [ -z "$joined" ]; then
                joined="$item"
            else
                joined="${joined},${item}"
            fi
        done
        LAST_SEND_SUMMARY="$joined"
    fi
}

run_test_alert() {
    local msg="🧪 ${LABEL} 감시 시험 알림"
    local any_configured=0
    local any_failed=0
    local rc=0

    if [ -n "$NTFY_URL" ]; then
        any_configured=1
        set +e
        send_ntfy "default" "test_tube" "$msg"
        rc=$?
        set -e
        if [ "$rc" -eq 0 ]; then
            if [ "$DRY_RUN" -eq 1 ]; then
                printf 'ntfy (%s): dry-run\n' "$(mask_url "$NTFY_URL")"
            else
                printf 'ntfy (%s): 성공\n' "$(mask_url "$NTFY_URL")"
            fi
        else
            printf 'ntfy (%s): 실패\n' "$(mask_url "$NTFY_URL")"
            any_failed=1
        fi
    else
        printf 'ntfy: 미설정\n'
    fi

    if [ -n "$MM_WEBHOOK_URL" ]; then
        any_configured=1
        set +e
        send_mattermost "$msg"
        rc=$?
        set -e
        if [ "$rc" -eq 0 ]; then
            if [ "$DRY_RUN" -eq 1 ]; then
                printf 'mattermost (%s): dry-run\n' "$(mask_url "$MM_WEBHOOK_URL")"
            else
                printf 'mattermost (%s): 성공\n' "$(mask_url "$MM_WEBHOOK_URL")"
            fi
        else
            printf 'mattermost (%s): 실패\n' "$(mask_url "$MM_WEBHOOK_URL")"
            any_failed=1
        fi
    else
        printf 'mattermost: 미설정\n'
    fi

    if [ "$any_configured" -eq 0 ]; then
        printf '오류: 설정된 알림 채널이 없습니다(NTFY_URL 또는 MM_WEBHOOK_URL 필요).\n' >&2
        return 1
    fi
    if [ "$any_failed" -ne 0 ]; then
        return 1
    fi
    return 0
}

run_status() {
    load_state "$STATE_FILE"

    local state_label="정상"
    if [ "$STATE_ALERTING" -eq 1 ]; then
        state_label="알림 중 (장애 지속)"
    elif [ "$STATE_FAILS" -gt 0 ]; then
        state_label="일시 실패 (임계치 미만)"
    fi

    local kind_display="없음"
    if [ -n "$STATE_LAST_KIND" ]; then
        kind_display="$(kind_to_ko "$STATE_LAST_KIND") (${STATE_LAST_KIND})"
    fi

    printf '대상 라벨: %s\n' "$LABEL"
    printf '상태 파일: %s\n' "$STATE_FILE"
    printf '현재 상태: %s\n' "$state_label"
    printf '연속 실패: %s / %s\n' "$STATE_FAILS" "$FAIL_THRESHOLD"
    printf '재알림 주기: %s분\n' "$REMIND_MINUTES"
    printf '최초 실패 시각: %s\n' "$(format_epoch_human "$STATE_FIRST_FAIL_EPOCH")"
    printf '알림 시작 시각: %s\n' "$(format_epoch_human "$STATE_SINCE_EPOCH")"
    printf '마지막 알림 시각: %s\n' "$(format_epoch_human "$STATE_LAST_ALERT_EPOCH")"
    printf '마지막 추정 원인: %s\n' "$kind_display"
    printf '알림 채널: ntfy=%s, mattermost=%s\n' \
        "$(mask_url "$NTFY_URL")" "$(mask_url "$MM_WEBHOOK_URL")"
}

run_check() {
    load_state "$STATE_FILE"

    local now ts
    now="$(now_epoch)"
    ts="$(format_epoch_iso "$now")"

    local hub_ok=0
    if check_http_200 "${HUB_URL}/healthz"; then
        hub_ok=1
    fi

    if [ "$hub_ok" -eq 1 ]; then
        if [ "$STATE_ALERTING" -eq 1 ]; then
            local down_min msg
            down_min="$(elapsed_minutes "$STATE_SINCE_EPOCH" "$now")"
            msg="✅ ${LABEL} 복구: 약 ${down_min}분 동안 응답 없었음"
            dispatch_channels "recovery" "recovery" "$msg"

            STATE_FAILS=0
            STATE_ALERTING=0
            STATE_SINCE_EPOCH=0
            STATE_FIRST_FAIL_EPOCH=0
            STATE_LAST_ALERT_EPOCH=0
            STATE_LAST_KIND=""
            save_state "$STATE_FILE"

            printf '%s RECOVERY label="%s" down_min=%s channels=%s\n' \
                "$ts" "$LABEL" "$down_min" "$LAST_SEND_SUMMARY"
            return 0
        fi

        if [ "$STATE_FAILS" -gt 0 ]; then
            local prev_fails="$STATE_FAILS"
            STATE_FAILS=0
            STATE_FIRST_FAIL_EPOCH=0
            STATE_LAST_KIND=""
            save_state "$STATE_FILE"

            printf '%s RECOVERED_TRANSIENT label="%s" prev_fails=%s\n' \
                "$ts" "$LABEL" "$prev_fails"
            return 0
        fi

        if [ "$VERBOSE" -eq 1 ]; then
            printf '%s OK label="%s"\n' "$ts" "$LABEL"
        fi
        return 0
    fi

    # ---- hub 응답 실패 ----
    STATE_FAILS=$(( STATE_FAILS + 1 ))
    if [ "$STATE_FIRST_FAIL_EPOCH" -eq 0 ]; then
        STATE_FIRST_FAIL_EPOCH="$now"
    fi

    local mm_ok=0
    local net_ok=0
    if [ -n "$MM_PING_URL" ] && check_http_200 "$MM_PING_URL"; then
        mm_ok=1
    fi
    if check_any_http "$INTERNET_CHECK_URL"; then
        net_ok=1
    fi

    local kind kind_ko
    if [ "$mm_ok" -eq 1 ]; then
        kind="hub-process"
    elif [ "$net_ok" -eq 1 ]; then
        kind="vm-or-path"
    else
        kind="watchdog-network"
    fi
    kind_ko="$(kind_to_ko "$kind")"
    STATE_LAST_KIND="$kind"

    # 감시 서버 자체 네트워크 단절 시에는 원격 전송을 시도하지 않고 alerting도 올리지 않습니다.
    if [ "$kind" = "watchdog-network" ]; then
        save_state "$STATE_FILE"
        printf '%s FAIL label="%s" fails=%s/%s kind=%s alerting=%s action=suppress_local_network\n' \
            "$ts" "$LABEL" "$STATE_FAILS" "$FAIL_THRESHOLD" "$kind" "$STATE_ALERTING"
        return 0
    fi

    # 최초 장애 알림 조건
    if [ "$STATE_ALERTING" -eq 0 ] && [ "$STATE_FAILS" -ge "$FAIL_THRESHOLD" ]; then
        local elapsed_min msg
        elapsed_min="$(elapsed_minutes "$STATE_FIRST_FAIL_EPOCH" "$now")"
        msg="🚨 ${LABEL} 응답 없음 (${elapsed_min}분째, 원인 추정: ${kind_ko})"
        dispatch_channels "alert" "$kind" "$msg"

        # 설정된 채널이 없거나 최소 1개 채널 전송이 성공했을 때만 alerting 상태로 전환합니다.
        # 모든 채널 전송이 실패하면 다음 주기에 다시 시도할 수 있도록 alerting=0을 유지합니다.
        if [ "$LAST_SEND_ATTEMPTED" -eq 0 ] || [ "$LAST_SEND_OK_COUNT" -gt 0 ]; then
            STATE_ALERTING=1
            STATE_SINCE_EPOCH="$STATE_FIRST_FAIL_EPOCH"
            STATE_LAST_ALERT_EPOCH="$now"
        fi
        save_state "$STATE_FILE"

        printf '%s ALERT label="%s" fails=%s/%s kind=%s elapsed_min=%s alerting=%s channels=%s\n' \
            "$ts" "$LABEL" "$STATE_FAILS" "$FAIL_THRESHOLD" "$kind" "$elapsed_min" "$STATE_ALERTING" "$LAST_SEND_SUMMARY"
        return 0
    fi

    # 지속 장애 재알림 조건
    local remind_sec=$(( REMIND_MINUTES * 60 ))
    if [ "$STATE_ALERTING" -eq 1 ] && [ $(( now - STATE_LAST_ALERT_EPOCH )) -ge "$remind_sec" ]; then
        local elapsed_min msg
        elapsed_min="$(elapsed_minutes "$STATE_SINCE_EPOCH" "$now")"
        msg="🚨 ${LABEL} 응답 없음 (${elapsed_min}분째, 재알림, 원인 추정: ${kind_ko})"
        dispatch_channels "reminder" "$kind" "$msg"

        if [ "$LAST_SEND_ATTEMPTED" -eq 0 ] || [ "$LAST_SEND_OK_COUNT" -gt 0 ]; then
            STATE_LAST_ALERT_EPOCH="$now"
        fi
        save_state "$STATE_FILE"

        printf '%s REMIND label="%s" fails=%s/%s kind=%s elapsed_min=%s channels=%s\n' \
            "$ts" "$LABEL" "$STATE_FAILS" "$FAIL_THRESHOLD" "$kind" "$elapsed_min" "$LAST_SEND_SUMMARY"
        return 0
    fi

    save_state "$STATE_FILE"
    local action="counting"
    if [ "$STATE_ALERTING" -eq 1 ]; then
        action="alerting_wait_remind"
    fi
    printf '%s FAIL label="%s" fails=%s/%s kind=%s alerting=%s action=%s\n' \
        "$ts" "$LABEL" "$STATE_FAILS" "$FAIL_THRESHOLD" "$kind" "$STATE_ALERTING" "$action"
    return 0
}

parse_args() {
    while [ "$#" -gt 0 ]; do
        case "$1" in
            --config)
                if [ "$#" -lt 2 ]; then
                    config_error "--config 옵션에는 파일 경로가 필요합니다."
                fi
                CONFIG_FILE="$2"
                shift
                ;;
            --config=*)
                CONFIG_FILE="${1#--config=}"
                ;;
            --state)
                if [ "$#" -lt 2 ]; then
                    config_error "--state 옵션에는 파일 경로가 필요합니다."
                fi
                STATE_FILE="$2"
                shift
                ;;
            --state=*)
                STATE_FILE="${1#--state=}"
                ;;
            --verbose)
                VERBOSE=1
                ;;
            --dry-run)
                DRY_RUN=1
                ;;
            --test-alert)
                TEST_ALERT=1
                ;;
            --status)
                SHOW_STATUS=1
                ;;
            -h|--help)
                usage
                exit 0
                ;;
            *)
                config_error "알 수 없는 옵션입니다: $1"
                ;;
        esac
        shift
    done
}

main() {
    parse_args "$@"

    if ! command -v curl >/dev/null 2>&1; then
        printf '[ccwatch-watchdog] 오류: curl 명령을 찾을 수 없습니다.\n' >&2
        exit 1
    fi

    load_config "$CONFIG_FILE"

    if [ "$SHOW_STATUS" -eq 1 ]; then
        run_status
        exit 0
    fi

    if [ "$TEST_ALERT" -eq 1 ]; then
        run_test_alert
        exit $?
    fi

    run_check
    exit 0
}

main "$@"

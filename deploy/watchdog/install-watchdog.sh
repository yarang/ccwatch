#!/usr/bin/env bash
# ccwatch hub 외부 감시(watchdog) 사용자 설치 스크립트입니다.
#
# 감시 서버의 일반 사용자 계정으로 실행합니다. 여러 번 실행해도 안전합니다(멱등성).
# 기존 ~/.config/ccwatch-watchdog/env 파일은 절대 덮어쓰지 않습니다.

set -euo pipefail

SCRIPT_DIR="$(CDPATH='' cd -- "$(dirname -- "$0")" && pwd)"

INSTALL_BIN_DIR="${HOME}/.local/libexec/ccwatch"
INSTALL_SCRIPT_PATH="${INSTALL_BIN_DIR}/ccwatch-watchdog.sh"
SYSTEMD_USER_DIR="${HOME}/.config/systemd/user"
INSTALL_SVC_PATH="${SYSTEMD_USER_DIR}/ccwatch-watchdog.service"
INSTALL_TMR_PATH="${SYSTEMD_USER_DIR}/ccwatch-watchdog.timer"
CONFIG_DIR="${HOME}/.config/ccwatch-watchdog"
ENV_FILE="${CONFIG_DIR}/env"
STATE_DIR="${HOME}/.local/state/ccwatch-watchdog"

DRY_RUN=0
UNINSTALL=0
PURGE=0

usage() {
    cat <<'EOF'
사용법: install-watchdog.sh [--dry-run] [--uninstall [--purge]]

감시 서버의 현재 사용자 계정에 ccwatch 외부 워치독 스크립트와 systemd --user 타이머를 설치합니다.

옵션:
  --dry-run    실제 변경 없이 수행할 작업만 출력합니다.
  --uninstall  타이머를 중지·비활성화하고 유닛 파일과 스크립트를 제거합니다.
               (기본적으로 설정 env 파일과 상태 파일은 보존합니다.)
  --purge      --uninstall과 함께 사용하여 설정 디렉터리와 상태 디렉터리까지 삭제합니다.
  -h, --help   이 도움말을 출력합니다.
EOF
}

log() {
    printf '[install-watchdog] %s\n' "$*"
}

die() {
    printf '[install-watchdog] 오류: %s\n' "$*" >&2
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

trim_ws() {
    local s="$1"
    s="${s#"${s%%[![:space:]]*}"}"
    s="${s%"${s##*[![:space:]]}"}"
    printf '%s' "$s"
}

# env 파일을 source하지 않고 HUB_URL이 유효하게 설정되었는지 안전하게 확인합니다.
env_has_hub_url() {
    local path="$1"
    if [ ! -f "$path" ] || [ ! -r "$path" ]; then
        return 1
    fi

    local raw_line line key val first_ch last_ch found=""
    while IFS= read -r raw_line || [ -n "$raw_line" ]; do
        line="${raw_line%$'\r'}"
        line="$(trim_ws "$line")"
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
        key="$(trim_ws "${line%%=*}")"
        if [ "$key" != "HUB_URL" ]; then
            continue
        fi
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
        found="$val"
    done < "$path"

    case "$found" in
        http://?*|https://?*)
            return 0
            ;;
        *)
            return 1
            ;;
    esac
}

write_env_template() {
    local path="$1"
    if [ "$DRY_RUN" -eq 1 ]; then
        printf '[dry-run] create env template (0600): %s\n' "$path"
        return 0
    fi
    (
        umask 077
        cat > "$path" <<'EOF'
# ccwatch 외부 워치독 설정 파일 (권한 0600 권장)
# 이 파일은 bash가 source하지 않고 알려진 KEY=VALUE 줄만 안전하게 파싱합니다.
#
# 필수: 감시할 ccwatch hub 기본 주소 (/healthz에 GET 요청하여 HTTP 200 확인)
# HUB_URL=http://hub:7878

# 선택: 같은 VM의 Mattermost 핑 주소 (장애 원인 분류용: hub 프로세스 vs VM/경로)
# MM_PING_URL=http://hub:8065/api/v4/system/ping

# 선택(비밀): Mattermost Incoming Webhook URL
# MM_WEBHOOK_URL=https://mattermost.example.com/hooks/<webhook-id>

# 선택(비밀): ntfy 토픽 전체 URL
# 주의: ntfy 토픽 이름은 사실상 비밀번호와 같으므로 추측 불가능한 무작위 문자열을 사용하십시오.
# 생성 예시: openssl rand -hex 16
# NTFY_URL=https://ntfy.sh/<random-topic>

# 선택(비밀): ntfy 인증 토큰 (필요한 경우에만 설정, Authorization: Bearer 전송)
# NTFY_TOKEN=

# 선택: 감시 서버 자체의 외부 네트워크 확인 주소 (기본값: https://ntfy.sh/)
# INTERNET_CHECK_URL=https://ntfy.sh/

# 선택: 점검 타임아웃(초, 기본값: 5)
# CHECK_TIMEOUT=5

# 선택: 최초 알림 임계 연속 실패 횟수 (기본값: 3)
# FAIL_THRESHOLD=3

# 선택: 장애 지속 시 재알림 주기(분, 기본값: 60)
# REMIND_MINUTES=60

# 선택: 알림 제목·본문에 표시할 대상 라벨 (기본값: ccwatch hub)
# LABEL=ccwatch hub
EOF
        chmod 0600 "$path"
    )
}

check_linger() {
    local target_user="${USER:-$(id -un)}"
    if ! command -v loginctl >/dev/null 2>&1; then
        log "경고: loginctl 명령을 찾을 수 없어 linger 상태를 확인하지 못했습니다."
        return 0
    fi

    local linger_out=""
    if linger_out="$(loginctl show-user "$target_user" -p Linger 2>/dev/null)"; then
        case "$linger_out" in
            *Linger=yes*)
                log "systemd linger가 활성화되어 있습니다(${target_user})."
                ;;
            *)
                log "경고: 사용자 '${target_user}'의 linger가 꺼져 있습니다(${linger_out:-알 수 없음})."
                log "      SSH 로그아웃 후에도 타이머가 계속 동작하려면 다음 명령을 실행하십시오:"
                log "      sudo loginctl enable-linger ${target_user}"
                ;;
        esac
    else
        log "경고: loginctl show-user 실행에 실패하여 linger 상태를 확인하지 못했습니다."
    fi
}

do_uninstall() {
    log "ccwatch 외부 워치독을 제거합니다."

    if command -v systemctl >/dev/null 2>&1; then
        if [ "$DRY_RUN" -eq 1 ]; then
            run_cmd systemctl --user disable --now ccwatch-watchdog.timer
        else
            systemctl --user disable --now ccwatch-watchdog.timer 2>/dev/null || true
        fi
    fi

    for target in "$INSTALL_TMR_PATH" "$INSTALL_SVC_PATH" "$INSTALL_SCRIPT_PATH"; do
        if [ -e "$target" ] || [ -L "$target" ] || [ "$DRY_RUN" -eq 1 ]; then
            run_cmd rm -f "$target"
        fi
    done

    if command -v systemctl >/dev/null 2>&1; then
        if [ "$DRY_RUN" -eq 1 ]; then
            run_cmd systemctl --user daemon-reload
        else
            systemctl --user daemon-reload 2>/dev/null || true
        fi
    fi

    if [ "$PURGE" -eq 1 ]; then
        log "--purge 옵션이 지정되어 설정 디렉터리와 상태 디렉터리를 삭제합니다."
        run_cmd rm -rf "$CONFIG_DIR" "$STATE_DIR"
    else
        log "설정(${CONFIG_DIR})과 상태(${STATE_DIR})는 보존했습니다."
        log "모두 삭제하려면 --uninstall --purge로 다시 실행하십시오."
    fi

    log "제거가 완료되었습니다."
}

do_install() {
    if [ "$(id -u)" -eq 0 ]; then
        log "경고: 이 스크립트는 root가 아닌 일반 사용자 계정으로 실행하는 것을 권장합니다."
    fi

    local src_sh="${SCRIPT_DIR}/ccwatch-watchdog.sh"
    local src_svc="${SCRIPT_DIR}/ccwatch-watchdog.service"
    local src_tmr="${SCRIPT_DIR}/ccwatch-watchdog.timer"

    local src
    for src in "$src_sh" "$src_svc" "$src_tmr"; do
        [ -f "$src" ] || die "필수 소스 파일을 찾을 수 없습니다: ${src}"
    done

    if ! command -v curl >/dev/null 2>&1; then
        if [ "$DRY_RUN" -eq 1 ]; then
            log "경고: curl을 PATH에서 찾지 못했습니다."
        else
            die "curl이 설치되어 있지 않습니다."
        fi
    fi

    log "워치독 스크립트를 설치합니다: ${INSTALL_SCRIPT_PATH}"
    run_cmd install -d -m 0700 "$INSTALL_BIN_DIR"
    run_cmd install -m 0700 "$src_sh" "$INSTALL_SCRIPT_PATH"

    log "systemd --user 유닛 파일을 설치합니다: ${SYSTEMD_USER_DIR}"
    run_cmd install -d -m 0755 "$SYSTEMD_USER_DIR"
    run_cmd install -m 0644 "$src_svc" "$INSTALL_SVC_PATH"
    run_cmd install -m 0644 "$src_tmr" "$INSTALL_TMR_PATH"

    log "설정 및 상태 디렉터리를 준비합니다(권한 0700)."
    run_cmd install -d -m 0700 "$CONFIG_DIR"
    run_cmd install -d -m 0700 "$STATE_DIR"

    if [ -f "$ENV_FILE" ]; then
        log "기존 설정 파일을 유지합니다(덮어쓰지 않음): ${ENV_FILE}"
    else
        log "설정 템플릿을 생성합니다(권한 0600): ${ENV_FILE}"
        write_env_template "$ENV_FILE"
    fi

    check_linger

    if ! command -v systemctl >/dev/null 2>&1; then
        log "경고: systemctl 명령을 찾을 수 없어 systemd 등록을 건너뜁니다."
        return 0
    fi

    log "systemd --user 데몬을 다시 읽습니다."
    run_cmd systemctl --user daemon-reload

    if env_has_hub_url "$ENV_FILE"; then
        log "HUB_URL 설정을 확인했습니다. 타이머를 활성화하고 시작합니다."
        run_cmd systemctl --user enable --now ccwatch-watchdog.timer
        log "설치가 완료되었습니다. 타이머 확인: systemctl --user list-timers ccwatch-watchdog.timer"
    else
        log "설치 파일 배치를 마쳤습니다. 아직 HUB_URL이 설정되지 않아 타이머는 활성화하지 않았습니다."
        cat <<EOF

다음 단계를 순서대로 진행하십시오:
  1. 설정 파일 편집 (HUB_URL 및 NTFY_URL / MM_WEBHOOK_URL 입력):
     chmod 0600 "${ENV_FILE}"
     \${EDITOR:-vi} "${ENV_FILE}"
  2. 알림 채널 시험:
     "${INSTALL_SCRIPT_PATH}" --test-alert
  3. 타이머 활성화 및 시작:
     systemctl --user enable --now ccwatch-watchdog.timer
     systemctl --user list-timers ccwatch-watchdog.timer
EOF
    fi
}

while [ "$#" -gt 0 ]; do
    case "$1" in
        --dry-run)
            DRY_RUN=1
            ;;
        --uninstall)
            UNINSTALL=1
            ;;
        --purge)
            PURGE=1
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

if [ "$PURGE" -eq 1 ] && [ "$UNINSTALL" -eq 0 ]; then
    die "--purge 옵션은 --uninstall과 함께 사용해야 합니다."
fi

if [ "$UNINSTALL" -eq 1 ]; then
    do_uninstall
else
    do_install
fi

#!/bin/sh
# ccwatch 기기 설치 스크립트 (docs/deploy.md 참고). POSIX sh(dash·bash·zsh)로만 씁니다.
#
# 사용자가 기기(WSL2·Mac)의 셸에 붙여 넣는 한 줄입니다.
#
#   # 방법 1: 허브에서 받기 (허브에 [dist]가 켜져 있을 때)
#   curl -fsSL http://100.64.0.10:7878/install.sh | sh -s -- --host linux-a
#
#   # 방법 2: GitHub에서 직접 받기 (GitHub Releases 에서 실행 파일 내려받기)
#   curl -fsSL https://raw.githubusercontent.com/yarang/ccwatch/main/deploy/install.sh \
#     | sh -s -- --hub http://100.64.0.10:7878 --host linux-a
#
# 허브가 이 파일을 내보낼 때는 자리표시자 하나(아래 CCW_HUB 의 기본값)만
# hub.toml 의 `[dist] public_url` 으로 바꿉니다. 그 밖의 글자는 허브가 건드리지
# 않습니다. GitHub raw 에서 직접 받아 자리표시자가 바뀌지 않은 상태이면 --hub URL
# 이 필수이며, 실행 파일 출처의 기본값이 GitHub Releases latest 로 바뀝니다.
# 아래에 든 LaunchAgent plist 와 systemd 유닛의 `__HOME__`·`%h` 는 설치 때 이
# 스크립트가 바꾸거나 systemd 가 바꾸는 것입니다.
#
# 지키는 것
#
#   - 토큰은 출력하지 않습니다. 기기 안에서 만들고(ccwatch token init) 허브에 보낼
#     해시 블록만 보입니다.
#   - sudo는 쓰지 않습니다. 관리자 권한이 필요한 일은 명령을 출력만 합니다.
#   - 건드리는 곳은 ~/.local/bin, ~/.config/ccwatch, ~/.config/systemd/user,
#     ~/Library/LaunchAgents, /Users/Shared/ccwatch, 그리고 ccwatch install-hooks가
#     이미 고치는 ~/.claude/settings.json뿐입니다.
#   - 다시 실행하면 실행 파일을 올리고 서비스를 다시 띄웁니다. 토큰과 설정은
#     그대로 둡니다.
#
# `sh -s`는 이 스크립트를 표준입력에서 읽습니다. 그래서 명령에 표준입력을 넘기지
# 않습니다(맨 아래의 `main "$@" </dev/null`). 넘기면 명령이 스크립트의 나머지를
# 먹어 버립니다.

set -eu
set -f
# 글자 범위 검사(`[A-Z]` 따위)와 출력을 기계마다 같게 합니다. 한글은 바이트 그대로
# 지나갑니다.
LC_ALL=C
export LC_ALL

# ---- 선택지 ----

CCW_HUB='__CCWATCH_HUB_URL__'
case "$CCW_HUB" in
    http://*|https://*) CCW_SERVED_BY_HUB=1 ;;
    *) CCW_SERVED_BY_HUB=0 ;;
esac
CCW_HUB_GIVEN=0
CCW_HOST=''
CCW_ALLOW_REMOTE=''
CCW_RELEASE=''
CCW_REPO='yarang/ccwatch'
CCW_REPO_GIVEN=0
CCW_GITHUB_URL="${CCWATCH_GITHUB_URL:-https://github.com}"
CCW_DOWNLOAD_BASE=''
CCW_NO_HOOKS=0
CCW_NO_SERVICE=0
CCW_DRY_RUN=0

# ---- 나중에 정해지는 값 ----

CCW_REMOTE_TOML=''
CCW_OS=''
CCW_ARCH=''
CCW_WSL=0
CCW_SYSTEMD=0
CCW_TARGET=''
CCW_NAME=''
CCW_TMP=''
CCW_BIN="$HOME/.local/bin/ccwatch"
CCW_CONFIG_DIR="$HOME/.config/ccwatch"
CCW_CONFIG="$CCW_CONFIG_DIR/config.toml"
CCW_STATE_DIR="$HOME/.local/state/ccwatch"
CCW_EXTERNAL_HOME=0

# ---- 출력 ----

say() { printf '%s\n' "$*"; }
note() { printf '    %s\n' "$*"; }
step() { printf '\n[%s/7] %s\n' "$1" "$2"; }
die() { printf '오류: %s\n' "$*" >&2; exit 1; }

usage() {
    cat <<'USAGE'
ccwatch 기기 설치 스크립트

쓰는 법:

  # 1) 허브에서 받기 (허브 [dist]에서 실행 파일 내려받기)
  curl -fsSL <허브 주소>/install.sh | sh -s -- --host <기기 이름>

  # 2) GitHub에서 직접 받기 (GitHub Releases에서 실행 파일 내려받기)
  curl -fsSL https://raw.githubusercontent.com/yarang/ccwatch/main/deploy/install.sh \
    | sh -s -- --hub <허브 주소> --host <기기 이름>

선택지:

  --host NAME          허브 hub.toml의 [[hosts]] name과 같은 기기 이름입니다.
                       첫 설치에는 꼭 있어야 합니다. 영문 소문자·숫자·하이픈만
                       쓰고 32자 이내입니다(예: linux-a, mac-a, mac-b).
  --hub URL            허브 주소를 직접 정합니다(기본값: 허브가 채워 넣은 주소).
                       GitHub에서 스크립트를 직접 실행할 때는 필수입니다.
  --release TAG        GitHub Releases에서 실행 파일과 SHA256SUMS를 내려받습니다.
                       값은 latest 또는 vX.Y.Z 입니다. 허브에서 받은 스크립트의
                       기본값은 허브 /dist/ 이고, GitHub에서 직접 받은 스크립트의
                       기본값은 latest 입니다.
  --repo OWNER/NAME    GitHub Releases 저장소입니다(기본값: yarang/ccwatch).
  --allow-remote LIST  원격 조작을 켭니다. kill, resume 또는 kill,resume 입니다.
                       첫 설치 때 config.toml에 적습니다. 기본값은 끄기입니다.
                       원격 조작은 기본값으로 꺼져 있습니다. 켤 때만 쓰십시오.
  --no-hooks           ccwatch install-hooks(settings.json에 hook 등록)를 건너뜁니다.
  --no-service         launchd·systemd 서비스 등록을 건너뜁니다.
  --dry-run            할 일을 출력만 합니다. 아무것도 바꾸지 않습니다.
  --help               이 글을 보여 줍니다.

다시 실행하면 실행 파일을 올리고 서비스를 다시 띄웁니다. 토큰과 설정은 그대로
둡니다. 토큰은 어디에도 출력되지 않고, sudo는 쓰지 않습니다.
USAGE
    exit "${1:-0}"
}

on_exit() {
    CCW_STATUS=$?
    if [ -n "$CCW_TMP" ] && [ -d "$CCW_TMP" ]; then
        rm -rf "$CCW_TMP"
    fi
    if [ "$CCW_STATUS" -ne 0 ]; then
        say "설치를 멈췄습니다. 위의 오류를 확인하십시오." >&2
    fi
}

# ---- 선택지 읽기 ----

need_value() {
    if [ "$#" -lt 2 ] || [ -z "$2" ]; then
        die "$1 에 값이 필요합니다(--help 참고)."
    fi
}

parse_options() {
    while [ "$#" -gt 0 ]; do
        case "$1" in
            --host) need_value "$@"; CCW_HOST=$2; shift 2 ;;
            --host=*) CCW_HOST=${1#--host=}; shift ;;
            --hub) need_value "$@"; CCW_HUB=$2; CCW_HUB_GIVEN=1; shift 2 ;;
            --hub=*) CCW_HUB=${1#--hub=}; CCW_HUB_GIVEN=1; shift ;;
            --release) need_value "$@"; CCW_RELEASE=$2; shift 2 ;;
            --release=*)
                CCW_RELEASE=${1#--release=}
                if [ -z "$CCW_RELEASE" ]; then
                    die "--release 에 값이 필요합니다(--help 참고)."
                fi
                shift
                ;;
            --repo) need_value "$@"; CCW_REPO=$2; CCW_REPO_GIVEN=1; shift 2 ;;
            --repo=*)
                CCW_REPO=${1#--repo=}
                if [ -z "$CCW_REPO" ]; then
                    die "--repo 에 값이 필요합니다(--help 참고)."
                fi
                CCW_REPO_GIVEN=1
                shift
                ;;
            --allow-remote) need_value "$@"; CCW_ALLOW_REMOTE=$2; shift 2 ;;
            --allow-remote=*) CCW_ALLOW_REMOTE=${1#--allow-remote=}; shift ;;
            --no-hooks) CCW_NO_HOOKS=1; shift ;;
            --no-service) CCW_NO_SERVICE=1; shift ;;
            --dry-run) CCW_DRY_RUN=1; shift ;;
            -h|--help) usage 0 ;;
            --) shift; break ;;
            *) die "모르는 선택지입니다: $1 (--help 참고)" ;;
        esac
    done
    if [ "$#" -gt 0 ]; then
        die "모르는 인자입니다: $*"
    fi
}

# 값 검사. 모두 끝나기 전에는 아무것도 쓰지 않습니다.
validate() {
    if [ -z "${HOME:-}" ]; then
        die "HOME을 알 수 없습니다. 홈 디렉터리가 있는 사용자로 실행하십시오."
    fi
    for tool in curl sed uname; do
        if ! command -v "$tool" >/dev/null 2>&1; then
            die "$tool 이 없습니다. 설치한 뒤 다시 실행하십시오(Ubuntu: sudo apt install -y curl)."
        fi
    done

    if [ "$CCW_SERVED_BY_HUB" = 0 ] && [ "$CCW_HUB_GIVEN" = 0 ]; then
        die "허브 주소가 지정되지 않았습니다. GitHub에서 스크립트를 직접 실행할 때는 --hub URL (http:// 또는 https://)이 필요합니다(예: --hub http://100.64.0.10:7878)."
    fi

    CCW_HUB=${CCW_HUB%/}
    case "$CCW_HUB" in
        http://*|https://*) ;;
        *) die "허브 주소는 http:// 또는 https://로 시작해야 합니다: $CCW_HUB" ;;
    esac
    # 이 주소는 config.toml의 문자열에 그대로 들어갑니다. 따옴표·역빗금·공백이
    # 있으면 설정 파일이 깨지므로 URL에 쓰는 글자만 받습니다.
    case "$CCW_HUB" in
        *[!A-Za-z0-9./:_@%+~#-]*) die "허브 주소에 쓸 수 없는 글자가 있습니다: $CCW_HUB" ;;
    esac

    # GitHub에서 직접 내려받은 스크립트(허브 자리표시자가 바뀌지 않음)나
    # --repo 를 명시한 경우 실행 파일 출처의 기본값은 GitHub Releases latest 입니다.
    if [ -z "$CCW_RELEASE" ]; then
        if [ "$CCW_SERVED_BY_HUB" = 0 ] || [ "$CCW_REPO_GIVEN" = 1 ]; then
            CCW_RELEASE=latest
        fi
    fi

    if [ -n "$CCW_RELEASE" ] && [ "$CCW_RELEASE" != latest ]; then
        case "$CCW_RELEASE" in
            v[0-9]*.[0-9]*.[0-9]*) ;;
            *) die "--release 는 latest 또는 vX.Y.Z 형식이어야 합니다: $CCW_RELEASE" ;;
        esac
        case "$CCW_RELEASE" in
            *[!A-Za-z0-9._-]*|*..*) die "--release 에 쓸 수 없는 글자가 있습니다: $CCW_RELEASE" ;;
        esac
    fi

    case "$CCW_REPO" in
        */*/*|/*|*/|'') die "--repo 는 OWNER/NAME 형식이어야 합니다: $CCW_REPO" ;;
        */*) ;;
        *) die "--repo 는 OWNER/NAME 형식이어야 합니다: $CCW_REPO" ;;
    esac
    case "$CCW_REPO" in
        *[!A-Za-z0-9._/-]*) die "--repo 에 쓸 수 없는 글자가 있습니다: $CCW_REPO" ;;
    esac
    CCW_REPO_OWNER=${CCW_REPO%%/*}
    CCW_REPO_NAME=${CCW_REPO#*/}
    if [ "$CCW_REPO_OWNER" = . ] || [ "$CCW_REPO_OWNER" = .. ] \
        || [ "$CCW_REPO_NAME" = . ] || [ "$CCW_REPO_NAME" = .. ]; then
        die "--repo 는 OWNER/NAME 형식이어야 합니다: $CCW_REPO"
    fi

    CCW_GITHUB_URL=${CCW_GITHUB_URL%/}
    case "$CCW_GITHUB_URL" in
        http://*|https://*|file://*) ;;
        *) die "GitHub 기준 주소는 http://, https:// 또는 file://로 시작해야 합니다: $CCW_GITHUB_URL" ;;
    esac
    case "$CCW_GITHUB_URL" in
        *[!A-Za-z0-9./:_@%+~#-]*) die "GitHub 기준 주소에 쓸 수 없는 글자가 있습니다: $CCW_GITHUB_URL" ;;
    esac

    if [ -n "$CCW_RELEASE" ]; then
        if [ "$CCW_RELEASE" = latest ]; then
            CCW_DOWNLOAD_BASE="$CCW_GITHUB_URL/$CCW_REPO/releases/latest/download"
        else
            CCW_DOWNLOAD_BASE="$CCW_GITHUB_URL/$CCW_REPO/releases/download/$CCW_RELEASE"
        fi
    else
        CCW_DOWNLOAD_BASE="$CCW_HUB/dist"
    fi

    if [ -n "$CCW_HOST" ]; then
        case "$CCW_HOST" in
            [a-z0-9]*) ;;
            *) die "기기 이름은 영문 소문자나 숫자로 시작해야 합니다: $CCW_HOST" ;;
        esac
        case "$CCW_HOST" in
            *[!a-z0-9-]*) die "기기 이름은 영문 소문자·숫자·하이픈만 쓸 수 있습니다: $CCW_HOST" ;;
        esac
        if [ "${#CCW_HOST}" -gt 32 ]; then
            die "기기 이름은 32자 이하여야 합니다: $CCW_HOST"
        fi
    fi

    # --allow-remote 는 `kill,resume` 꼴입니다. 겹치거나 다른 값이면 설정 오류가
    # 되므로 여기서 거절합니다. 결과는 TOML 배열의 안쪽(`"kill", "resume"`)입니다.
    if [ -n "$CCW_ALLOW_REMOTE" ]; then
        CCW_REST=$CCW_ALLOW_REMOTE
        while [ -n "$CCW_REST" ]; do
            CCW_ITEM=${CCW_REST%%,*}
            if [ "$CCW_REST" != "$CCW_ITEM" ]; then CCW_REST=${CCW_REST#*,}; else CCW_REST=''; fi
            case "$CCW_ITEM" in
                kill|resume)
                    case ",$CCW_REMOTE_TOML," in
                        *",\"$CCW_ITEM\","*) die "--allow-remote 에 같은 값이 두 번 있습니다: $CCW_ITEM" ;;
                    esac
                    CCW_REMOTE_TOML=${CCW_REMOTE_TOML:+$CCW_REMOTE_TOML, }\"$CCW_ITEM\"
                    ;;
                '') die "--allow-remote 의 값이 비어 있습니다(예: --allow-remote kill,resume)" ;;
                *) die "--allow-remote 에는 kill, resume 만 쓸 수 있습니다: $CCW_ITEM" ;;
            esac
        done
    fi

    # 첫 설치인데 기기 이름이 없으면 허브에 묻기도 전에 멈춥니다. 4단계까지 가면
    # 실행 파일을 내려받은 뒤에야 실패합니다. (고른 값의 검사가 먼저입니다.)
    if [ -z "$CCW_HOST" ] && [ ! -e "$CCW_CONFIG" ]; then
        die "첫 설치에는 기기 이름이 필요합니다. --host <기기 이름> 을 붙여 다시 실행하십시오(예: --host linux-a)."
    fi
}

# 플랫폼과 실행 파일 이름을 정합니다. 지원하지 않는 조합이면 여기서 멈춥니다.
detect_platform() {
    CCW_OS=$(uname -s)
    CCW_ARCH=$(uname -m)
    if [ "$CCW_OS" = Linux ] && [ -r /proc/sys/kernel/osrelease ] \
        && grep -qiE 'microsoft|wsl' /proc/sys/kernel/osrelease; then
        CCW_WSL=1
    fi
    case "$CCW_OS/$CCW_ARCH" in
        Darwin/arm64) CCW_TARGET=aarch64-apple-darwin ;;
        Linux/x86_64) CCW_TARGET=x86_64-unknown-linux-musl ;;
        Linux/aarch64) CCW_TARGET=aarch64-unknown-linux-musl ;;
        *)
            say "오류: 지원하지 않는 플랫폼입니다: $CCW_OS $CCW_ARCH" >&2
            say "  지원하는 조합은 macOS arm64, Linux x86_64, Linux aarch64 입니다. 운영자에게 기기 종류를 알려 주십시오." >&2
            exit 1
            ;;
    esac
    # Linux 에서 systemd가 pid 1인지입니다. 두 검사 중 하나만 맞아도 됩니다.
    CCW_SYSTEMD=0
    if [ "$CCW_OS" = Linux ]; then
        if [ -d /run/systemd/system ]; then
            CCW_SYSTEMD=1
        elif [ -r /proc/1/comm ] && grep -qx systemd /proc/1/comm; then
            CCW_SYSTEMD=1
        fi
    fi
}

# ---- [1/7] 허브 ----

check_hub() {
    step 1 "허브 연결 확인"
    note "허브: $CCW_HUB"
    if [ "$CCW_DRY_RUN" = 1 ]; then
        note "[dry-run] $CCW_HUB/healthz 로 허브 연결을 확인합니다."
        return 0
    fi
    if ! curl -fsS --max-time 15 "$CCW_HUB/healthz" >/dev/null 2>&1; then
        say "오류: 허브에 닿지 않습니다: $CCW_HUB/healthz" >&2
        say "  이 기기가 허브와 같은 tailnet(Tailscale)에 있는지, 허브가 도는지 확인하십시오." >&2
        if [ "$CCW_WSL" = 1 ]; then
            say "  WSL2 는 Windows 호스트를 거쳐 tailnet에 닿습니다. Windows에서 Tailscale이 켜져 있는지 확인하십시오." >&2
        fi
        say "  허브 주소가 다르면 --hub URL 로 정하십시오." >&2
        exit 1
    fi
    note "연결됨"
}

# ---- [2/7]·[3/7] 실행 파일 ----

show_platform() {
    step 2 "플랫폼 확인"
    note "$CCW_OS $CCW_ARCH → ccwatch-$CCW_TARGET"
    if [ "$CCW_WSL" = 1 ]; then
        note "WSL2 를 감지했습니다."
    fi
}

# 체크섬 파일에서 이 실행 파일의 줄만 남깁니다. 파일에는 모든 대상의 줄이 있고
# 우리는 하나만 내려받았습니다.
pick_sum_line() {
    # $1: 내려받은 SHA256SUMS, $2: 실행 파일 이름, $3: 출력 파일
    if ! grep "  $2\$" "$1" >"$3"; then
        die "SHA256SUMS 에 $2 의 항목이 없습니다. 운영자에게 알려 주십시오."
    fi
}

verify_download() {
    # $1: 디렉터리, $2: 실행 파일 이름. 그 안의 SHA256SUMS 로 검사합니다.
    if command -v sha256sum >/dev/null 2>&1; then
        if ! (cd "$1" && sha256sum -c SHA256SUMS) >/dev/null; then
            die "내려받은 실행 파일의 검사합(SHA-256)이 맞지 않습니다. 다시 실행해 보고, 같으면 운영자에게 알려 주십시오."
        fi
    elif command -v shasum >/dev/null 2>&1; then
        if ! (cd "$1" && shasum -a 256 -c SHA256SUMS) >/dev/null; then
            die "내려받은 실행 파일의 검사합(SHA-256)이 맞지 않습니다. 다시 실행해 보고, 같으면 운영자에게 알려 주십시오."
        fi
    else
        die "sha256sum 또는 shasum 이 없어 실행 파일을 확인할 수 없습니다."
    fi
}

install_binary() {
    step 3 "실행 파일 설치"
    CCW_NAME="ccwatch-$CCW_TARGET"
    if [ "$CCW_DRY_RUN" = 1 ]; then
        note "[dry-run] $CCW_DOWNLOAD_BASE/$CCW_NAME 와 $CCW_DOWNLOAD_BASE/SHA256SUMS 를 내려받아"
        note "          검사한 뒤 $CCW_BIN 에 설치합니다(0755). 기존 파일은 ccwatch.prev 로 남깁니다."
        return 0
    fi
    note "내려받는 중: $CCW_DOWNLOAD_BASE/$CCW_NAME"
    CCW_TMP=$(mktemp -d "${TMPDIR:-/tmp}/ccwatch-install.XXXXXX")
    if ! curl -fsSL "$CCW_DOWNLOAD_BASE/$CCW_NAME" -o "$CCW_TMP/download"; then
        if [ -n "$CCW_RELEASE" ]; then
            die "실행 파일을 내려받지 못했습니다($CCW_DOWNLOAD_BASE/$CCW_NAME). 릴리스 태그(--release $CCW_RELEASE)와 저장소(--repo $CCW_REPO)를 확인하십시오."
        else
            die "실행 파일을 내려받지 못했습니다($CCW_DOWNLOAD_BASE/$CCW_NAME). 운영자에게 허브의 [dist] 설정과 파일을 확인해 달라고 하십시오."
        fi
    fi
    if ! curl -fsSL "$CCW_DOWNLOAD_BASE/SHA256SUMS" -o "$CCW_TMP/SHA256SUMS.all"; then
        die "SHA256SUMS 를 내려받지 못했습니다($CCW_DOWNLOAD_BASE/SHA256SUMS)."
    fi
    pick_sum_line "$CCW_TMP/SHA256SUMS.all" "$CCW_NAME" "$CCW_TMP/SHA256SUMS"
    mv "$CCW_TMP/download" "$CCW_TMP/$CCW_NAME"
    verify_download "$CCW_TMP" "$CCW_NAME"

    # 같은 디렉터리에 복사한 뒤 이름을 바꿔 치웁니다. 그 사이에 실행 파일이 없는
    # 순간이 생기지 않습니다. 도는 중인 에이전트는 옛 파일을 그대로 씁니다.
    mkdir -p "$HOME/.local/bin"
    cp "$CCW_TMP/$CCW_NAME" "$CCW_BIN.new"
    chmod 0755 "$CCW_BIN.new"
    if [ -f "$CCW_BIN" ]; then
        cp -p "$CCW_BIN" "$CCW_BIN.prev"
        note "이전 실행 파일을 ccwatch.prev 로 남겼습니다."
    fi
    mv -f "$CCW_BIN.new" "$CCW_BIN"
    rm -rf "$CCW_TMP"
    CCW_TMP=''
    # macOS: 검역 속성은 있을 때만 지웁니다. curl 은 붙이지 않지만 다른 경로로
    # 내려받은 파일에 붙어 있으면 실행이 막힙니다.
    if [ "$CCW_OS" = Darwin ] && command -v xattr >/dev/null 2>&1 \
        && xattr -p com.apple.quarantine "$CCW_BIN" >/dev/null 2>&1; then
        xattr -d com.apple.quarantine "$CCW_BIN"
    fi
    if ! "$CCW_BIN" --version >/dev/null 2>&1; then
        die "내려받은 실행 파일이 이 기기에서 실행되지 않습니다($CCW_OS $CCW_ARCH). 운영자에게 알려 주십시오."
    fi
    note "설치함: $CCW_BIN ($("$CCW_BIN" --version))"
}

# ---- [4/7] 설정 ----

# 앞뒤 공백을 뗀 글을 출력합니다.
trim() {
    printf '%s' "$1" | sed -e 's/^[[:space:]]*//' -e 's/[[:space:]]*$//'
}

# 설정 파일의 `KEY = 값` 줄에서 값(따옴표 안)을 출력합니다. 없으면 빈 글자입니다.
# TOML 전체를 읽는 것이 아니라 이 설치 스크립트가 쓰는 세 키만 알아보면
# 충분합니다. 설정을 고칠 일은 없고 비교만 합니다.
config_value() {
    # $1: 키, $2: 파일
    CCW_LINE=$(grep -E "^[[:space:]]*$1[[:space:]]*=" "$2" | head -n 1) || CCW_LINE=''
    if [ -z "$CCW_LINE" ]; then
        return 0
    fi
    CCW_LINE=$(trim "${CCW_LINE#*=}")
    case "$CCW_LINE" in
        \"*) CCW_LINE=${CCW_LINE#\"}; CCW_LINE=${CCW_LINE%%\"*} ;;
        \'*) CCW_LINE=${CCW_LINE#\'}; CCW_LINE=${CCW_LINE%%\'*} ;;
        *) CCW_LINE=${CCW_LINE%%#*} ;;
    esac
    printf '%s' "$(trim "$CCW_LINE")"
}

short_hostname() {
    hostname | sed 's/\..*//' | tr '[:upper:]' '[:lower:]'
}

print_config() {
    printf 'host = "%s"\n\n[agent]\nhub_url = "%s"\n' "$CCW_HOST" "$CCW_HUB"
    if [ -n "$CCW_REMOTE_TOML" ]; then
        printf 'remote_actions = [%s]\n' "$CCW_REMOTE_TOML"
    fi
}

write_config() {
    step 4 "설정"
    if [ -e "$CCW_CONFIG" ]; then
        note "기존 설정이 있어 그대로 둡니다: $CCW_CONFIG"
        CCW_CONFIG_HOST=$(config_value host "$CCW_CONFIG")
        if [ -n "$CCW_HOST" ]; then
            CCW_EFFECTIVE=$CCW_CONFIG_HOST
            if [ -z "$CCW_EFFECTIVE" ]; then CCW_EFFECTIVE=$(short_hostname); fi
            if [ "$CCW_HOST" != "$CCW_EFFECTIVE" ]; then
                die "기존 설정의 기기 이름($CCW_EFFECTIVE)이 --host $CCW_HOST 와 다릅니다. 허브의 [[hosts]] name과 같은 쪽으로 맞추십시오(설정을 고쳤다면 같은 이름을 --host 로 주십시오)."
            fi
        else
            CCW_HOST=$CCW_CONFIG_HOST
        fi
        # 있으면 달라지게 될 것들을 알리기만 합니다. 고치지는 않습니다.
        CCW_CONFIG_HUB=$(config_value hub_url "$CCW_CONFIG")
        CCW_CONFIG_HUB=${CCW_CONFIG_HUB%/}
        if [ "$CCW_CONFIG_HUB" != "$CCW_HUB" ]; then
            note "설정의 hub_url 은 $CCW_CONFIG_HUB 입니다. 이 설치는 $CCW_HUB 를 기준으로 합니다."
            note "          허브를 옮겼다면 config.toml의 hub_url 을 고치고 서비스를 다시 띄우십시오."
        fi
        if [ -n "$CCW_ALLOW_REMOTE" ]; then
            CCW_CONFIG_REMOTE=$(config_value remote_actions "$CCW_CONFIG")
            note "설정의 remote_actions 는 [$CCW_CONFIG_REMOTE] 입니다. --allow-remote 로 요청한 값은 [$CCW_REMOTE_TOML] 입니다."
            note "          설정을 바꾸려면 config.toml 을 고치고 서비스를 다시 띄우십시오. 이 스크립트는 고치지 않습니다."
        fi
        return 0
    fi
    if [ -z "$CCW_HOST" ]; then
        die "첫 설치에는 기기 이름이 필요합니다. --host <기기 이름> 을 붙여 다시 실행하십시오(예: --host linux-a)."
    fi
    if [ "$CCW_DRY_RUN" = 1 ]; then
        note "[dry-run] $CCW_CONFIG 를 만듭니다. 내용:"
        print_config | sed 's/^/          /'
        return 0
    fi
    # 토큰과 같은 디렉터리입니다. 처음 만들 때만 소유자만 들어갈 수 있게 합니다.
    if [ ! -d "$CCW_CONFIG_DIR" ]; then
        mkdir -p "$CCW_CONFIG_DIR" || die "설정 디렉터리를 만들지 못했습니다: $CCW_CONFIG_DIR"
        chmod 0700 "$CCW_CONFIG_DIR"
    fi
    print_config >"$CCW_CONFIG"
    note "만듦: $CCW_CONFIG"
}

# ---- [5/7] 토큰 ----

print_block_box() {
    say '┌──────────────────────────────────────────────────────────────────────'
    say '│ 이 블록을 운영자에게 보내 hub.toml에 넣게 하십시오. 토큰 자체는 이 기기 밖으로 나가지 않습니다.'
    say '│'
    # 블록은 접두사 없이 그대로 둡니다. 운영자가 붙여 넣을 TOML 이라 한 글자도
    # 다르면 안 됩니다.
    printf '%s\n' "$CCW_BLOCK"
    say '└──────────────────────────────────────────────────────────────────────'
}

make_token() {
    step 5 "토큰"
    # 이름을 정하지 않았다면 설정의 host, 그것도 없으면 짧은 호스트 이름입니다.
    # ccwatch token init 이 똑같은 규칙으로 정합니다.
    if [ "$CCW_DRY_RUN" = 1 ]; then
        if [ -e "$CCW_CONFIG_DIR/token" ]; then
            note "[dry-run] 토큰 파일($CCW_CONFIG_DIR/token)이 이미 있습니다. 그대로 둡니다."
        else
            note "[dry-run] ccwatch token init: 토큰 파일을 만들고(권한 0600) 허브에 보낼 [[hosts]] 블록을 출력합니다."
            note "          토큰 자체는 출력하지 않습니다."
        fi
        return 0
    fi
    # 이미 읽을 수 있는 토큰이 있는지 먼저 봅니다. 있으면 token init 은 건드리지
    # 않고 같은 토큰의 블록만 출력합니다.
    CCW_TOKEN_EXISTS=0
    if CCWATCH_CONFIG="$CCW_CONFIG" "$CCW_BIN" token show-hash >/dev/null 2>&1; then
        CCW_TOKEN_EXISTS=1
    fi
    # 토큰을 만듭니다(있으면 그대로). 이름을 정했을 때만 --host 를 넘깁니다.
    set -- token init
    if [ -n "$CCW_HOST" ]; then
        set -- "$@" --host "$CCW_HOST"
    fi
    CCW_BLOCK=$(CCWATCH_CONFIG="$CCW_CONFIG" "$CCW_BIN" "$@") || die "토큰을 만들지 못했습니다(위의 오류 참고)."
    if [ "$CCW_TOKEN_EXISTS" = 1 ]; then
        note "기존 토큰을 그대로 씁니다. 허브가 아직 이 기기를 모른다면 아래 블록을 운영자에게 보내십시오."
        printf '%s\n' "$CCW_BLOCK"
    else
        print_block_box
    fi
}

# ---- [6/7] hook ----

install_hooks() {
    step 6 "hook 설치"
    if [ "$CCW_NO_HOOKS" = 1 ]; then
        note "--no-hooks: 건너뜁니다. 나중에 'ccwatch install-hooks' 로 설치할 수 있습니다."
    elif [ "$CCW_DRY_RUN" = 1 ]; then
        note "[dry-run] ccwatch install-hooks 를 실행합니다. 기존 hook(cc-status 따위)은 그대로 두고"
        note "          settings.json 의 16 이벤트에 ccwatch hook 을 덧붙입니다. 다시 실행하면 바뀌는 것이 없습니다."
    else
        note "$HOME/.claude/settings.json 에 ccwatch hook 을 덧붙입니다(기존 hook은 그대로 둡니다)."
        if ! CCWATCH_CONFIG="$CCW_CONFIG" "$CCW_BIN" install-hooks; then
            die "hook 을 설치하지 못했습니다(위의 오류 참고). Claude Code 가 아직 설치돼 있지 않다면 --no-hooks 로 다시 실행하십시오."
        fi
    fi
}

# ---- [7/7] 서비스 ----

# sed 치환에 쓸 수 있게 역빗금·세로선·& 를 이스케이프합니다.
sed_escape() {
    printf '%s\n' "$1" | sed -e 's/[\\|&]/\\&/g'
}

# LaunchAgent plist 입니다. deploy/launchd/com.ccwatch.agent.plist 와 글이 같아야
# 합니다(시험이 확인합니다). `__HOME__` 만 홈 경로로 바꿉니다.
render_plist() {
    sed -e "s|__HOME__/.local/state/ccwatch/agent.log|$CCW_LOG_SED|g" \
        -e "s|__HOME__|$CCW_HOME_SED|g" <<'CCWATCH_PLIST'
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
  <!--
    ccwatch 에이전트 (macOS 사용자 LaunchAgent).
    설치 방법과 자리표시자 치환은 docs/deploy.md의 "Mac 에이전트 설치"를 보십시오.

    자리표시자:
      __HOME__  사용자 홈 디렉터리의 절대 경로 (예: /Users/alice)

    LaunchAgent(GUI 세션)로 띄우는 이유(설계 §9): 사용자 세션 안에서 돌아야
    원격 resume(M3)이 실행하는 `claude`가 로그인 키체인을 쓸 수 있습니다.
    비대화형 SSH에서는 `claude` 로그인이 되지 않는 것이 확인되어 있습니다.
    홈 볼륨 안의 경로만 씁니다. launchd 작업은 TCC 허용 없이 외장 볼륨을
    읽지 못합니다.

    원격 조작은 이 plist가 켜지 않습니다. 기기 설정(config.toml)의
    `[agent] remote_actions`로 켭니다(docs/deploy.md §4.6).
  -->

  <key>Label</key>
  <string>com.ccwatch.agent</string>

  <key>ProgramArguments</key>
  <array>
    <string>__HOME__/.local/bin/ccwatch</string>
    <string>agent</string>
    <string>--config</string>
    <string>__HOME__/.config/ccwatch/config.toml</string>
  </array>

  <!-- launchd는 PATH를 물려주지 않습니다. tmux(원격 resume, 3.3 이상)를 찾고
       능력(capabilities)을 알리려면 PATH가 필요합니다. `claude`는 이 PATH에 없어도
       됩니다. 에이전트가 `~/.local/bin/claude`를 마지막으로 찾습니다. -->
  <key>EnvironmentVariables</key>
  <dict>
    <key>PATH</key>
    <string>/opt/homebrew/bin:/usr/local/bin:/usr/bin:/bin:/usr/sbin:/sbin</string>
    <!-- 로그 수준을 바꾸려면 주석을 풀고 값을 고치십시오 (예: ccwatch_agent=debug). -->
    <!--
    <key>RUST_LOG</key>
    <string>info</string>
    -->
  </dict>

  <key>RunAtLoad</key>
  <true/>

  <!-- 0이 아닌 종료 코드로 끝날 때만 다시 띄웁니다. SIGTERM(exit 0)로 멈춘 것은
       사용자의 뜻이므로 되살리지 않습니다. -->
  <key>KeepAlive</key>
  <dict>
    <key>SuccessfulExit</key>
    <false/>
  </dict>

  <!-- 설정이 잘못되어 거듭 실패하더라도 10초에 한 번만 다시 시도합니다. -->
  <key>ThrottleInterval</key>
  <integer>10</integer>

  <!-- 종료: `launchctl bootout`이 SIGTERM을 보냅니다. 에이전트는 진행 중인
       요청을 마무리하고 커서를 저장한 뒤 exit 0으로 끝납니다. -->
  <key>ExitTimeOut</key>
  <integer>60</integer>

  <!-- 에이전트 로그는 stderr(tracing)로 나갑니다. 부모 디렉터리가 미리 있어야 합니다:
       mkdir -p ~/.local/state/ccwatch -->
  <key>StandardErrorPath</key>
  <string>__HOME__/.local/state/ccwatch/agent.log</string>
  <key>StandardOutPath</key>
  <string>/dev/null</string>
</dict>
</plist>
CCWATCH_PLIST
}

# systemd user 유닛입니다. deploy/systemd/ccwatch-agent.service 와 글이 같아야
# 합니다(시험이 확인합니다). `%h` 는 systemd 가 스스로 바꿉니다.
render_unit() {
    cat <<'CCWATCH_UNIT'
# ccwatch agent — hook spool을 허브로 옮기는 기기 쪽 상주 프로세스 (Linux·WSL2)
#
# systemd --user 서비스로 띄웁니다. macOS에서는 deploy/launchd/의 LaunchAgent를
# 씁니다. 보통은 설치 스크립트(deploy/install.sh)가 이 파일을 그대로
# ~/.config/systemd/user/에 넣어 주므로 손으로 설치할 일은 거의 없습니다. 손으로
# 하는 예비 절차는 docs/deploy.md §9에 있습니다.
#
#   mkdir -p ~/.config/systemd/user
#   install -m 0644 deploy/systemd/ccwatch-agent.service ~/.config/systemd/user/
#   systemctl --user daemon-reload && systemctl --user enable --now ccwatch-agent
#   journalctl --user -u ccwatch-agent -f
#
# 설정과 토큰은 사용자 홈에 둡니다(~/.config/ccwatch/config.toml, 토큰 파일 0600).
#
# WSL2에는 두 가지가 필요합니다.
#   - systemd: /etc/wsl.conf 에 `[boot]` `systemd=true` 을 넣고 Windows에서
#     `wsl --shutdown` 을 실행합니다. systemd 없이는 이 서비스를 띄울 수 없습니다.
#   - linger: 기본값에서는 마지막 셸이 닫히면 user 서비스가 멈춥니다. 오래 돌리려면
#     `sudo loginctl enable-linger $USER` 를 실행합니다.

[Unit]
Description=ccwatch agent (ships the hook spool to the hub)
After=network-online.target
Wants=network-online.target

[Service]
Type=exec
# %h 는 사용자 홈 디렉터리입니다.
ExecStart=%h/.local/bin/ccwatch agent --config %h/.config/ccwatch/config.toml

# user 서비스는 셸의 PATH를 물려받지 않습니다. 에이전트가 `claude`(원격 resume)와
# `tmux`를 이 경로에서 찾습니다. `claude`는 없으면 %h/.local/bin/claude 도 봅니다.
Environment=PATH=%h/.local/bin:/usr/local/bin:/usr/bin:/bin

Restart=on-failure
RestartSec=10
KillSignal=SIGTERM
# 에이전트의 종료 상한보다 깁니다. 진행 중인 요청(최대 30초)을 마무리고, 받아 둔
# 원격 조작(최대 30초)을 끝낸 뒤 커서를 저장하고 exit 0으로 끝납니다.
TimeoutStopSec=75

[Install]
WantedBy=default.target
CCWATCH_UNIT
}

service_macos() {
    CCW_UID=$(id -u)
    CCW_UNIT_DIR="$HOME/Library/LaunchAgents"
    CCW_PLIST="$CCW_UNIT_DIR/com.ccwatch.agent.plist"
    CCW_LOG="$CCW_STATE_DIR/agent.log"
    # 홈이 외장 볼륨에 있으면 launchd 가 ~/Library/LaunchAgents 의 plist 를
    # 거부합니다(Input/output error). plist 와 로그를 내장 디스크에 둡니다.
    CCW_MOUNT=$(df -P "$HOME" | awk 'NR==2 {print $NF}')
    if [ -z "$CCW_MOUNT" ]; then
        die "홈 디렉터리가 있는 볼륨을 알 수 없습니다(df)."
    fi
    if [ "$CCW_MOUNT" != / ] && [ "$CCW_MOUNT" != /System/Volumes/Data ]; then
        CCW_EXTERNAL_HOME=1
        CCW_UNIT_DIR=/Users/Shared/ccwatch
        CCW_PLIST="$CCW_UNIT_DIR/com.ccwatch.agent.plist"
        CCW_LOG="$CCW_UNIT_DIR/agent.log"
        note "홈이 외장 볼륨($CCW_MOUNT)에 있어 plist 와 로그를 /Users/Shared/ccwatch 에 둡니다."
    fi
    if [ "$CCW_DRY_RUN" = 1 ]; then
        note "[dry-run] $CCW_PLIST 를 쓰고(plutil -lint 로 검사) 다음을 실행합니다."
        note "          launchctl bootout gui/$CCW_UID/com.ccwatch.agent (없어도 실패로 보지 않음)"
        note "          launchctl bootstrap gui/$CCW_UID $CCW_PLIST"
        note "          launchctl kickstart -k gui/$CCW_UID/com.ccwatch.agent"
        if [ "$CCW_EXTERNAL_HOME" = 1 ]; then
            note "[dry-run] 재부팅 뒤 자동 시작은 사용자가 직접(관리자 비밀번호 필요):"
            note "          sudo install -m 644 -o root -g wheel $CCW_PLIST /Library/LaunchAgents/"
        fi
        return 0
    fi
    mkdir -p "$CCW_UNIT_DIR" "$CCW_STATE_DIR"
    CCW_HOME_SED=$(sed_escape "$HOME")
    CCW_LOG_SED=$(sed_escape "$CCW_LOG")
    render_plist >"$CCW_UNIT_DIR/.ccwatch-agent.plist.tmp"
    if ! plutil -lint "$CCW_UNIT_DIR/.ccwatch-agent.plist.tmp" >/dev/null; then
        die "LaunchAgent plist 가 올바르지 않습니다. 운영자에게 알려 주십시오."
    fi
    mv -f "$CCW_UNIT_DIR/.ccwatch-agent.plist.tmp" "$CCW_PLIST"
    # 이미 떠 있으면 멈춥니다. 처음이라 없어도 실패로 보지 않습니다.
    launchctl bootout "gui/$CCW_UID/com.ccwatch.agent" >/dev/null 2>&1 || true
    # bootout 은 에이전트가 다 내려가기 전에 돌아옵니다. 그 사이에 bootstrap 하면
    # "5: Input/output error" 로 실패합니다. 사라질 때까지(최대 60초) 기다립니다.
    # 에이전트는 SIGTERM 뒤 보내던 요청을 마치느라 수십 초 걸릴 수 있습니다.
    CCW_WAIT=0
    while launchctl print "gui/$CCW_UID/com.ccwatch.agent" >/dev/null 2>&1; do
        if [ "$CCW_WAIT" -ge 60 ]; then
            die "이전 에이전트가 60초 안에 내려가지 않았습니다. 잠시 뒤 다시 실행하십시오."
        fi
        sleep 1
        CCW_WAIT=$((CCW_WAIT + 1))
    done
    CCW_TRY=1
    until launchctl bootstrap "gui/$CCW_UID" "$CCW_PLIST" 2>/dev/null; do
        if [ "$CCW_TRY" -ge 5 ]; then
            launchctl bootstrap "gui/$CCW_UID" "$CCW_PLIST" || true
            die "launchctl bootstrap 에 실패했습니다. 화면에 로그인한 상태인지 확인하십시오(비대화형 SSH 에서는 안 될 수 있습니다)."
        fi
        sleep 2
        CCW_TRY=$((CCW_TRY + 1))
    done
    launchctl kickstart -k "gui/$CCW_UID/com.ccwatch.agent"
    note "등록함: $CCW_PLIST (로그: $CCW_LOG)"
    if [ "$CCW_EXTERNAL_HOME" = 1 ]; then
        note "재부팅 뒤 자동 시작은 한 번 직접 해야 합니다(관리자 비밀번호 필요). 이 스크립트는 sudo 를 쓰지 않습니다."
        note "    sudo install -m 644 -o root -g wheel $CCW_PLIST /Library/LaunchAgents/"
    fi
}

service_linux() {
    CCW_UNIT_DIR="$HOME/.config/systemd/user"
    CCW_UNIT="$CCW_UNIT_DIR/ccwatch-agent.service"
    if [ "$CCW_SYSTEMD" != 1 ] || ! command -v systemctl >/dev/null 2>&1; then
        # 감독 프로그램을 지어내지 않습니다. 할 수 있는 두 가지를 알리고 끝냅니다.
        note "주의: 이 기기에는 돌고 있는 systemd 가 없어 에이전트를 자동으로 띄우지 않습니다."
        if [ "$CCW_WSL" = 1 ]; then
            note "  1) WSL2 에 systemd 를 켭니다. /etc/wsl.conf 에 다음을 넣은 뒤 Windows 에서"
            note "     'wsl --shutdown' 을 실행하고, 이 설치 명령을 다시 실행하십시오."
            note "          [boot]"
            note "          systemd=true"
        else
            note "  1) systemd 를 pid 1 로 띄우는 환경에서 다시 실행하십시오."
        fi
        note "  2) 직접 띄우기: ccwatch agent"
        return 0
    fi
    if [ "$CCW_DRY_RUN" = 1 ]; then
        note "[dry-run] $CCW_UNIT 를 쓰고 다음을 실행합니다."
        note "          systemctl --user daemon-reload"
        note "          systemctl --user enable --now ccwatch-agent"
        note "          systemctl --user restart ccwatch-agent"
        return 0
    fi
    mkdir -p "$CCW_UNIT_DIR"
    render_unit >"$CCW_UNIT.new"
    chmod 0644 "$CCW_UNIT.new"
    mv -f "$CCW_UNIT.new" "$CCW_UNIT"
    if ! systemctl --user daemon-reload; then
        die "systemctl --user daemon-reload 에 실패했습니다. 이 사용자의 systemd 세션이 살아 있는지 확인하십시오."
    fi
    systemctl --user enable --now ccwatch-agent
    systemctl --user restart ccwatch-agent
    note "등록함: $CCW_UNIT (로그: journalctl --user -u ccwatch-agent -f)"
    # linger 가 꺼져 있으면 마지막 셸이 닫힐 때 user 서비스가 멈춥니다.
    CCW_LINGER=$(loginctl show-user "$(id -un)" --property=Linger 2>/dev/null) || CCW_LINGER=''
    if [ "$CCW_LINGER" != "Linger=yes" ]; then
        note "주의: 이 사용자의 linger 가 꺼져 있습니다. WSL2 는 마지막 셸이 닫히면 user 서비스를 멈춥니다."
        note "    다음을 한 번 실행하십시오(관리자 비밀번호가 필요할 수 있습니다)."
        note "    sudo loginctl enable-linger $(id -un)"
    fi
}

install_service() {
    step 7 "서비스 등록"
    if [ "$CCW_NO_SERVICE" = 1 ]; then
        note "--no-service: 건너뜁니다. 에이전트는 'ccwatch agent' 로 직접 띄울 수 있습니다."
    elif [ "$CCW_OS" = Darwin ]; then
        service_macos
    elif [ "$CCW_OS" = Linux ]; then
        service_linux
    else
        note "이 플랫폼에는 등록할 서비스가 없습니다. 'ccwatch agent' 를 직접 띄우십시오."
    fi
}

# ---- 끝 ----

finish() {
    printf '\n%s\n' "[확인] ccwatch agent --check"
    if [ "$CCW_DRY_RUN" = 1 ]; then
        note "[dry-run] 설치를 마친 뒤 ccwatch agent --check 가 설정·토큰·허브 연결을 한 번 확인합니다."
    else
        # 통과하지 못해도 설치는 끝난 것입니다. 처음 설치라면 허브가 아직 이 기기의
        # 해시를 모르므로 401 이 나옵니다. 그 뜻은 check 의 출력에 적혀 있습니다.
        if ! CCWATCH_CONFIG="$CCW_CONFIG" "$CCW_BIN" agent --check --config "$CCW_CONFIG"; then
            note "확인을 통과하지 못했습니다. 처음 설치라면 [5/7] 의 블록을 운영자에게 보내고, 허브를 다시 시작한 뒤"
            note "          'ccwatch agent --check' 를 다시 실행해 보십시오."
        fi
    fi
    note "화면: $CCW_HUB/"
}

main() {
    trap on_exit EXIT
    # 신호를 받으면 exit 으로 끝내어 EXIT 함정(임시 디렉터리 정리)이 반드시 돕니다.
    # `curl … | sh` 에서 Ctrl-C 는 sh 에도 SIGINT 로 갑니다.
    trap 'exit 1' HUP INT TERM
    parse_options "$@"
    validate
    detect_platform
    if [ "$CCW_DRY_RUN" = 1 ]; then
        say "ccwatch 기기 설치 (dry-run: 아무것도 바꾸지 않습니다)"
    else
        say "ccwatch 기기 설치"
    fi
    check_hub
    show_platform
    install_binary
    write_config
    make_token
    install_hooks
    install_service
    finish
}

main "$@" </dev/null

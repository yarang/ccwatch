# ccwatch hub 외부 감시(watchdog)

`deploy/watchdog/`는 `ccwatch` 허브와 분리된 소형 Linux 서버에서 `systemd --user` 타이머로 1분마다 허브의 `/healthz`를 점검하고, 장애 발생 시 `ntfy`와 Mattermost Incoming Webhook으로 알림을 보내는 범용 외부 감시 도구 모음입니다.

허브 VM 자체가 중단되거나 tailnet 경로가 끊어지면 허브 내부의 알림 기능과 같은 VM의 Mattermost도 함께 동작하지 않습니다. 외부 감시 서버에서 `ntfy` 같은 별도 경로로 알림을 보내면 허브 전체 장애도 즉시 인지할 수 있습니다.

## 1. 동작 개요와 장애 원인 분류

`ccwatch-watchdog.sh`는 `bash`와 `curl`, 기본 coreutils만으로 동작하며 Python 같은 추가 런타임이 필요하지 않습니다.

- 매 실행마다 `${HUB_URL}/healthz`에 GET 요청을 보내 HTTP `200` 여부를 확인합니다.
- 정상 상태에서는 조용히 종료하며(로그 미출력, `--verbose` 지정 시에만 출력), 허브 장애를 감지하더라도 종료 코드 `0`을 반환해 `systemd` 유닛 실패가 누적되지 않게 합니다. 설정 오류가 있을 때만 종료 코드 `2`를 반환합니다.
- 연속 실패 횟수가 `FAIL_THRESHOLD`(기본 3회)에 도달하면 최초 알림을 보내고, 이후 장애가 지속되면 `REMIND_MINUTES`(기본 60분)마다 재알림을 보냅니다.
- 허브가 다시 `200`을 반환하고 기존 상태가 알림 중(`alerting=1`)이었다면 설정된 모든 채널에 복구 알림(`✅ <LABEL> 복구: 약 N분 동안 응답 없었음`)을 보내고 상태를 초기화합니다.

실패 시 `MM_PING_URL`과 `INTERNET_CHECK_URL`의 응답을 함께 확인해 원인을 다음 세 가지로 분류합니다.

| 내부 분류 (`kind`) | 한국어 표기 | 판정 조건 | 알림 채널 동작 | `alerting` 상태 |
|---|---|---|---|---|
| `hub-process` | `hub 프로세스` | `MM_PING_URL` HTTP `200` 응답 | Mattermost + ntfy 모두 전송 | 임계치 도달 시 `1`로 전환 |
| `vm-or-path` | `VM 또는 tailnet 경로` | `MM_PING_URL` 실패(또는 미설정) && `INTERNET_CHECK_URL` HTTP 응답 수신 | ntfy로 전송 (Mattermost도 시도하되 실패해도 오류로 처리하지 않음) | 임계치 도달 시 `1`로 전환 |
| `watchdog-network` | `감시 서버 네트워크` | `MM_PING_URL` 실패 && `INTERNET_CHECK_URL` 도달 불가 | 원격 전송 불가 — 로컬 로그만 기록 | 변경하지 않음(`0` 유지, 실패 횟수만 계속 누적) |

> `watchdog-network` 상태에서 `alerting`을 올리지 않으므로, 감시 서버의 인터넷 연결이 복구된 뒤에도 허브가 여전히 응답하지 않으면 즉시 실제 알림이 전송됩니다.

## 2. 설정 키 (`~/.config/ccwatch-watchdog/env`)

설정 파일은 `bash`가 `source`하지 않고 알려진 `KEY=VALUE` 줄만 안전하게 파싱합니다. 알 수 없는 키가 있거나 필수 값(`HUB_URL`)이 빠지면 종료 코드 `2`로 종료합니다.

| 키 | 필수 여부 | 기본값 | 비밀 여부 | 설명 |
|---|---|---|---|---|
| `HUB_URL` | 필수 | 없음 | 아니오 | 감시 대상 허브 기본 주소 (예: `http://hub:7878`). `${HUB_URL}/healthz`를 조회합니다. |
| `MM_PING_URL` | 선택 | 없음 | 아니오 | 같은 VM의 Mattermost 상태 확인 주소 (예: `http://hub:8065/api/v4/system/ping`). |
| `MM_WEBHOOK_URL` | 선택 | 없음 | **비밀** | Mattermost Incoming Webhook URL. |
| `NTFY_URL` | 선택 | 없음 | **비밀** | 전체 ntfy 토픽 URL (예: `https://ntfy.sh/<random-topic>`). |
| `NTFY_TOKEN` | 선택 | 없음 | **비밀** | ntfy 인증 토큰. 설정 시 `Authorization: Bearer <token>` 헤더를 추가합니다. |
| `INTERNET_CHECK_URL` | 선택 | `https://ntfy.sh/` | 아니오 | 감시 서버 외부 통신 확인 주소. 어떤 HTTP 응답 코드든 수신되면 정상으로 판정합니다. |
| `CHECK_TIMEOUT` | 선택 | `5` | 아니오 | HTTP 점검 타임아웃(초, 양의 정수). |
| `FAIL_THRESHOLD` | 선택 | `3` | 아니오 | 최초 알림을 보내기 위한 연속 실패 횟수(양의 정수). |
| `REMIND_MINUTES` | 선택 | `60` | 아니오 | 장애 지속 시 재알림 간격(분, 양의 정수). |
| `LABEL` | 선택 | `ccwatch hub` | 아니오 | 알림 제목과 본문에 표시할 대상 이름. |

### 보안 주의 사항 (ntfy 토픽 관리)

- 공용 `ntfy.sh` 서버에서 **토픽 이름은 사실상 비밀번호와 같습니다.** 토픽 이름을 아는 누구나 해당 토픽을 구독하거나 메시지를 보낼 수 있습니다.
- 반드시 추측할 수 없는 긴 무작위 문자열을 생성해 사용하십시오(예: `openssl rand -hex 16`).
- 설정 파일(`~/.config/ccwatch-watchdog/env`)은 반드시 권한 `0600`, 디렉터리는 `0700`으로 유지하십시오.
- 스크립트는 로그, `--status`, `--dry-run`, `--test-alert` 출력 어디에도 웹훅 URL 전체, ntfy 토픽, 인증 토큰을 출력하지 않고 마스킹합니다.

## 3. 설치 방법

감시 서버의 **일반 사용자** 계정으로 실행합니다. 사전 요구 사항은 `bash`, `curl`, `systemd` 사용자 세션(linger 활성화)입니다.

```bash
# 1) 실행 계획만 먼저 확인합니다.
bash deploy/watchdog/install-watchdog.sh --dry-run

# 2) 스크립트, systemd --user 유닛, 설정 템플릿을 설치합니다.
bash deploy/watchdog/install-watchdog.sh
```

설치되는 항목은 다음과 같습니다.

- `~/.local/libexec/ccwatch/ccwatch-watchdog.sh` (`0700`)
- `~/.config/systemd/user/ccwatch-watchdog.service` (`0644`)
- `~/.config/systemd/user/ccwatch-watchdog.timer` (`0644`, 부팅 2분 후 시작, 1분 주기, `Persistent=false`)
- `~/.config/ccwatch-watchdog/env` (`0600`, 파일이 없을 때만 템플릿 생성 — 기존 파일은 절대 덮어쓰지 않음)
- `~/.local/state/ccwatch-watchdog/` (`0700`, 상태 파일 `state`가 원자적으로 저장됨)

설치 후 다음 순서로 마무리합니다.

```bash
# 1) SSH 로그아웃 후에도 사용자 타이머가 동작하도록 linger를 확인·활성화합니다.
loginctl show-user "$USER" -p Linger
# Linger=no 라면:
sudo loginctl enable-linger "$USER"

# 2) 설정 파일에 HUB_URL과 알림 채널(NTFY_URL, MM_WEBHOOK_URL 등)을 입력합니다.
chmod 0600 ~/.config/ccwatch-watchdog/env
${EDITOR:-vi} ~/.config/ccwatch-watchdog/env

# 3) 알림 채널이 정상 수신되는지 시험합니다.
~/.local/libexec/ccwatch/ccwatch-watchdog.sh --test-alert

# 4) 타이머를 활성화하고 동작을 확인합니다.
systemctl --user enable --now ccwatch-watchdog.timer
systemctl --user list-timers ccwatch-watchdog.timer
```

> 이미 `env` 파일에 유효한 `HUB_URL`이 들어 있는 상태에서 `install-watchdog.sh`를 다시 실행하면 기존 `env`를 보존한 채 스크립트·유닛만 갱신하고 타이머를 자동으로 활성화합니다.

## 4. 시험 및 상태 확인

```bash
# 설정된 모든 채널(ntfy, Mattermost)에 시험 알림 1회 전송 (상태 파일 변경 없음)
~/.local/libexec/ccwatch/ccwatch-watchdog.sh --test-alert

# 실제 전송 없이 예정 알림 내용(마스킹됨)만 확인
~/.local/libexec/ccwatch/ccwatch-watchdog.sh --dry-run --test-alert
~/.local/libexec/ccwatch/ccwatch-watchdog.sh --dry-run --verbose

# 현재 저장된 감시 상태 확인
~/.local/libexec/ccwatch/ccwatch-watchdog.sh --status

# journald 로그 확인
journalctl --user -u ccwatch-watchdog.service -n 30 --no-pager
```

## 5. 안전한 장애 시뮬레이션

실제 허브 프로세스를 내리거나 운영 상태 파일(`~/.local/state/ccwatch-watchdog/state`)을 오염시키지 않고 장애·복구 흐름을 검증하려면, `env` 파일을 임시 경로로 복사해 `HUB_URL`만 열려 있지 않은 로컬 포트로 바꿔 실행합니다.

```bash
TMPDIR_SIM=$(mktemp -d)
chmod 0700 "$TMPDIR_SIM"

# 1) 기존 env를 복사한 뒤 HUB_URL만 미사용 포트로 덮어씁니다.
cp ~/.config/ccwatch-watchdog/env "${TMPDIR_SIM}/env"
chmod 0600 "${TMPDIR_SIM}/env"
# 편집기로 HUB_URL=http://127.0.0.1:19999 로 수정합니다.
${EDITOR:-vi} "${TMPDIR_SIM}/env"

# 2) 별도 --state 파일로 3회 실행해 최초 알림 발생을 확인합니다.
#    실제 전송 전 --dry-run으로 먼저 확인하고, 실제 수신까지 보려면 --dry-run을 뺍니다.
for i in 1 2 3; do
  ~/.local/libexec/ccwatch/ccwatch-watchdog.sh \
    --config "${TMPDIR_SIM}/env" \
    --state "${TMPDIR_SIM}/state"
done

# 3) 상태 확인
~/.local/libexec/ccwatch/ccwatch-watchdog.sh \
  --config "${TMPDIR_SIM}/env" \
  --state "${TMPDIR_SIM}/state" \
  --status

# 4) 복구 시뮬레이션: 기존 정상 env와 임시 --state로 1회 실행합니다.
~/.local/libexec/ccwatch/ccwatch-watchdog.sh \
  --config ~/.config/ccwatch-watchdog/env \
  --state "${TMPDIR_SIM}/state"

# 5) 임시 파일 정리
rm -rf "$TMPDIR_SIM"
```

## 6. 제거 방법

```bash
# 타이머 중지·비활성화, 유닛 파일 및 스크립트 삭제 (env와 state는 보존)
bash deploy/watchdog/install-watchdog.sh --uninstall

# 설정(env)과 상태 파일까지 모두 삭제
bash deploy/watchdog/install-watchdog.sh --uninstall --purge
```

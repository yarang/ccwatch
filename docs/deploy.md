# ccwatch 배포 안내

> 적용 범위는 M1(에이전트·허브·첫 화면), M2(세션 상세·확인함·알림), M3(원격 kill·resume), M4(설치 스크립트·WSL2·휴대폰 화면), M5(Mattermost 슬래시 명령 `/ccw`와 채널의 고정 상태 글), M6 1단계(상태 전이 기록과 세션 맵 JSON API)와 M6 2단계(구조 맵 SVG와 웹 UI "맵" 탭, §3.8), M6 3단계(타임라인 SVG와 웹 UI "타임라인" 탭, §3.8), M6 4단계(Mattermost `/ccw map`, §3.7), M6 후속(타임라인의 제목·메시지 표시, §3.8), M7 1단계(활동 데이터, §3.9), M7 2단계(웹 UI "흐름" 탭, §3.10)와 M7 3단계(흐름 탭의 다시보기, §3.11), M7 4단계(세션 상세의 대화 흐름, §3.12), M8 1단계(토큰 사용량 수집과 API, §3.13), M8 2단계(토큰 사용량 화면과 제공자, §3.14)입니다. 원격 조작은 기본값으로 꺼져 있고 켜는 법은 §4.6에 있습니다.
>
> **검증 상태(2026-12-05):** 기본 설치 절차의 상당 부분은 자동 시험과 루프백(`127.0.0.1`)
> 실행으로 확인했고, 그 밖의 명령(`tailscale serve`, `launchctl`, `systemctl`)은 일반 절차로
> 정리했습니다. 처음 설치할 때는 한 줄씩 결과를 확인하세요.
>
> **원격 조작(M3)도 같습니다.** 검증된 kill과 tmux 안의 resume은 루프백 시험에서 실제 프로세스와 실제
> tmux을 상대로 동작했습니다. 실제 기기의 LaunchAgent에서 resume된 `claude`가 로그인 상태로 뜨는지는
> 아직 직접 보지 못했습니다(설계 §12-5는 `claude auth status`로만 확인했습니다).
>
> **M4(2026-12-06): 설치 스크립트.** 스크립트(`deploy/install.sh`)는 빌드 Mac에서 루프백
> 허브를 상대로 끝까지 실행해 봤습니다. 내려받기·검사·설치, 토큰 만들기, hook 등록,
> `ccwatch agent --check`, 그리고 다시 실행까지 자동 시험(`cargo test -p ccwatch --test
> installer`)으로 확인했습니다. 서비스 등록 단계(launchd·systemd)의 출력은 `--dry-run`으로만
> 보았고, 실제로 등록하지는 않았습니다. **WSL2 기기에서는 아직 한 번도 실행하지 못했습니다.**
> 처음 붙일 때는 아래 순서대로 한 단계씩 결과를 확인하세요.
>
> **M5(2026-12-09): Mattermost 슬래시 명령.** 자동 시험과 실제 Mattermost(Team Edition 11.11.5)에서
> `/ccw ls`가 본인에게만 보이는 표로 응답하는 것을 확인했습니다. `show`·`kill`·`resume`은
> 자동 시험만 통과했습니다.
>
> **M5 2단계(2026-12-09): 고정 상태 글.** 자동 시험만 통과했습니다. 실제 Mattermost에서
> 토큰 발급과 고정 글이 동작하는지는 아직 확인하지 못했습니다(§3.7).

## 새 기기 추가 (설치 스크립트)

허브를 한 번 준비해 두면 새 기기는 **한 줄**로 끝납니다. 토큰은 기기 안에서 만들어지고
기기 밖으로 나가는 것은 해시뿐입니다. 수동 절차는 아래 §3·§4·§9에 그대로 남아 있습니다
(스크립트를 쓸 수 없을 때의 예비 절차입니다).

### 운영자: 허브 준비 (한 번)

1. 빌드 Mac에서 실행 파일을 만듭니다.

   ```sh
   sh scripts/build-dist.sh
   ```

   `dist/`에 `ccwatch-aarch64-apple-darwin`, `ccwatch-x86_64-unknown-linux-musl`,
   `ccwatch-aarch64-unknown-linux-musl`, `SHA256SUMS`가 생깁니다. 올리지는 않습니다.
   필요한 것은 `zig`, `cargo-zigbuild`(`cargo install cargo-zigbuild`), `shasum`, 그리고
   musl 두 대상의 표준 라이브러리(`rustup target add x86_64-unknown-linux-musl
   aarch64-unknown-linux-musl`)입니다. Intel Mac용(`x86_64-apple-darwin`)은 만들지
   않습니다. Linux용은 musl 대상으로 정적 빌드하는 뜻입니다(배포본의 glibc와 무관하게
   도는 것이 목표). **`build-dist.sh`는 아직 한 번도 돌려 보지 않았습니다.**

2. 허브 VM의 dist 디렉터리에 복사합니다.

   ```sh
   sudo install -d -o ccwatch -g ccwatch -m 0755 /var/lib/ccwatch/dist
   sudo install -m 0644 dist/ccwatch-* dist/SHA256SUMS /var/lib/ccwatch/dist/
   ```

3. `hub.toml`에 `[dist]` 표를 넣고 허브를 다시 시작합니다.

   ```toml
   [dist]
   dir = "/var/lib/ccwatch/dist"          # ccwatch-<대상> 파일과 SHA256SUMS
   public_url = "http://100.64.0.10:7878" # 설치 스크립트에 적어 넣을 허브 주소 (예: http://hub.example.internal:7878)
   ```

   `public_url`은 기기가 허브에 닿는 주소입니다(Headscale 배포라면 §3.5의 tailnet
   주소). 끝의 `/`는 있어도 없어도 됩니다. 표가 없으면 `/install.sh`와 `/dist/…`는
   404입니다. 확인은 `curl -fsSL http://<허브>:7878/install.sh | head -3`으로 합니다.

### 사용자: 한 줄 (기기의 셸에 붙여 넣기)

**방법 1 — 허브에서 받기** (허브에 `[dist]`가 켜져 있을 때, 실행 파일 출처 기본값은 허브 `/dist/`):

```sh
curl -fsSL http://100.64.0.10:7878/install.sh | sh -s -- --host linux-a
```

**방법 2 — GitHub에서 직접 받기** (허브 `[dist]` 없이 GitHub Releases에서 실행 파일을 받을 때, `--hub` 필수·출처 기본값 `latest`):

```sh
curl -fsSL https://raw.githubusercontent.com/yarang/ccwatch/main/deploy/install.sh | sh -s -- --hub http://100.64.0.10:7878 --host linux-a
```

`--host`는 허브 `hub.toml`의 `[[hosts]] name`과 같은 기기 이름입니다(영문 소문자·
숫자·하이픈, 32자 이내). 첫 설치에만 붙입니다. 스크립트는 일곱 단계를 차례로 돌며
각 단계에서 한국어 한 줄을 남깁니다.

| 단계 | 하는 일 |
|---|---|
| 1 | 허브에 닿는지(`/healthz`) 봅니다(`--dry-run`에서는 네트워크 요청 생략). WSL2는 Windows에서 Tailscale이 켜져 있어야 합니다 |
| 2 | 플랫폼을 정합니다(macOS arm64, Linux x86_64, Linux aarch64). 그 밖은 멈춥니다 |
| 3 | 실행 파일과 `SHA256SUMS`를 내려받아(허브 `/dist/` 또는 GitHub Releases) 검사하고 `~/.local/bin/ccwatch`에 둡니다(`0755`). 이전 것은 `ccwatch.prev`로 남깁니다 |
| 4 | `~/.config/ccwatch/config.toml`이 없으면 만듭니다(`host`, `[agent] hub_url`). 있으면 건드리지 않고 `host`만 `--host`와 맞는지 봅니다 |
| 5 | `ccwatch token init`: 토큰 파일이 없으면 만듭니다(`0600`). **해시 블록**을 표시가 붙은 상자 안에 보여 줍니다 |
| 6 | `ccwatch install-hooks`: `~/.claude/settings.json`의 16 이벤트에 hook을 덧붙입니다. 기존 hook(cc-status 따위)은 그대로 둡니다 |
| 7 | 서비스를 등록합니다. macOS는 LaunchAgent, systemd가 도는 Linux는 user 서비스 |
| 끝 | `ccwatch agent --check`의 결과와 화면 주소를 보여 줍니다 |

선택지는 `--help`에 다 있습니다.

- `--hub URL`: 스크립트에 적힌 허브 주소 대신 다른 주소를 씁니다. GitHub에서 스크립트를
  직접 실행할 때는 필수입니다.
- `--release TAG`: GitHub Releases에서 실행 파일과 `SHA256SUMS`를 내려받습니다(`latest`
  또는 `vX.Y.Z`). 허브에서 내려받은 스크립트의 기본값은 허브 `/dist/`, GitHub에서 직접
  받은 스크립트의 기본값은 `latest`입니다.
- `--repo OWNER/NAME`: GitHub Releases 저장소를 지정합니다(기본값: `yarang/ccwatch`).
- `--allow-remote kill,resume`: 첫 설치 때 `remote_actions`를 적습니다. 기본값은
  끄기입니다(§4.6).
- `--no-hooks`, `--no-service`: 6·7단계를 건너뜁니다.
- `--dry-run`: 할 일만 출력하고 아무것도 바꾸지 않습니다(네트워크 요청도 하지 않음).

스크립트가 지키는 것:

- **토큰은 출력하지 않습니다.** 5단계에서 나가는 것은 해시뿐입니다.
- **`sudo`를 쓰지 않습니다.** 관리자 권한이 필요한 일(재부팅 뒤 자동 시작, linger)은
  명령을 출력만 합니다.
- 건드리는 곳은 `~/.local/bin`, `~/.config/ccwatch`, `~/.config/systemd/user`,
  `~/Library/LaunchAgents`, `/Users/Shared/ccwatch`(홈이 외장 볼륨인 Mac), 그리고
  `install-hooks`가 이미 고치는 `~/.claude/settings.json`뿐입니다.
- 실행 파일은 허브 `/dist/`와 GitHub Releases 어느 쪽이든 `SHA256SUMS`로 검사합니다.
  허브에서 받을 때는 체크섬 파일도 같은 허브에서 받으므로 깨진 다운로드를 막는 용도이며
  허브는 tailnet 안의 신뢰하는 기기여야 합니다(§6).

### 운영자: 해시 블록 받기

처음 설치하면 5단계가 상자 안에 이 블록을 보여 줍니다.

```toml
[[hosts]]
name = "linux-a"
token_sha256 = "<64자 16진수>"
```

블록을 `hub.toml`에 붙여 넣고 허브를 다시 시작합니다(§3.3). 해시는 비밀이 아니라서
어떤 채널로 보내도 됩니다. 토큰 자체는 기기 밖으로 나가지 않습니다.

### 사용자: 확인

```sh
ccwatch agent --check
```

`OK host=linux-a hub=… remote_actions=[] tmux=…` 한 줄이면 끝입니다(exit 0). 허브를
다시 시작하기 전이라면 이렇게 나옵니다(exit 1).

```text
FAIL heartbeat: the hub answered 401 Unauthorized: hash not in hub.toml yet — …
```

토큰이 틀렸다는 뜻이 아니라 **허브가 아직 이 기기의 해시를 모른다**는 뜻입니다.
단계마다 실패한 곳(`config`·`token`·`health`·`heartbeat`)과 다음에 할 일이 같은 줄에
적힙니다. 블록을 잊어버렸으면 `ccwatch token show-hash`로 다시 봅니다.

### 다시 실행 (올리기)

같은 명령을 다시 붙여 넣습니다. 실행 파일을 올리고 서비스를 다시 띄웁니다. 토큰·
설정·hook은 그대로입니다. 기존 설정의 `host`가 `--host`와 다르면 멈춥니다.

## 1. 구성

구조와 설계 근거는 [design.md](design.md)의 §3·§9에 있습니다.

- **허브** 한 대: Linux VM (`hub.example.internal`). 이벤트를 모아 SQLite에 저장하고 화면을 내보냅니다.
- **에이전트**: 기기마다 하나. `ccwatch hook`이 쓴 spool을 허브로 옮기고 30초마다 하트비트를 보냅니다.
- **연결은 기기 → 허브 한 방향**입니다. 기기에는 열린 포트가 없습니다.

| 것 | 허브 (Linux VM) | 기기 (Mac · Linux/WSL2) |
|---|---|---|
| 실행 파일 | `/usr/local/bin/ccwatch` | `~/.local/bin/ccwatch` |
| 설정 | `/etc/ccwatch/hub.toml` | `~/.config/ccwatch/config.toml` |
| 토큰 | 해시만 `hub.toml`에 | `~/.config/ccwatch/token` (권한 `0600`) |
| 데이터 | `/var/lib/ccwatch/hub.db` | `~/.local/state/ccwatch/` |
| 로그 | `journalctl -u ccwatch-hub` | `~/.local/state/ccwatch/agent.log` |
| 실행 | systemd 시스템 서비스 | macOS: launchd LaunchAgent · Linux: systemd user 서비스 |

## 2. 빌드

실행 파일 하나(`ccwatch`)가 hook·ls·agent·hub를 모두 담습니다.

```sh
cargo build --release
# → target/release/ccwatch
```

허브용 바이너리는 **VM 안에서** 같은 명령으로 만드는 것이 가장 단순합니다. SQLite를
실행 파일에 포함(`rusqlite`의 `bundled`)하므로 C 컴파일러가 필요합니다.

```sh
sudo apt install -y build-essential curl
curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs | sh   # rustup (VM이 aarch64일 때)
```

Mac에서 Linux용으로 교차 컴파일할 수도 있지만 대상 아키텍처의 링커를 따로 준비해야
합니다. 이 문서는 다루지 않습니다.

기기에 설치할 실행 파일까지 한 번에 만들려면 `sh scripts/build-dist.sh`를 씁니다(M4).
Apple Silicon Mac용 하나와 Linux용 둘(x86_64·aarch64, musl 정적 빌드)을 `dist/`에
모으고 `dist/SHA256SUMS`를 씁니다. Linux용은 `cargo zigbuild`(zig의 C 컴파일러와
링커)로 만들므로 링커를 따로 준비하지 않아도 됩니다. 올리지는 않습니다. 복사와 허브
설정은 위 "새 기기 추가 (설치 스크립트)"에 있습니다. **이 스크립트는 아직 한 번도
돌려 보지 않았습니다.** 처음 돌릴 때는 `dist/`의 파일과 `SHA256SUMS`를 확인하세요.

## 3. 허브 설치

### 3.1 사용자와 디렉터리

전용 계정으로 돌립니다. 로그인은 못 하게 둡니다.

```sh
sudo useradd --system --home-dir /var/lib/ccwatch --shell /usr/sbin/nologin ccwatch
sudo install -d -o root -g root -m 0755 /etc/ccwatch
sudo install -d -o ccwatch -g ccwatch -m 0750 /var/lib/ccwatch
sudo install -m 0755 ccwatch /usr/local/bin/ccwatch
```

### 3.2 기기 토큰 만들기

기기마다 토큰 하나입니다. 명령은 화면에 출력만 하고 파일을 쓰지 않습니다.

```sh
ccwatch hub gen-token mac-a
```

```text
k3Jd…(43자)…qQ                      ← 첫 줄: 토큰. 기기에 전달합니다. 허브에는 저장하지 않습니다.

[[hosts]]
name = "mac-a"
token_sha256 = "9f2c…"             ← 블록: hub.toml에 붙여 넣습니다.
```

토큰은 유출되면 그 기기 이름으로 이벤트를 넣을 수 있으니 암호화된 채널로만 옮기고,
허브에는 해시만 둡니다. 바꾸려면 같은 이름으로 다시 만들어 블록을 교체합니다.

토큰을 기기에서 직접 만들 수도 있습니다(M4, `ccwatch token init`). 그때는 토큰이 기기를
떠나지 않고 운영자에게 해시 블록만 갑니다. 위 "새 기기 추가 (설치 스크립트)"와 §4.2를
보십시오.

### 3.3 `hub.toml`

`/etc/ccwatch/hub.toml`:

```toml
listen = "127.0.0.1:7878"
db = "/var/lib/ccwatch/hub.db"
idle_after = "30m"

[[hosts]]
name = "mac-a"
token_sha256 = "<gen-token이 출력한 해시>"
group = "mac"                  # 선택(M11): 그룹 이름(64자 이하, 생략 시 API에서 null / 화면 "기타")
display_name = "Mac A"         # 선택(M11): 표시 이름(64자 이하, DB 표시 이름보다 우선)
note = "주 개발 기기"           # 선택(M11): 짧은 메모(200자 이하)

[[hosts]]
name = "mac-b"
token_sha256 = "<해시>"
```

- `listen`: **기본값 그대로 `127.0.0.1:7878`을 쓰십시오.** 읽기 끝점에 인증이 없습니다(§6).
  `0.0.0.0`으로 바꾸면 공인 인터페이스에 노출됩니다.
- `db`: SQLite 파일 경로입니다.
- `idle_after`: 입력 대기가 이 시간을 넘으면 `idle`로 보입니다.
- `[[hosts]]`: 기기마다 하나. `name`은 기기 설정의 `host`와 **글자 하나까지 같아야** 합니다.
  다르면 허브가 그 기기의 요청을 403으로 거절합니다. 선택 항목 `group`(64자 이하)·
  `display_name`(64자 이하)·`note`(200자 이하)는 제어 문자가 없는 인쇄 가능한 글자여야 하고
  앞뒤 공백은 떼고 비어 있으면 허브가 시작하지 않습니다. `display_name`을 적으면 API 출력에서
  저장된 표시 이름보다 우선하며, `group`을 생략하면 API에서는 `null`입니다(화면은 `"기타"`로
  표시). 허브가 시작할 때 등록된 모든 기기를 `hosts` 표에 미리 올려 두므로 아직 에이전트를
  설치하지 않은 기기도 `presence: "never"`로 목록에 보입니다. 나중에 `hub.toml`에서 뺀 기기는
  이력을 위해 DB 행을 남기고 API에서 `configured: false`로 표시합니다.
- `[notify]`: 알림입니다. 없으면 꺼져 있습니다(§3.6). 선택 키 `headless`(기본 `false`)를
  `true`로 두면 임시 실행(`claude -p`)의 죽음·오류·승인 대기도 알립니다. 기본으로는
  대화형 세션의 알림만 보냅니다(M9 2단계, §3.16).
- `[dist]`: 설치 스크립트와 실행 파일 내보내기입니다(M4). 없으면 `/install.sh`와
  `/dist/…`는 404입니다(위 "새 기기 추가 (설치 스크립트)"). `dir`은 절대 경로여야 하고
  `public_url`은 `http://`·`https://` 주소여야 합니다(`?`·`#`는 쓸 수 없습니다).
  `/ccw map`의 웹 화면 링크는 `[mattermost.actions] hub_url`이 없을 때 이 주소를 씁니다
  (§3.7의 "`/ccw map`").
- `[mattermost]`: Mattermost 슬래시 명령 `/ccw`입니다(M5). 없으면 꺼져 있고
  `/api/v1/mattermost/command`는 404입니다(§3.7).
- `[[usage.providers]]`: 토큰 사용량의 **제공자** 규칙입니다(M8 2단계, §3.14). 선택
  사항이고 없으면 기본 규칙만 씁니다. 허브는 모델 이름의 접두사로 제공자를 정합니다.
  규칙마다 하나씩 적습니다.

  ```toml
  [[usage.providers]]
  prefix = "claude-haiku-"   # 이 접두사로 시작하는 모델은
  name = "Haiku"             # 이 제공자입니다
  ```

  기본 규칙은 차례대로 맞아 보고 먼저 맞는 것이 이깁니다: `claude-`→Anthropic,
  `glm-`→Z.ai, `gemini-`→Google, `gemma-`→"Google (Gemma)", `qwen`→Qwen,
  `gpt-`·`o1`·`o3`·`o4`→OpenAI, `deepseek`→DeepSeek, `llama`→"Meta (Llama)", 그
  밖→"기타". 대소문자를 가립니다. `[[usage.providers]]`는 기본 규칙보다 **먼저**
  맞아 보므로 같은 접두사의 이름을 바꾸거나 더 좁은 접두사로 쪼갤 수 있습니다.
  `prefix`와 `name` 둘 다 꼭 있어야 하고 비어 있으면(공백뿐이면) 허브가 시작하지
  않습니다. 64개까지입니다. 제공자는 저장하지 않고 읽을 때마다 계산하므로, 바꾸면
  허브를 다시 시작하는 것만으로 옛 데이터에도 바로 적용됩니다.

모르는 키가 있으면 허브는 시작하지 않습니다.

```sh
sudo install -m 0644 hub.toml /etc/ccwatch/hub.toml
```

### 3.4 서비스

서식은 [`deploy/systemd/ccwatch-hub.service`](../deploy/systemd/ccwatch-hub.service)입니다.

```sh
sudo install -m 0644 deploy/systemd/ccwatch-hub.service /etc/systemd/system/
sudo systemctl daemon-reload
sudo systemctl enable --now ccwatch-hub
systemctl status ccwatch-hub --no-pager
curl -s http://127.0.0.1:7878/healthz      # → ok
```

`systemctl stop`은 SIGTERM을 보냅니다. 허브는 열려 있는 화면 연결(SSE)을 닫고 진행 중인
응답을 마무리한 뒤 끝납니다.

### 3.5 tailnet에 공개 (HTTPS)

허브는 localhost에만 묶여 있으므로 Tailscale이 역방향 프록시로 꽂아 줍니다. `*.ts.net`
인증서는 Tailscale이 발급합니다. MagicDNS와 HTTPS 인증서가 켜져 있어야 합니다.

```sh
tailscale serve --bg 7878
tailscale serve status
```

Tailscale 1.52 이후 문법입니다. `--bg 7878`은 tailnet 안의 `https://<기기>.<tailnet>.ts.net`(443)을
`http://127.0.0.1:7878`로 넘깁니다. 예전 문법(`serve https / http://…`)은 더 쓰지 않습니다.

> **Headscale tailnet일 때:** Headscale은 `*.ts.net` 인증서를 발급하지
> 않습니다(`tailscale status --json`의 `CertDomains`가 `null`). 이때는 `tailscale serve`를 쓰지 않고
> `hub.toml`의 `listen`을 VM의 tailnet 주소(예: `100.64.0.10:7878`)로 두고, 에이전트의 `hub_url`을
> `http://100.64.0.10:7878`로 씁니다. 트래픽은 WireGuard로 암호화됩니다. 공인 인터페이스에서 7878이
> 막혀 있는지(`iptables -S INPUT`) 꼭 확인하세요.

공인 인터페이스의 포트는 열지 않습니다. VM의 방화벽(클라우드 보안 그룹·`iptables` 등)에서 7878을
밖으로 노출하지 마십시오.

확인은 tailnet 안의 브라우저에서 `https://hub.example.internal` 또는 `https://<허브 머신 이름>.<tailnet>.ts.net`을 열면 됩니다.

### 3.6 알림 설정 (M2)

`hub.toml`에 `[notify]` 표가 없으면 알림은 꺼져 있습니다. 켜려면 표와 받을 곳(sink)을
적습니다. 받을 곳은 두 종류이고, 0개 이상 쓸 수 있으며 알림 하나가 모든 곳으로 나갑니다.

```toml
[notify]
ui_base_url = "http://100.64.0.10:7878"  # 알림에 넣을 상세 화면 주소 (선택)
approval_after = "5m"                     # 승인 대기가 이보다 오래 가면 알림 (기본 5m)
recovery = true                           # "기기 다시 연결됨"도 알림 (기본 false)
max_per_10m = 20                          # 10분 동안 모든 sink를 합쳐 최대 몇 건 (기본 20)
headless = false                          # 임시 실행(claude -p)의 죽음·오류·승인 대기도 알림 (기본 false, M9 2단계 §3.16)

[[notify.sinks]]
kind = "ntfy"                             # POST <url>. Title·Priority·Tags·Click 머리글
url = "http://127.0.0.1:2586/ccwatch"
token_file = "/etc/ccwatch/secrets/ntfy-token"        # 선택. ntfy 서버가 토큰을 요구할 때

[[notify.sinks]]
kind = "webhook"                          # Mattermost·Slack 호환 수신 웹훅: {"text": "...", "username": "..."}
url_file = "/etc/ccwatch/secrets/webhook-url"
username = "ccwatch"                      # 선택. 글을 올리는 이름 (기본 "ccwatch")
```

- 모르는 키가 있으면 허브는 시작하지 않습니다(`hub.toml`의 나머지와 같습니다).
- webhook은 글을 `{"text": "…", "username": "…"}` JSON으로 보냅니다. `username`은 그 글을
  올리는 이름이고 sink마다 적습니다. 적지 않으면 `ccwatch`이고, ntfy sink에는 쓸 수 없습니다.
- webhook 항목에 `mattermost_actions = true`(기본 `false`)를 두면 Mattermost 글에 kill·resume
  버튼이 붙습니다(M5 3단계, 아래 §3.7의 "글의 버튼"). `[mattermost.actions]` 표가 있어야
  하고, 글은 그대로입니다.
- **비밀은 파일로만 적습니다.** webhook의 주소(주소 자체가 비밀입니다)와 ntfy의 토큰입니다.
  파일 권한은 정확히 `0600`(소유자만)이나 `0640`(소유자와 그룹)이어야 합니다. 느슨한 파일이
  하나라도 있으면 허브는 **시작하지 않습니다.**
- 알리는 경우: 승인 대기가 `approval_after`보다 오래 지속될 때, 세션이 오류나 죽음이 됐을
  때, 기기가 오프라인이 됐을 때(`recovery`가 켜져 있으면 다시 연결됐을 때도), 원격 조작이
  거절·실패·만료됐을 때(M3, `action_failed`).
- `headless`(기본 `false`, M9 2단계 §3.16): 다른 Claude Code 세션의 Bash 도구가 띄우는
  임시 실행(`claude -p`, `entrypoint == "sdk-cli"`)은 수십 개씩 띄워졌다 끝나므로, 꺼져
  있으면 그 세션의 승인 대기·오류·죽음은 어느 sink로도 보내지 않고 알림 기록에도 남지
  않습니다. 대화형 세션의 알림과 기기 알림·원격 조작 실패는 그대로입니다.
- 한 시간 넘게 오래된 상태는 알리지 않습니다. 허브가 죽어 있는 동안 쌓였다가 한꺼번에
  들어온 밀린 이벤트 때문에 알림이 몰리는 일을 막습니다.
- 보내다 실패하면 5초·30초·2분 뒤 다시 보내고, 그래도 실패하면 기록만 남깁니다. 허브를
  다시 시작해도 이미 보낸 알림은 반복되지 않고, 못 보낸 것은 이어서 보냅니다.
- `max_per_10m`을 넘은 알림은 보내지 않고, 창이 비면 "알림 N건을 생략했습니다" 한 건으로
  알립니다.
- 알림 글에는 세션 이름(없으면 프로젝트), 도구 이름, 상세 화면 링크가 들어가고 **프롬프트
  앞부분은 들어가지 않습니다.** webhook 주소와 토큰은 로그와 알림 기록 어디에도 적히지
  않습니다.

비밀 파일은 허브 계정이 읽도록 만듭니다. `umask 077`로 만들면 권한이 처음부터 `0600`입니다.

```sh
sudo install -d -o ccwatch -g ccwatch -m 0700 /etc/ccwatch/secrets
sudo -u ccwatch sh -c 'umask 077; printf "%s\n" "<ntfy 토큰>" > /etc/ccwatch/secrets/ntfy-token'
sudo -u ccwatch sh -c 'umask 077; printf "%s\n" "https://<웹훅 주소>" > /etc/ccwatch/secrets/webhook-url'
stat -c "%a %U %n" /etc/ccwatch/secrets/*      # → 600 ccwatch ...
```

**시험:** 허브를 띄우지 않고 받을 곳마다 시험 메시지를 한 건씩 보냅니다.

```sh
sudo -u ccwatch /usr/local/bin/ccwatch hub notify-test --config /etc/ccwatch/hub.toml
```

```text
sink 1 (ntfy): OK
sink 2 (webhook): OK
```

- 성공하면 exit 0입니다. 하나라도 실패하면 exit 1이고 그 줄에 상태 코드나 오류의 종류만
  적습니다(예: `sink 2 (webhook): failed — HTTP 500 Internal Server Error`). **주소와 토큰은
  출력하지 않습니다.** 시험 메시지는 알림 기록에 남지 않습니다.
- `[notify]` 표가 없거나 sink가 없으면 시험할 것이 없어 거절합니다. 비밀 파일 권한이
  느슨해도 거절합니다.
- 설정을 바꾼 뒤에는 `sudo systemctl restart ccwatch-hub`로 다시 읽습니다. 허브가 시작을
  거절하면 이유가 `journalctl -u ccwatch-hub`에 남습니다.
- 화면 맨 아래 "알림 기록"과 `GET /api/v1/notifications`에서 최근 알림과 보내기 결과를 볼
  수 있습니다. 보냄·실패·생략·보내는 중과 실패 이유(상태 코드)가 나옵니다.

### 3.7 Mattermost 슬래시 명령 `/ccw` (M5)

Mattermost 채팅에서 `/ccw`로 세션 목록과 상세를 보고 원격 `kill`·`resume`을 요청합니다.
허브에 Mattermost 서버가 보내는 슬래시 명령을 받는 끝점
(`POST /api/v1/mattermost/command`)이 하나 더 생깁니다. `hub.toml`에 `[mattermost]`
표가 없으면 기능은 꺼져 있고 그 끝점은 404입니다. 같은 표의 부분 표로 채널의 고정
상태 글(`[mattermost.status]`)과 글의 버튼(`[mattermost.actions]`)을 켤 수 있습니다.

```toml
[mattermost]
command_token_file = "/etc/ccwatch/mattermost-command-token"   # 슬래시 명령 토큰(비밀)
allowed_user_ids = ["user01example0000000000001"]               # 명령을 쓸 수 있는 Mattermost 사용자 id
timezone = "Asia/Seoul"  # 선택, 기본 "UTC". 사용자의 시간대를 알 수 없을 때 쓰는 시간대 (M5 4단계)
```

- 두 키가 모두 있어야 하고 `allowed_user_ids`는 비어 있으면 안 됩니다. 모르는 키가 있으면
  허브는 시작하지 않습니다(`hub.toml`의 나머지와 같습니다).
- `allowed_user_ids`는 Mattermost의 **사용자 id**입니다(26자). 채팅에 보이는 사용자
  이름(`username`)이 아니라 계정 정보의 id입니다. 목록에 없는 사용자가 명령을 치면
  "이 명령을 쓸 권한이 없습니다."라고만 답합니다. 순서도 뜻이 있습니다. 고정 상태 글의
  시각은 첫 사용자의 시간대로 적습니다(아래 "시각의 시간대").
- `timezone`은 선택입니다. `/ccw show`와 고정 상태 글의 시각을 Mattermost 사용자의
  시간대로 적는데, 그 시간대를 알 수 없을 때 쓰는 값입니다(아래 "시각의 시간대").
- **토큰은 파일로만 적습니다.** 규칙은 §3.6의 비밀 파일과 같습니다. 권한이 정확히
  `0600`이나 `0640`이어야 하고, 느슨하거나 비어 있으면 허브는 **시작하지 않습니다.**
  허브는 토큰의 SHA-256만 들고 있으며 토큰 값은 로그·오류 메시지 어디에도
  적히지 않습니다. 설정의 `Debug` 출력에는 파일 경로만 보입니다.
- 설정을 바꾼 뒤에는 `sudo systemctl restart ccwatch-hub`로 다시 읽습니다. 허브가
  시작을 거절하면 이유가 `journalctl -u ccwatch-hub`에 남습니다.

#### Mattermost 쪽 준비 (Mattermost 관리자)

1. 슬래시 명령을 켭니다. `config.json`의 `ServiceSettings.EnableCommands`를 `true`로
   둡니다(시스템 콘솔의 Integrations > Integration Management). 기본값은 꺼짐입니다.
2. Mattermost 서버가 허브에 직접 닿을 수 있게 합니다. 허브 주소가 사설 대역
   (`100.64.0.10`)이면 `ServiceSettings.AllowedUntrustedInternalConnections`에 그
   주소를 추가합니다. Mattermost는 사설 대역으로 나가는 요청을 기본값으로 막습니다.
3. 팀(예: `engineering`)에 슬래시 명령을 만듭니다. 명령은 `ccw`, 요청 메서드는 POST, 요청 URL은
   `http://100.64.0.10:7878/api/v1/mattermost/command`, 자동 완성은 켬, 응답 이름은
   `ccwatch`로 둡니다.
4. 발급된 토큰을 허브 VM의 파일에 둡니다. root가 소유하고 허브 계정(`ccwatch`)이
   읽는 `0640`으로 만듭니다.

   ```sh
   sudo sh -c 'umask 007; printf "%s\n" "<발급된 토큰>" > /etc/ccwatch/mattermost-command-token'
   sudo chown root:ccwatch /etc/ccwatch/mattermost-command-token
   sudo chmod 0640 /etc/ccwatch/mattermost-command-token
   stat -c "%a %U %G %n" /etc/ccwatch/mattermost-command-token   # → 640 root ccwatch ...
   ```

5. `hub.toml`에 위의 `[mattermost]` 표를 넣고 허브를 다시 시작합니다. 토큰 파일이
   없거나 비어 있는데 표가 먼저 들어가면 허브가 시작하지 않으니, 파일을 먼저 둡니다.

#### 쓰는 법

응답은 명령을 친 사람에게만 보입니다.

| 명령 | 하는 일 |
|---|---|
| `/ccw` 또는 `/ccw help` | 사용법 |
| `/ccw ls` | 끝나지 않은 세션 표 (최대 30행) |
| `/ccw ls all` | 끝난 세션까지 모두 |
| `/ccw show <id 앞 4자 이상>` | 세션 상세 (상태·기기·cwd·모델·권한 모드·최근 원격 조작) |
| `/ccw map` | 기기별 상태 개수와 웹 화면(구조 맵·타임라인) 링크 (M6 4단계, 아래 참고) |
| `/ccw kill <id 앞 8자>` | 살아 있는 세션의 `claude` 프로세스를 끝냅니다 |
| `/ccw resume <id 앞 8자>` | 죽었거나 끝난 세션을 다시 엽니다 |

- 시각(시작 시각·원격 조작 시각)은 명령을 친 사용자의 시간대로 적습니다(아래 "시각의
  시간대"). 지속 시간("12분")은 상대값이라 시간대와 무관합니다.

- `id 앞 8자`는 `ls`·`show`에 인라인 코드로 보이는 여덟 글자입니다. 표가 30행을 넘으면
  아래에 "…외 N개"와 함께 `[notify] ui_base_url`로 설정한 웹 화면 주소가 붙습니다.
- `kill`·`resume`은 웹 화면과 같은 길을 탑니다(§4.6). 허브 전체로 1분에 10건이고 기기가
  다시 검증합니다. 누가 요청했는지는 조작마다 `requested_by`(`mattermost@<Mattermost
  사용자 이름>`)로 이력에 남습니다.
- 거절(기기 꺼짐·상태가 맞지 않음·능력 없음), 속도 제한, 모르는 명령, 틀린 id도 모두
  사용자에게만 보이는 글로 알립니다. Mattermost는 200이 아닌 응답에는 뜻 없는 일반
  오류만 보여 주기 때문입니다.
- 세션에서 온 글(프로젝트·프롬프트 등)과 사용자가 적은 낱말은 멘션·링크·표 깨짐을
  일으킬 수 없게 이스케이프해서 보냅니다.

#### 확인

Mattermost 없이 허브만 먼저 봅니다. 표가 없으면 404, 있으면 토큰이 틀렸으니 401입니다.

```sh
curl -s -o /dev/null -w '%{http_code}\n' -X POST http://127.0.0.1:7878/api/v1/mattermost/command \
  --data-urlencode 'token=wrong' --data-urlencode 'user_id=x' --data-urlencode 'text=ls'
# → 401
```

그 다음 Mattermost에서 `allowed_user_ids`에 적은 계정으로 `/ccw ls`를 쳐서 표가
본인에게만 보이는지 봅니다. 목록에 없는 계정으로 치면 권한 없음 글이 나와야 합니다.

#### `/ccw map` (M6 4단계)

`/ccw map`을 치면 웹 UI "맵" 탭과 같은 구조를 기기별 상태 개수로 답합니다. 답은 명령을
친 사람에게만 보이고, 권한은 다른 `/ccw` 명령과 같습니다.

```text
**세션 4개** (끝난 세션과 24시간 넘게 죽은 세션 제외)
- mac-b: ⏳ 승인 대기 1 · 💀 죽음 1 · 🔵 작업 중 1
- mac-c (오프라인): ❔ 모름 1

웹 화면: [구조 맵](http://100.64.0.10:7878/#/map) · [타임라인](http://100.64.0.10:7878/#/timeline)
```

- 마이그레이션은 없습니다. `[mattermost]` 표만 있으면 쓸 수 있고 새 설정 키는 없습니다.
- 개수는 `GET /api/v1/map`과 같은 규칙입니다(§3.8). 끝난 세션과 24시간 넘게 죽은 세션은
  세지 않으므로 `/ccw ls`의 행 수보다 적을 수 있습니다(`ls`는 오래 죽은 세션까지
  보입니다). 상태 표기는 `/ccw ls`와 같고 0인 상태는 적지 않습니다. 기기는 이름순으로
  한 줄씩이고 세션이 없는 기기는 `세션 없음`입니다.
- 하트비트가 끊긴 기기는 이름 뒤에 `(오프라인)`이고 그 기기의 살아 있는 세션은 ❔ 모름으로
  셉니다. 인자는 없습니다. 끝난 세션까지 보려면 `/ccw ls all`을 쓰십시오.
- **링크의 기본 주소는 `[mattermost.actions]`의 `hub_url`이고, 그 표가 없으면 `[dist]`의
  `public_url`입니다.** 둘 다 없으면 링크를 빼고 "웹 화면 주소(…)가 설정되지 않아 링크를
  걸지 않습니다."라고 답합니다. 링크를 달려면 `hub.toml`의 `[dist]`에 `public_url`을
  적거나(§3.3. `[dist]`를 두면 `/install.sh`·`/dist/…` 끝점도 켜집니다) 버튼을
  켜십시오(아래 "글의 버튼"). `[notify] ui_base_url`은 여기에 쓰이지 않습니다. 링크를
  누른 기기가 tailnet 안에 있어야 화면이 열립니다.
- 그림(`/api/v1/map.svg`)은 메시지에 넣지 않습니다. Mattermost 서버가 tailnet 주소의 그림을
  가져오지 못할 수 있어서입니다.

실제로 보려면 Mattermost에서 `allowed_user_ids`에 적은 계정으로 `/ccw map`을 칩니다.
목록에 없는 계정에는 다른 명령과 같이 권한 없음 글이 나옵니다.

> **검증 상태(2026-12-10): `/ccw map`은 자동 시험만 통과했습니다.** 임시 데이터베이스와
> `oneshot` 요청으로 기기별 개수(`GET /api/v1/map`과의 일치), 끊긴 기기 표시, 링크의
> 우선순위(`hub_url` → `public_url` → 생략), 권한(허용된 사용자·목록에 없는 사용자·틀린
> 토큰·404)을 확인했습니다. **실제 Mattermost 앱에서 글이 어떻게 보이는지, `#/map`·
> `#/timeline` 링크를 눌러 화면이 열리는지는 아직 보지 못했습니다.**

#### 고정 상태 글 `[mattermost.status]` (M5 2단계)

채널에 "현재 세션" 글 하나를 올려 고정해 둡니다. 허브가 세션·기기 상태가 바뀔 때마다 그
글을 고쳐 씁니다. 글을 고치는 것이라 푸시는 오지 않고, 채널 맨 위의 고정 글만 보면 늘
최신 목록이 보입니다. `hub.toml`의 `[mattermost]` 표에 부분 표 `[mattermost.status]`를
두면 켜지고, 없으면 꺼져 있습니다.

```toml
[mattermost]
command_token_file = "/etc/ccwatch/mattermost-command-token"   # 슬래시 명령 토큰(비밀)
allowed_user_ids = ["user01example0000000000001"]               # 명령을 쓸 수 있는 Mattermost 사용자 id
timezone = "Asia/Seoul"  # 선택, 기본 "UTC". 첫 사용자의 시간대를 알 수 없을 때 쓰는 시간대

[mattermost.status]                                             # 고정 상태 글. 없으면 꺼짐
api_url = "http://127.0.0.1:8065"                               # Mattermost 서버 주소
bot_token_file = "/etc/ccwatch/mattermost-bot-token"            # 봇 개인 액세스 토큰(비밀)
channel_id = "chan01example0000000000001"                       # 글을 올릴 채널의 id
debounce = "30s"        # 선택, 기본 30s, 5s 이상 10m 이하
refresh = "5m"          # 선택, 기본 5m, 1m 이상 1h 이하. 변화가 없어도 지속 시간을 새로 쓰는 주기
```

- `[mattermost.status]`는 `[mattermost]`의 부분 표입니다. 슬래시 명령 없이 고정 글만
  켤 수는 없습니다(TOML 구조상 `[mattermost]`의 필수 키가 빠져 오류).
- `api_url`·`bot_token_file`·`channel_id` 세 키가 모두 있어야 합니다. `api_url`은
  `http://`·`https://` 주소이고(끝에 `/api/v4/…`를 붙이므로 `?`·`#`는 쓸 수 없습니다),
  `channel_id`는 26자의 `[a-z0-9]`입니다. 범위 밖의 `debounce`·`refresh`와 모르는 키는
  오류입니다. 갱신 시각의 시간대는 이 표에서 더 이상 정하지 않습니다. 옛 `utc_offset`
  줄은 지우십시오(남아 있으면 모르는 키라 허브가 시작하지 않습니다).
- **봇 토큰은 파일로만 적습니다.** 규칙은 위의 슬래시 명령 토큰과 같습니다(권한
  `0600`·`0640`, 허브가 시작할 때 한 번 읽음). 느슨하거나 비어 있으면 허브는
  **시작하지 않습니다.** 슬래시 명령 토큰과 달리 헤더로 그 값 그대로 보내야 하므로
  해시로 들고 있지는 못하지만, 로그·오류 메시지·설정의 `Debug` 출력 어디에도 토큰은
  적히지 않습니다. Mattermost 주소도 로그에 적지 않아 실패는 상태 코드나 `timeout`
  같은 종류만 남습니다.
- 글의 id는 허브 데이터베이스의 `kv` 표에 남습니다. 허브를 다시 시작해도 같은 글을
  고칩니다. 글이 지워졌으면(404·403) 새로 만들고, 설정의 채널이 바뀌었으면 새 채널에
  새로 만듭니다(옛 채널의 글은 건드리지 않으니 손으로 지우십시오).
- 실패하면 30초, 1분, 2분, … 최대 10분 간격으로 다시 시도합니다. 401이면 봇 토큰이
  맞지 않는다는 경고(`Mattermost does not accept the bot token (HTTP 401)`)를 남깁니다.
  토큰 파일을 고친 뒤에는 허브를 다시 시작해야 합니다.

**준비 순서** (Mattermost 관리자와 허브 운영자):

1. Mattermost의 `ServiceSettings.EnableUserAccessTokens`를 `true`로 둡니다.
2. 봇 계정 `ccwatch`로 개인 액세스 토큰을 발급합니다: `mmctl token generate ccwatch
   ccwatch-status`. 출력을 화면에 두지 말고 바로 파일로 보냅니다.
3. 발급된 토큰을 허브 VM의 `/etc/ccwatch/mattermost-bot-token`(root:ccwatch, `0640`)에
   둡니다. 위의 슬래시 명령 토큰과 같은 방식입니다.
4. 봇 `ccwatch`가 채널의 멤버인지 확인합니다. 글을 올리고 고정하려면 멤버여야 합니다.
5. `hub.toml`에 `[mattermost.status]` 표를 넣고 허브를 다시 시작합니다. 토큰 파일이
   없거나 비어 있는데 표가 먼저 들어가면 허브가 시작하지 않으니, 파일을 먼저 둡니다.

```sh
sudo journalctl -u ccwatch-hub | grep -i mattermost
# … keeping a pinned status post on Mattermost
```

시작 로그에 위 줄이 보이면 작업자가 도는 중입니다. 채널에 "📋 현재 세션" 글이 고정돼
있는지, 세션 상태가 바뀐 뒤 30초 안에 고쳐지는지 확인합니다.

> **검증 상태(2026-12-09): 고정 상태 글은 자동 시험만 통과했습니다.** 실제 허브를
> `127.0.0.1`의 가짜 Mattermost에 붙여 만들기·고정·고치기·다시 시작·401·302를
> 확인했고, 묶기(debounce)·주기·다시 시도 간격은 멈춘 시계로 시험했습니다. **실제
> Mattermost에서 토큰 발급과 고정 글이 동작하는지는 아직 확인하지 못했습니다.** 위의
> `mmctl token generate`는 Mattermost CLI 문서를 바탕으로 적은 것입니다.

#### 글의 버튼 `[mattermost.actions]` (M5 3단계)

`/ccw show <id>`의 응답과 webhook 알림에 kill·resume 버튼을 답니다. 버튼을 누르면
Mattermost 대화상자가 열리고, 세션 id 앞 8자를 적어야 요청이 나갑니다(웹 화면과 같은
오클릭 방지). `hub.toml`의 `[mattermost]` 표에 부분 표 `[mattermost.actions]`를 두면
켜지고, 없으면 버튼을 달지 않으며 끝점 `POST /api/v1/mattermost/action`(버튼)과
`POST /api/v1/mattermost/dialog`(대화상자 제출)은 404입니다.

```toml
[mattermost.actions]                     # 글의 버튼. 없으면 꺼짐
hub_url = "http://100.64.0.10:7878"      # Mattermost가 버튼·대화상자로 부르는 hub 주소
secret_file = "/etc/ccwatch/mattermost-action-secret"   # 버튼 서명 키(비밀, 32바이트 이상)
expires = "7d"                           # 선택, 기본 7d, 10m 이상 30d 이하
```

- **`[mattermost.status]` 표가 있어야 합니다.** 버튼이 대화상자를 열고 채널에 "요청"
  글을 올릴 때 그 봇 토큰·`api_url`·`channel_id`를 함께 쓰기 때문입니다.
- 버튼에 적은 값(어느 세션에 무슨 조작을, 언까지)은 허브의 서명 키로 HMAC-SHA256
  서명이 되어 있고 `expires`가 지나면 만료됩니다. 만료되거나 고쳐진 버튼은 "버튼이
  만료됐거나 올바르지 않습니다. /ccw show <id>로 다시 여세요."라고만 답합니다.
- **서명 키는 파일로만 적습니다.** 32바이트 이상이어야 하고 권한 규칙은 다른 비밀
  파일과 같습니다. 느슨하거나 짧으면 허브는 **시작하지 않습니다.** 키 값은 로그·오류
  메시지 어디에도 적히지 않습니다.
- 사용자 검사와 원격 조작의 길은 `/ccw kill <id8>`과 같습니다. `allowed_user_ids`의
  사용자만 쓸 수 있고 허브 전체로 1분에 10건이며 기기가 다시 검증합니다. 거절·속도
  제한·틀린 확인 글은 200과 함께 사용자에게 보이는 글로 알립니다.
- webhook 알림에도 버튼을 달려면 `[[notify.sinks]]`의 webhook 항목에
  `mattermost_actions = true`를 둡니다(기본 `false`). 죽음 알림에는 `resume`, 오류·승인
  대기 알림에는 `kill` 버튼이 붙고 글은 그대로입니다. Mattermost가 아닌 webhook에는
  켜지 마십시오.
- 허브가 `resume`을 받는 세션은 죽었거나(`dead`) 끝난(`ended`) 세션뿐입니다. 그래서
  `/ccw show`의 버튼도 살아 있는 세션(오류 포함)에는 `kill`, 죽었거나 끝난 세션에는
  `resume` 하나씩입니다.
- 고정 상태 글(위의 `[mattermost.status]`)에는 버튼을 달지 않습니다.

**준비 순서:**

1. 서명 키 파일을 만듭니다. 출력을 화면에 두지 말고 바로 파일로 보냅니다.

   ```sh
   sudo sh -c 'umask 007; openssl rand -hex 32 > /etc/ccwatch/mattermost-action-secret'
   sudo chown root:ccwatch /etc/ccwatch/mattermost-action-secret
   sudo chmod 0640 /etc/ccwatch/mattermost-action-secret
   ```

2. `hub.toml`에 `[mattermost.actions]` 표를 넣고 허브를 다시 시작합니다. 시작 로그에
   `serving the Mattermost buttons at …`이 보이면 켜진 것입니다.

   ```sh
   sudo journalctl -u ccwatch-hub | grep -i mattermost
   ```

3. Mattermost에서 `/ccw show <id>`의 버튼을 눌러 대화상자가 열리는지 봅니다.
   Mattermost가 허브를 부르므로 위의 슬래시 명령 준비 2번
   (`AllowedUntrustedInternalConnections`)이 그대로 필요합니다.

> **검증 상태(2026-12-09): 버튼·대화상자는 자동 시험만 통과했습니다.** 실제 허브를
> `127.0.0.1`의 가짜 Mattermost·webhook에 붙여 버튼의 서명, 대화상자 본문, 제출 →
> 조작 생성 → 채널 글, 알림 본문을 확인했습니다. **실제 Mattermost 앱에서 버튼과
> 대화상자가 어떻게 보이는지는 아직 확인하지 못했습니다.**

#### 시각의 시간대 `[mattermost] timezone` (M5 4단계)

`/ccw show`의 시작 시각·원격 조작 시각과 고정 상태 글의 "갱신" 시각은 읽는 사람의
시간대로 적습니다. 시간대는 Mattermost 사용자 프로필의 설정(계정 설정의 Settings →
Display → Timezone)이고, 허브가 봇 토큰으로 `GET /api/v4/users/{id}`에서 읽습니다.

| 출력 | 시간대 |
|---|---|
| `/ccw show`의 시작 시각·원격 조작 시각 | 명령을 친 사용자 |
| 고정 상태 글의 "갱신" 시각 | `allowed_user_ids`의 첫 사용자 |

- 표기는 `2026-12-09 15:12:33 KST`처럼 시간대 약어입니다. 약어가 숫자뿐인 시간대(예:
  `Etc/GMT-9`의 `+09`)는 `(+09:00)`처럼 오프셋으로 적습니다. `UTC`는 `UTC`입니다.
- 프로필을 읽으려면 봇 토큰이 필요합니다. `[mattermost.status]` 표가 있어야 하고, 없으면
  조회하지 않고 `timezone`에 적은 시간대(기본 `UTC`)로 적습니다.
- 알 수 없을 때(프로필에 시간대가 없거나, 읽지 못하거나, 3초 안에 답하지 않거나)도
  `timezone`으로 적습니다. 글은 늘 나갑니다. 읽은 시간대는 10분 동안, 실패는 1분 동안
  기억하므로 명령마다 Mattermost를 부르지 않습니다. 프로필 설정을 바꾸면 최대 10분 뒤에
  반영됩니다.
- 시간대 규칙은 허브 기기의 시스템 tzdb(`/usr/share/zoneinfo`)에서 읽습니다. 실행 파일에
  들어 있지 않습니다. 허브 기기에 tzdb가 없으면(`ls /usr/share/zoneinfo`) 모든 사용자가
  대체 시간대로 보입니다. `timezone`을 적지 않았거나 `UTC`로 적었다면 허브는 그래도
  시작합니다. Ubuntu·Debian은 `sudo apt install -y tzdata`로 설치합니다.
- `timezone`에는 IANA 시간대 이름만 씁니다(`Asia/Seoul`, `America/New_York`, `UTC`).
  시작할 때 시스템 tzdb에서 찾지 못하면 허브는 시작하지 않습니다(예: `[mattermost]
  timezone "Asia/Seul" is not in this system's time zone database`). 시작 로그에 대체
  시간대가 남습니다(`fallback_time_zone=Asia/Seoul`).

**M5 4단계로 올릴 때 하는 일:**

1. `hub.toml`의 `[mattermost.status]`에서 `utc_offset` 줄을 지웁니다. 남아 있으면 모르는
   키라 허브가 시작하지 않습니다.
2. `[mattermost]`에 `timezone = "Asia/Seoul"`을 넣습니다(선택. 적지 않으면 `UTC`).
3. 허브를 다시 시작합니다.
4. Mattermost에서 쓰는 계정의 표준 시간대가 맞게 설정돼 있는지 확인합니다.
5. `/ccw show <id>`의 시작 시각과 고정 상태 글의 "갱신" 시각이 `KST`인지 봅니다.

시각이 늘 `UTC`로만 나온다면 차례로 보십시오. (1) `[mattermost.status]` 표와 봇 토큰
파일이 있는지, (2) 허브 로그에 `cannot read the time zone of a Mattermost user` 경고가
있는지 — 상태 코드나 `timeout` 같은 종류만 적힙니다 —, (3) 허브 기기에 tzdb가 있는지,
(4) Mattermost 계정 설정의 시간대가 비어 있지 않은지.

> **검증 상태(2026-12-09): 시각의 시간대는 자동 시험만 통과했습니다.** 실제 허브를
> `127.0.0.1`의 가짜 Mattermost에 붙여 프로필 조회의 경로와 봇 토큰 머리글, 사용자별
> 시간대(KST·IST), 대체 시간대로의 전환, 3초 상한, 고정 글의 갱신 시각, 시작 검사를
> 확인했습니다(빌드 Mac의 tzdata 2026f). Linux용 실행 파일(`cargo zigbuild`, musl)이
> jiff를 넣고 빌드되는 것까지는 확인했지만 **허브 VM의 Linux에서 `/usr/share/zoneinfo`를
> 읽는 것은 실행해 보지 못했습니다. 실제 Mattermost에서도 (1) 봇 토큰으로
> `GET /api/v4/users/{id}`를 부를 수 있는지, (2) 계정 설정의 시간대가 어떤 이름으로
> 저장되는지, (3) 글에 `KST`가 어떻게 보이는지는 아직 보지 못했습니다.** 여름 시간
> (`EDT`·`EST`)과 숫자뿐인 약어는 순수 함수 시험으로만, tzdb가 없는 기기에서의 시작은
> jiff의 빈 데이터베이스를 쓴 단위 시험으로만 확인했습니다.

### 3.8 세션 맵 (M6): 상태 전이 기록, JSON API, 구조 맵, 타임라인

M6 1단계부터 허브는 상태가 바뀐 순간을 `transitions` 표에 따로 적습니다. 세션 상태가
바뀔 때(첫 이벤트로 세션이 생길 때 포함), 세션이 `dead`가 될 때, 기기가
`online`↔`offline`에서 바뀔 때입니다. 모두 그 상태 변화와 같은 트랜잭션에서 들어가므로
허브가 다시 시작해도 빠지거나 겹치지 않습니다. 새 설정 키는 없습니다.

**올리기 전에 허브 DB를 백업하십시오.** 이 단계에는 스키마 마이그레이션(6번)이
있습니다. 허브가 처음 시작할 때 `transitions` 표를 만들고 **그 순간의** 세션·기기
상태로 한 행씩 채웁니다. 지나간 이력은 되살리지 않습니다. 전이는 올린 뒤부터
쌓입니다.

| 끝점 | 하는 일 |
|---|---|
| `GET /api/v1/map?at=<RFC3339>&all=0\|1` | 시점 `at`의 구조: 기기 → 프로젝트 → 세션 |
| `GET /api/v1/map.svg?at=<RFC3339>&all=0\|1&download=0\|1` | 시점의 구조를 그린 SVG (2단계, 아래 참고) |
| `GET /api/v1/timeline?from=<RFC3339>&to=<RFC3339>&host=<이름>&project=<이름>&all=0\|1` | 기간 동안의 세션별 상태 구간 |
| `GET /api/v1/timeline.svg?from=&to=&host=&project=&all=&download=0\|1` | 기간의 상태 구간을 그린 SVG (3단계, 아래 참고) |

- 모두 `/api/v1/sessions`와 같은 읽기 끝점입니다. 인증이 없고(§6) 응답에 세션 이름과
  작업 디렉터리가 들어 있으니 tailnet 안에서만 공개해야 합니다. 구조 맵은 웹 UI의
  "맵" 탭과 SVG로(2단계), 타임라인은 "타임라인" 탭과 SVG로(3단계) 볼 수 있습니다.
- 시각은 모두 RFC 3339이고 응답은 UTC입니다. 요청에 `+09:00` 같은 시간대가 있으면
  UTC로 맞춥니다. 질의 문자열의 percent 표기(`%3A`)는 풀어 읽습니다.
- `/api/v1/map`: `at`이 없거나 지금이면 지금의 구조(`live: true`)이고 세션의
  `display_state`·`state_since`·`tool`이 `/api/v1/sessions`의 행과 글자까지 같습니다.
  `at`이 과거면 세션마다 그 시점의 마지막 전이로 만들고 `idle`·`unknown`은 읽을 때
  계산합니다. `all=1`이 아니면 `ended`는 빼고 `dead`는 `at` 기준 24시간 안에 죽은
  것만 넣습니다. 과거 시점의 `tool`은 `working`인 세션에만 있는데, 그때까지 마지막으로
  부른 도구(`PreToolUse`)입니다. 부른 적이 없으면 상태로 바뀐 순간의 도구입니다.
- `/api/v1/timeline`: 기본 기간은 지금부터 6시간이고 7일까지입니다. `working` 구간에는
  그동안 쓴 도구 이름을 중복 없이 8개까지 싣습니다(넘치면 `"+N"`).
  `waiting_input`이 `idle_after`보다 길면 `idle` 구간으로 나누고 기기가 `offline`인
  동안 살아 있는 상태는 `unknown`으로 덮습니다. `host`·`project`는 글자까지 같은
  줄만 남깁니다. 줄마다 제목(`title`: 세션 이름, 없으면 마지막 프롬프트의 첫 줄,
  그것도 없으면 `프로젝트 · id8`)과 메시지(`messages`: 창 안의 사용자 메시지·응답
  완료·알림, 시각순, 줄마다 최근 500개까지)가 있습니다(아래 "후속").
- **타임라인의 줄 규칙(2026-12-10 교정)**: `ended` 구간은 돌려주지 않습니다. 줄은
  세션이 끝난 시각에서 멈춥니다. 창 안에 `ended`가 아닌 구간이 하나라도 있어야 줄이
  되고, 구간이 모두 `dead`인 줄은 창이 시작하기 전에 이미 죽어 있었다면 빠집니다.
  처음 규칙("구간이 하나라도 있으면")으로는 6시간 창에 232줄이 나왔는데 거의 모두가
  `ended` 막대였습니다. 타임라인의 `all=1`은 그런 죽은 줄을 되살릴
  뿐이고 구조 맵의 `all`(끝난 세션까지)과 뜻이 다릅니다.
- `recorded_since`는 남아 있는 전이 가운데 가장 이른 시각("기록 시작")입니다. 올리기
  전부터 있던 세션이 오래 한 상태였다면 이 시각이 실제로 기록을 시작한 때보다
  앞설 수 있습니다. 그 사이의 과거 시점에는 그 세션의 현재 상태만 보이고, 기기는
  접속 전이가 없어 끊긴 것으로 나옵니다.
- 받아들여지지 않는 요청은 400과 `{"error": "<코드>"}`입니다. `invalid_at`·
  `invalid_from`·`invalid_to`·`invalid_query`(시각이나 질의 문자열이 잘못됨),
  `range_too_long`(7일 초과), `inverted_range`(`from`이 `to`보다 늦음),
  `before_recorded_history`(기록 시작 이전의 `at`).

확인:

```sh
curl -s 'http://127.0.0.1:7878/api/v1/map' | head -c 600; echo
curl -s 'http://127.0.0.1:7878/api/v1/timeline' | head -c 600; echo
# → 400 (기간이 7일을 넘습니다)
curl -s -w ' %{http_code}\n' 'http://127.0.0.1:7878/api/v1/timeline?from=2026-11-01T00:00:00Z&to=2026-12-10T00:00:00Z'
# → 세션 전이와 기기 전이의 행 수
sudo -u ccwatch sqlite3 /var/lib/ccwatch/hub.db 'SELECT kind, state, COUNT(*) FROM transitions GROUP BY kind, state'
```

> **검증 상태(2026-12-10): 자동 시험만 통과했습니다.** migration 6의 채움(옛
> 데이터베이스를 올리는 시험), 전이 기록, 보관 기간, 두 끝점의 모양과 오류 코드는
> 임시 데이터베이스와 `oneshot` 요청으로 확인했습니다. **실제 운영 허브의
> 데이터베이스를 올려 보지는 못했습니다.** 처음 올릴 때는 위의 확인으로
> `transitions` 행 수와 `recorded_since`를 보십시오.

**2단계(2026-12-10): 구조 맵 SVG와 웹 UI 탭.** 마이그레이션은 없습니다. 실행 파일만
바꿉니다. 1단계와 함께 과거 시점의 `tool` 규칙이 바뀌었습니다(위 목록).

| 끝점 | 하는 일 |
|---|---|
| `GET /api/v1/map.svg?at=<RFC3339>&all=0\|1&download=0\|1` | 시점의 구조를 그린 SVG (M6 2단계) |

- 질의와 오류는 `/api/v1/map`과 같습니다. 받아들여지지 않는 요청은 그림이 아니라 400과
  JSON `{"error": "<코드>"}`입니다.
- 응답은 `image/svg+xml; charset=utf-8`에 `Cache-Control: no-store`입니다. 지금의 그림은
  요청 시각마다 다르므로 보관하지 않습니다. 문서로 직접 열 수 있는 SVG라 `/icon.svg`과
  같은 CSP 머리글도 싣습니다.
- `download=1`이면 `Content-Disposition: attachment`이고 파일 이름은
  `ccwatch-map-<기준 시각>.svg`(`YYYYMMDD-HHMMSS`, UTC)입니다.
- 그림의 글(세션 이름·프로젝트·기기 이름)은 모두 XML 이스케이프되어 있습니다. 상태 색과
  한국어 상태 이름은 목록 화면과 같은 값이고(한 곳에서 정하고 시험이 맞춰 봅니다),
  밝은·어두운 테마는 그림 안의 `prefers-color-scheme` 미디어 칸으로 따라갑니다.
- 웹 UI의 머리글 아래 "목록 | 맵" 탭이 `#/map`을 엽니다. 카드를 누르면 세션 상세
  화면으로 갑니다. "지금" 모드에서는 실시간 신호가 오면 1초에 한 번 다시 받고(숨겨진
  탭에서는 받지 않음), "시점 선택"에서 고른 시각은 `#/map?at=…`으로 주소에 남습니다.
  "SVG 내려받기"는 보는 시점의 그림을 내려받습니다. 타임라인 탭(3단계)은 아직
  숨겨져 있습니다.

확인:

```sh
curl -s -D - -o /tmp/map.svg 'http://127.0.0.1:7878/api/v1/map.svg' | grep -i -e content-type -e cache-control
head -c 120 /tmp/map.svg; echo
# → attachment; filename="ccwatch-map-<UTC 시각>.svg"
curl -s -D - -o /dev/null 'http://127.0.0.1:7878/api/v1/map.svg?download=1' | grep -i content-disposition
# → 400 과 {"error":"invalid_at"}
curl -s -w ' %{http_code}\n' 'http://127.0.0.1:7878/api/v1/map.svg?at=soon'
```

> **검증 상태(2026-12-10): 자동 시험만 통과했습니다.** 렌더러(이스케이프·배치·골든
> 파일), 끝점의 머리글과 오류, 웹 UI 스크립트(가짜 DOM 하네스)는 확인했습니다. **실제
> 브라우저에서 보지는 못했습니다.** 처음 열 때는 (1) 밝은·어두운 테마의 색, (2) 카드를
> 눌러 상세 화면으로 가는지, (3) 휴대폰 너비에서 가로 스크롤, (4) 시각 입력과
> `datetime-local`의 모양을 브라우저에서 직접 보십시오.

**3단계(2026-12-10): 타임라인 SVG와 웹 UI 탭.** 마이그레이션은 없습니다. 실행 파일만
바꿉니다. 1단계의 타임라인 줄 규칙도 함께 고쳤습니다(위 목록).

| 끝점 | 하는 일 |
|---|---|
| `GET /api/v1/timeline.svg?from=<RFC3339>&to=<RFC3339>&host=<이름>&project=<이름>&all=0\|1&download=0\|1` | 기간의 상태 구간을 그린 SVG (M6 3단계) |

- 질의와 오류는 `/api/v1/timeline`과 같습니다. 받아들여지지 않은 요청은 그림이 아니라
  400과 JSON `{"error": "<코드>"}`입니다.
- 응답 머리글은 `/api/v1/map.svg`와 같습니다(`image/svg+xml; charset=utf-8`,
  `Cache-Control: no-store`, `/icon.svg`과 같은 CSP). `download=1`이면
  `attachment`이고 파일 이름은 `ccwatch-timeline-<기간의 끝>.svg`(`YYYYMMDD-HHMMSS`,
  UTC)입니다. `to`가 없으면 지금입니다.
- 그림: 세션이 한 줄씩 아래로 늘어서고(기기가 바뀌는 곳에 구분선) 왼쪽에
  `기기 · 제목`, 오른쪽 트랙에 시간 축이 있습니다(제목과 메시지 표시는 아래
  "후속"에서 더했습니다). 눈금은 10분·30분·
  1시간·6시간·1일 가운데 기간에 맞춰 자동으로 고르고(자정은 날짜, 그 밖은 `HH:MM`,
  모두 UTC) 구간은 상태 색 막대입니다. `working` 막대는 너비가 되면 안에 도구 이름을
  적고, 막대마다 설명(`<title>`)에 상태·시작·끝·지속·도구가 있습니다. 줄은 세션
  상세 화면으로 가는 링크입니다. 끝난 구간은 없습니다(줄이 끝난 시각에서 멈춤).
- 60줄이 넘으면 60줄만 그리고 "N개 더 — 필터를 좁히세요"를 적습니다. 밝은·어두운
  테마는 그림 안의 `prefers-color-scheme` 칸으로 따라갑니다.
- `to`가 지금(1분 안이거나 뒤)이면 트랙 오른쪽 끝에 "지금" 세로선이 생깁니다.
- 웹 UI의 "타임라인" 탭은 `#/timeline?from=&to=`을 엽니다. 기간 빠른 선택(1시간·
  6시간·24시간·7일)과 `부터`·`까지` 직접 입력(브라우저 시간대, 보낼 때 UTC), 기기·
  프로젝트 선택이 있습니다. 기기·프로젝트는 **목록 화면의 필터와 같은 값**이라 한쪽에서
  바꾸면 다른 쪽("목록" 탭이 가리키는 주소)도 따라 바뀝니다.
- 지금으로 끝나는 기간은 실시간으로 바뀌고(1초 묶기, 숨겨진 탭에서는 받지 않음, 60초
  주기) 그림을 받을 때마다 창을 지금으로 옮깁니다(길이는 그대로). 지난 기간은
  움직이지 않습니다. 7일을 넘거나 거꾸로 된 기간은 보내지 않고 화면에 알립니다.
  "SVG 내려받기"는 보는 기간·걸러냄의 그림입니다.

확인:

```sh
curl -s -D - -o /tmp/timeline.svg 'http://127.0.0.1:7878/api/v1/timeline.svg' | grep -i -e content-type -e cache-control
head -c 120 /tmp/timeline.svg; echo
# → attachment; filename="ccwatch-timeline-<UTC 시각>.svg"
curl -s -D - -o /dev/null 'http://127.0.0.1:7878/api/v1/timeline.svg?download=1' | grep -i content-disposition
# → 400 과 {"error":"range_too_long"}
curl -s -w ' %{http_code}\n' 'http://127.0.0.1:7878/api/v1/timeline.svg?from=2026-11-01T00:00:00Z&to=2026-12-10T00:00:00Z'
# 줄 수: all 없이 / all=1
curl -s 'http://127.0.0.1:7878/api/v1/timeline' | grep -o '"session_id"' | wc -l
curl -s 'http://127.0.0.1:7878/api/v1/timeline?all=1' | grep -o '"session_id"' | wc -l
```

> **검증 상태(2026-12-10): 자동 시험만 통과했습니다.** 렌더러(눈금·좌표·잘린 구간·
> 60줄 제한·이스케이프·골든 파일), 끝점의 머리글과 오류, 줄 규칙(임시 데이터베이스),
> 웹 UI 스크립트(가짜 DOM 하네스)는 확인했습니다. **실제 브라우저에서 보지는
> 못했고**, 교정된 줄 규칙을 실제 운영 허브의 데이터로 다시 세 보지도 못했습니다.
> 처음 열 때는 (1) 막대 색과 막대 안 도구 이름의 대비, (2) 마우스를 올렸을 때 설명,
> (3) 기간 단추와 시각 입력의 모양, (4) 휴대폰 너비에서 가로 스크롤, (5) 6시간
> 타임라인의 줄 수가 끝난 세션 때문에 부풀지 않았는지를 직접 보십시오.

**후속(2026-12-11): 타임라인에 제목과 메시지 표시.** 마이그레이션도 새 설정 키도
없습니다. 실행 파일만 바꿉니다. DB 스키마는 그대로이고 이미 저장된 `events`·
`sessions` 행을 읽습니다.

- **제목**: 줄 이름이 `기기 · 프로젝트 · id8 · 이름`에서 `기기 · 제목`으로 바뀌었습니다.
  제목은 세션 이름(`session_title`), 없으면 마지막 프롬프트(`last_prompt_excerpt`)의
  첫 줄, 그것도 없으면 `프로젝트 · id8`입니다. 이름 열이 300px에서 340px로 넓어졌고
  트랙은 736px에서 696px로 좁아졌습니다. 줄에 마우스를 올리면 첫 줄에 제목 전체,
  둘째 줄에 `기기 · 프로젝트 경로 · id8`이 보입니다.
- **메시지 표시**: 줄마다 창 안의 대화 흐름을 작은 표시로 그립니다. 사용자 메시지
  (`UserPromptSubmit`)는 막대 위의 세모, Claude 응답 완료(`Stop`)는 막대 아래의 원,
  알림(`Notification`)은 막대 위의 마름모이고 범례에도 있습니다. 표시마다 설명에
  종류·시각(UTC)·글(프롬프트 앞부분이나 알림의 제목·내용, 200글자까지)이 있습니다.
  이웃한 표시가 6px보다 가까우면 하나로 묶어 고리로 그리고 설명에
  `메시지 N개 (HH:MM–HH:MM)`와 앞의 5개를 적습니다. 줄 높이가 26px에서 32px로
  늘어났습니다.
- **JSON**(`/api/v1/timeline`): 줄에 `title`이 생겼고(`name`은 그대로), `messages`에
  `{at, kind, text}`가 시각순으로 듭니다(`kind`는 `user`·`assistant`·`notice`이고
  글이 없으면 `text`가 없습니다). 메시지가 없는 줄에는 `messages` 키가 없고, 창 안
  메시지가 500개를 넘어 최근 것만 남긴 줄에는 `messages_capped: true`가 있습니다.
  묶는 일(6px)은 그림의 일이라 JSON에는 메시지가 각각 있습니다.
- 하네스가 넣은 메시지(`<task-notification>` 따위)도 `UserPromptSubmit`이라 글 없는
  사용자 표시로 나옵니다.

확인:

```sh
# 줄의 제목(`title`)과 메시지(`messages`)의 종류·글
curl -s 'http://127.0.0.1:7878/api/v1/timeline' | head -c 1500; echo
# 그림의 줄 이름(기기 · 제목)과 메시지 표시의 수
curl -s 'http://127.0.0.1:7878/api/v1/timeline.svg' | grep -o '<text class="ct-label">[^<]*</text>' | head
curl -s 'http://127.0.0.1:7878/api/v1/timeline.svg' | grep -o '<g class="ct-msg">' | wc -l
```

> **검증 상태(2026-12-11): 자동 시험만 통과했습니다.** 모델(제목의 차례, 창의
> 경계, 500개 상한), 저장소 읽기, 렌더러(표시의 자리·묶음·이스케이프·골든 파일),
> 끝점의 JSON과 SVG, 웹 UI 스크립트 하네스(줄과 표시의 `<title>`이 걸러낸 뒤에도
> 남는지)는 확인했습니다. **실제 브라우저에서 보지는 못했습니다.** 처음 열 때는
> (1) 제목이 잘리지 않고 읽히는지, (2) 표시의 모양·색 대비(밝은·어두운 테마),
> (3) 표시에 마우스를 올렸을 때 설명(겹친 표시는 `메시지 N개`), (4) 6시간 그림에서는
> 1px가 약 31초라 표시가 얼마나 자주 묶이는지를 직접 보십시오.

**4단계(2026-12-10): Mattermost `/ccw map`.** 같은 구조를 채팅에서 기기별 상태 개수로
봅니다. 설정·글의 모양은 §3.7의 "`/ccw map`"에 있습니다. 마이그레이션과 새 설정 키는
없습니다.

### 3.9 활동 데이터 (M7 1단계): SSE `activity`, `GET /api/v1/activity`

흐름 보기(`#/flow`, M7 2단계, §3.10)와 그 다시보기(M7 3단계, §3.11), 세션 상세의 대화
흐름(M7 4단계, §3.12)이 읽는 데이터입니다.
마이그레이션과 새 설정 키는 없습니다. 실행 파일만 바꿉니다.

| 끝점 | 하는 일 |
|---|---|
| `GET /api/v1/activity?from=<RFC3339>&to=<RFC3339>&session=<id>&host=<이름>&project=<이름>` | 기간 안의 활동 항목과 세션 (JSON) |

- `/api/v1/sessions`와 같은 읽기 끝점입니다(인증 없음, §6). 질의·오류는 타임라인과
  같은 규칙입니다: 기본 기간은 지금부터 10분, 최대 24시간, 창은 `from` 미포함·`to`
  포함이고 400 코드는 `invalid_from`·`invalid_to`·`invalid_query`·`range_too_long`·
  `inverted_range`·`before_recorded_history`입니다.
- 응답은 `{from, to, server_time, sessions[], items[], truncated}`입니다. 항목은 사용자
  메시지·응답 완료·알림·승인 요청·오류·도구 호출·세션 시작·끝·서브에이전트이고
  시각·`seq` 순서이며 최대 20,000개입니다(넘으면 최신 쪽만 남기고 `truncated: true`).
  세션에는 제목과 `from` 시점의 상태(`state`·`state_since`, 목록과 같은 `idle`·`unknown`
  포함)가 있어 상태 띠를 바로 칠할 수 있습니다.
- SSE 스트림(`GET /api/v1/stream`)에 이벤트 `activity`가 추가됐습니다. ingest가 봉투를
  저장해 커밋한 뒤 항목이 되는 봉투마다 한 번씩 나가고, 본문은 항목에 그 세션의 현재
  `title`·`project`를 더한 JSON입니다. 기존 이벤트(`host`·`session`·`action`·`reset`)는
  그대로입니다.
- 응답과 SSE 본문에는 프롬프트 앞부분과 알림·오류의 글이 들어 있습니다(§6).

확인:

```sh
curl -s 'http://127.0.0.1:7878/api/v1/activity' | head -c 600; echo
# → 400 과 {"error":"range_too_long"}
curl -s -w ' %{http_code}\n' 'http://127.0.0.1:7878/api/v1/activity?from=2026-12-10T00:00:00Z&to=2026-12-11T00:00:01Z'
# 항목이 생길 때마다 `event: activity` 한 줄이 더 나옵니다
curl -sN 'http://127.0.0.1:7878/api/v1/stream' | grep --line-buffered '^event: activity' | head -3
```

> **검증 상태(2026-12-11): 자동 시험만 통과했습니다.** 순수 함수(종류·값·200자
> 자르기·상한·세션 규칙·`from` 시점의 상태), 저장소 읽기(차례·창의 경계·걸러내기·
> 기록 시작), SSE(커밋 뒤 `seq` 순서, 실패한 묶음은 보내지 않음), 끝점의 JSON과 오류
> 코드는 임시 데이터베이스로 확인했습니다. **실제 운영 허브의 데이터 양으로 읽는 데
> 걸리는 시간은 재지 못했습니다.** `events`에 시각 색인이 없어 항목 조회는 표를
> 훑니다(30일 보관 기준 수십만 행 이하). 처음 올릴 때 위의 `curl`로 응답 시간을 한 번
> 보십시오.

### 3.10 라이브 흐름 (M7 2단계): 웹 UI "흐름" 탭

웹 UI 머리글 아래의 "흐름" 탭(`#/flow`)입니다. 세션이 가로 한 줄이고 시간은 오른쪽
"지금"에서 왼쪽으로 흐릅니다. 마이그레이션과 새 설정 키는 없습니다. 실행 파일만
바꿉니다(§3.9의 데이터를 읽습니다).

- 줄 왼쪽은 `기기 · 제목`(잘라서)과 그 아래 작은 기기 이름입니다. 누르면 세션 상세로
  갑니다. 줄 순서는 기기 → 시작 시각이고 40줄까지이며, 넘으면 "N개 더 — 필터를
  좁히세요"를 적습니다.
- 띠는 상태 색(목록·맵과 같은 색)이고 띠 위·아래에 표식이 찍힙니다: 사용자 메시지 ▼,
  Claude 응답 완료 ●, 알림 ◆, 승인 요청 ◆(테두리), 오류 ✕, 도구 호출은 띠 안의 가는
  세로선(1px 안에 여럿이면 하나). 서브에이전트는 띠 아래로 갈라지는 선입니다. 표식에
  마우스를 올리면 시각·종류·글을 보입니다.
- 창은 2분·10분(기본)·30분이고 기기·프로젝트는 목록 화면의 필터와 같은 값입니다.
  주소에 남습니다: `#/flow?win=10m&host=<이름>&project=<이름>`.
- 열 때 `GET /api/v1/activity`로 채우고 그 뒤에는 실시간(SSE)을 바로 그립니다. 탭이
  숨겨져 있는 동안에는 그리지 않다가 다시 보이면 그 사이를 다시 채웁니다. "일시정지"는
  그림만 멈춥니다(데이터는 계속 받고, 다시 누르면 지금으로 돌아옵니다).
- 시계 보정은 `server_time`으로 합니다. 브라우저 시계가 허브보다 2초 넘게 늦으면
  보정한 뒤 다시 읽습니다.
- 그림은 허브가 만들지 않고 브라우저가 그립니다. 세션 상세의 대화 흐름(4단계)은 §3.12,
  다시보기는 §3.11입니다.

확인:

```sh
curl -s 'http://127.0.0.1:7878/' | grep -c 'id="view-flow"'      # → 1 (탭이 있습니다)
# 브라우저: http://127.0.0.1:7878/#/flow  (창 30분: #/flow?win=30m)
```

> **검증 상태(2026-12-11): 자동 시험만 통과했습니다.** 순수 모형(`FlowModel`: 줄
> 순서·40줄 상한·눈금 병합·갈래·정리·시계 보정·창 폭)과 화면 시나리오(라우팅·주소·
> 필터·실시간·숨김·일시정지·실패)를 node 하네스로 확인했고, 그려진 SVG를 떼어 내어
> QuickLook으로 밝은·어두운 테마를 한 번 보았습니다. **실제 브라우저에서 보지는
> 못했습니다.** 처음 열 때 (1) 줄이 끼어들 때의 등장·자리 이동과 새 세션의 퍼짐,
> (2) 표식의 마우스 설명, (3) 운영 데이터 양에서 그림이 버벅이지 않는지, (4) 좁은
> 휴대폰에서 제목이 얼마나 잘리는지, (5) 운영 체제의 "동작 줄이기"를 켰을 때 효과가
> 꺼지는지를 직접 보십시오. 끝만 있는 서브에이전트는 6px짧은 갈래로만 보입니다.

### 3.11 다시보기 (M7 3단계): 흐름 탭의 지난 기간 재생

"흐름" 탭에 `from`·`to`가 있으면(`#/flow?win=10m&from=<RFC3339>&to=<RFC3339>`) 지난 기간을
가상 시계로 다시 그립니다. 라이브 흐름(§3.10)의 조판에서 "다시보기" 단추를 누르면 지난
1시간이 열립니다. 마이그레이션과 새 설정 키, 새 끝점은 없습니다(§3.9의 `GET /api/v1/activity`
한 번으로 범위 전체를 읽습니다).

- 기간은 최대 24시간입니다(빠른 선택 1·6·24시간, 시각 직접 입력은 타임라인과 같은
  뜻입니다). 배속은 1·10·60·600배(기본 60배)이고 진행 막대를 끌어 시각을 옮길 수 있습니다.
  끝에 닿으면 멈춥니다. 배속과 재생 위치는 주소에 남기지 않습니다.
- "지금으로"를 누르면 주소에서 `from`·`to`가 빠지고 라이브 흐름으로 돌아갑니다.
- 다시보기 동안에는 실시간(SSE) 활동을 그림에 넣지 않습니다. 연결은 그대로이고 목록·
  상세 화면은 계속 받습니다.
- 범위가 24시간을 넘거나 거꾸로였거나 기록 시작보다 이르면 허브가 400으로 거절하고 그
  이유를 안내 줄에 적습니다. 항목이 상한(20,000개)을 넘어 잘렸으면 그 사실도 알립니다.
- **상태 띠는 범위 안의 모든 상태 변화를 보여 주지는 못합니다.** 응답에 있는 것(범위
  시작 때의 상태, 끝난 시각, 목록의 행이 주는 마지막 전이)만 그리므로 그 사이는 길게
  이어집니다.

확인:

```sh
# 브라우저: http://127.0.0.1:7878/#/flow  에서 "다시보기" 단추
#           또는 http://127.0.0.1:7878/#/flow?from=2026-12-11T00:00:00Z&to=2026-12-11T01:00:00Z
curl -s -w ' %{http_code}\n' 'http://127.0.0.1:7878/api/v1/activity?from=2026-12-10T00:00:00Z&to=2026-12-11T00:00:01Z'
# → 400 range_too_long (화면의 다시보기도 이 답을 받으면 이유를 적습니다)
```

> **검증 상태(2026-12-11): 자동 시험만 통과했습니다.** 순수 블록(`FlowReplay`: 가상
> 시계·대본·재생기, 뒤로 돌려 다시 만든 그림이 앞으로 재생한 그림과 같은지)과 화면
> 시나리오(주소·조판·진행 막대·배속·등장 효과·거절·실시간 무시·"지금으로"·숨김)를 node
> 하네스로 확인했습니다. **실제 브라우저에서 보지는 못했습니다.** 처음 열 때 (1) 진행
> 막대의 모양과 끌기(누르는 동안 멈추고 놓으면 다시 재생)와 터치·키보드, (2) 60·600배에서
> 등장·자리 이동 효과가 꺼지는지, (3) 하루 치(항목 약 7천 개)를 600배로 재생하고 뒤로
> 끌 때 버벅이지 않는지, (4) 좁은 휴대폰에서 조판이 화면 안에 들어가는지를 직접 보십시오.

### 3.12 대화 흐름 (M7 4단계): 세션 상세의 시퀀스 다이어그램

세션 상세(`#/s/<id>`)의 "대화 흐름" 부분입니다. 시간이 위에서 아래로 흐르고 사용자 ↔ 세션 ↔
서브에이전트를 화살표로 잇습니다. 마이그레이션과 새 설정 키, 새 끝점은 없습니다(§3.9의
`GET /api/v1/activity`를 세션으로 걸러 하루씩 읽고 SSE `activity`를 잇습니다). 실행 파일만
바꿉니다.

- 처음에는 지금까지의 24시간(끝난 세션은 끝난 시각까지)을 읽고, 읽은 것 가운데 최근 50번의
  주고받기(사용자 메시지 기준)를 보여 줍니다. 앞은 "이전 N개 펼치기"로 펼치고, "이전 더
  보기"로 앞의 24시간을 읽습니다(세션의 시작 시각 앞에 닿으면 단추가 사라집니다).
- 연달은 도구 호출은 "도구 N회 · Bash, Read, Edit …" 한 줄이고 누르면 호출마다 시각과
  이름이 펼쳐집니다. 응답 완료에는 직전 사용자 메시지부터 걸린 시간이 붙습니다. 시작 기록이
  없는 서브에이전트 끝(운영 데이터의 대부분)도 세로줄과 끝 화살표로 그립니다.
- 살아 있는 세션은 실시간으로 아래에 이어 붙고, 그림의 맨 아래에 붙어 있었으면 따라
  내려갑니다(위로 올려 보았으면 자리를 지킵니다).
- "mermaid 내려받기"는 보이는 행을 `sequenceDiagram` 글(`.mmd`)로 내립니다. 문서에 붙일
  용도이고 사용자·모델이 쓴 글은 문법 글자를 전각으로 바꿔 깨지지 않게 합니다.
- 읽지 못하면 그 부분 안에서 허브의 오류 코드와 "다시 시도"를 보이고 상세 화면의 나머지는
  그대로입니다.

확인:

```sh
curl -s 'http://127.0.0.1:7878/' | grep -c 'id="seq-title"'      # → 1 (부분이 있습니다)
# 브라우저: http://127.0.0.1:7878/#/s/<세션 id>  의 "대화 흐름"
```

> **검증 상태(2026-12-11): 자동 시험만 통과했습니다.** 순수 블록(`SeqModel`: 묶기·세로줄
> 차례·50번 접기·좌표·mermaid 글의 무해화)과 화면 시나리오(읽기·"이전 더 보기"·펼침·
> 실시간·따라 내려가기·실패·내려받기)를 node 하네스로 확인했습니다. **실제 브라우저에서 보지는
> 못했고 그림을 파일로 렌더해 보지도 못했습니다.** 처음 열 때 (1) 세로줄 머리글이 용기 위에
> 붙어 있는지와 좁을 때의 가로 스크롤, (2) 화살표·점선·화살촉의 모양과 밝은·어두운 테마의
> 색, (3) 도구 묶음을 누르고 키보드로 펼칠 때의 모양, (4) 긴 세션에서 맨 아래 따라
> 내려가기, (5) "mermaid 내려받기"가 이 페이지의 CSP 아래에서 파일로 실제로 저장되는지와
> 받은 `.mmd` 파일이 mermaid에서 그려지는지(전체 폭 글자가 든 글도)를 직접 보십시오.

### 3.13 토큰 사용량 (M8 1단계): 수집, `POST`/`GET /api/v1/usage`, `ccwatch usage backfill`

세션마다 **실제로 쓴 토큰 양**을 기기 안에서 더해 숫자만 허브로 모읍니다. 1단계는
수집과 저장, 읽기 API까지입니다. 화면(`#/usage`, 목록의 "토큰" 열, 세션 상세의
"사용량")은 2단계에 있습니다(§3.14). Mattermost `/ccw usage`는 3단계라 아직 없습니다.
구조도는 [`docs/diagrams/m8-usage.mmd`](diagrams/m8-usage.mmd)에 있습니다.

![m8-usage 구조도](diagrams/m8-usage.svg)

<sub>원본: [`m8-usage.mmd`](diagrams/m8-usage.mmd) · 다시 그리기: `bash scripts/render-diagrams.sh`</sub>

**올리기 전에 허브 DB를 백업하십시오.** 이 단계에는 스키마 마이그레이션(7번)이
있습니다. 허브가 처음 시작할 때 빈 `usage` 표를 하나 만들 뿐입니다.

**무엇이 기기를 떠나는가.** 허브로 가는 행 하나에는 세션 id, 모델 이름, 출처
(`main`·`subagent`), 묶음 시각(UTC 정시)과 정수 누계 여섯 개만 있습니다. 대화 내용,
기록 파일 경로, 파일 이름, 작업 디렉터리는 어느 필드에도 없습니다. 경로는 기기의
`~/.local/state/ccwatch/usage/paths/<세션 id>`와 `usage/cursor/<세션 id>.json`에만
적히고 그 디렉터리는 기기를 떠나지 않습니다. 에이전트 로그에는 숫자와 실패의 종류만
적습니다.

| 끝점 | 하는 일 |
|---|---|
| `POST /api/v1/usage` | 기기가 묶음별 누계를 보냅니다 (기기 토큰 필요, `ingest`와 같은 인증). 한 번에 최대 2,000행 |
| `GET /api/v1/usage?from=&to=&group=host\|model\|provider\|day\|session&host=&model=&provider=&session=` | 기간의 합계를 묻는 기준별로 (인증 없음, 다른 읽기 끝점과 같음). `group=provider`·`provider=`·`session=`은 2단계(§3.14) |

- **수집**: hook은 페이로드의 `transcript_path`를 봉투에 넣지 않고(기존 규칙 그대로)
  기기 안의 파일에만 적습니다. 에이전트는 그 경로의 기록 파일(`~/.claude/projects/…/
  <세션 id>.jsonl`과 `<세션 id>/subagents/*.jsonl`)에서 새 줄만 읽어 응답마다 든 토큰
  수를 셉니다. 같은 응답이 여러 줄에 반복되면 `message.id`로 한 번만 셉니다.
- **언제**: 60초마다, 그리고 `Stop`·`SubagentStop`·`SessionEnd`·`PreCompact` 봉투를 보낸
  직후 그 세션을 읽습니다.
- **멱등**: 행은 묶음의 누계라 다시 보내면 허브는 덮어쓰기만 합니다. 보내다 실패하면
  다시 보냅니다. 에이전트가 다시 시작하면 추적하는 세션의 모든 묶음을 한 번 다시
  보냅니다.
- **읽기**: 기본 기간은 지금부터 30일, 최대 400일입니다. 창은 `from` 포함·`to` 미포함
  입니다. `group=day`의 날짜는 hub의 `[mattermost] timezone`(없으면 `UTC`)으로 세고
  응답의 `timezone`에 그 이름이 있습니다. `group=session`의 행은 합계가 큰 것부터이고
  `known`은 hub가 그 세션을 아는지입니다(채우기로만 들어온 세션은 거짓).
- **세션 JSON**: `/api/v1/sessions`의 행과 세션 상세에 사용량 행이 있는 세션만
  `usage`(모델별 합계와 그 합)가 붙습니다. `total`은 입력+캐시 생성+캐시 읽기+출력이고
  사고 토큰은 출력의 일부라 따로 보일 뿐 합계에 더하지 않습니다.
- **받지 않는 본문**(400과 `{"error": "<코드>"}`): `too_many_rows`, `invalid_body`,
  `invalid_session_id`, `invalid_model`, `invalid_source`, `invalid_bucket`,
  `invalid_counter`. 토큰의 기기와 본문의 `host`가 다르면 403, 본문이 1 MiB를 넘으면
  413입니다.
- **보관**: 허브는 행을 받은 시각부터 400일(§7.2). 기기의 `usage/` 파일은 세션이 끝난
  뒤 7일(SessionEnd가 없으면 바뀐 지 30일) 뒤 지웁니다.

**`ccwatch usage backfill`**은 수집기가 올라가기 전의 사용량을 한 번 채웁니다.
`--since 30d`(기본 30일) 안에 바뀐 `~/.claude/projects/*/<세션 id>.jsonl`(과
`*/subagents/*.jsonl`)을 읽어 같은 꼴로 보냅니다. `CLAUDE_CONFIG_DIR`가 있으면 그
아래를 봅니다. 다시 실행해도 결과가 같습니다. 출력은 묶음 수와 합계뿐이고 파일
경로·파일 이름·내용은 출력하지 않습니다. `--dry-run`은 읽기만 하고 보내지 않습니다
(허브 주소와 토큰도 필요 없습니다).

**올리는 순서:**

1. 허브 DB를 백업하고 허브를 먼저 올립니다(표 생성, 끝점). 새 허브는 이전 에이전트와
   함께 돌아도 됩니다.
2. 기기마다 설치 스크립트를 다시 실행해 실행 파일을 올립니다(`hook`·`agent`·`usage
   backfill`이 모두 바뀝니다). 설정은 그대로입니다. `[agent] usage = false`로 끌 수
   있습니다(§4.3).
3. 기기에서 `ccwatch usage backfill --dry-run`으로 합계를 본 뒤 `ccwatch usage
   backfill`로 보냅니다.

허브를 먼저 올리지 않으면 기기의 수집기는 `POST /api/v1/usage`의 404를 받고 그 사실을
경고로 한 번 남긴 뒤 10분간 보내기를 쉽니다. 허브를 올리면 다음 차례에 이어서
나갑니다(이벤트·하트비트에는 영향이 없습니다).

확인:

```sh
# 허브: 기기별 합계 (기본은 지금부터 30일)
curl -s 'http://127.0.0.1:7878/api/v1/usage' | head -c 700; echo
# 허브: 모델별·세션별·날짜별, 기간과 걸러내기
curl -s 'http://127.0.0.1:7878/api/v1/usage?group=model' | head -c 700; echo
curl -s 'http://127.0.0.1:7878/api/v1/usage?group=session&host=mac-b' | head -c 700; echo
curl -s 'http://127.0.0.1:7878/api/v1/usage?group=day&from=2026-12-01T00:00:00Z&to=2026-12-11T00:00:00Z' | head -c 700; echo
# → 400 과 {"error":"range_too_long"} (400일을 넘는 기간)
curl -s -w ' %{http_code}\n' 'http://127.0.0.1:7878/api/v1/usage?from=2025-01-01T00:00:00Z&to=2026-12-11T00:00:00Z'
# → 400 과 {"error":"invalid_group"}
curl -s -w ' %{http_code}\n' 'http://127.0.0.1:7878/api/v1/usage?group=hour'
# → 401 (토큰 없이는 쓸 수 없습니다)
curl -s -o /dev/null -w '%{http_code}\n' -X POST -H 'Content-Type: application/json' \
  -d '{"host":"mac-b","rows":[]}' http://127.0.0.1:7878/api/v1/usage
# 허브: 표의 행 수 (기기별)
sudo -u ccwatch sqlite3 /var/lib/ccwatch/hub.db 'SELECT host, COUNT(*) FROM usage GROUP BY host'
# 기기: 보낼 묶음 수와 합계만 본다 (경로·내용은 출력되지 않음, 보내지 않음)
ccwatch usage backfill --dry-run
ccwatch usage backfill --dry-run --since 60d
# 기기: 보낸다 (다시 실행해도 같습니다)
ccwatch usage backfill
# 허브: 사용량 행이 있는 세션의 목록 행에만 usage 키가 있다
curl -s 'http://127.0.0.1:7878/api/v1/sessions?all=1' | grep -o '"usage":{' | wc -l
```

기기에서 경로가 적힌 파일을 보려면(기기 안에서만) `ls ~/.local/state/ccwatch/usage/paths`
와 `~/.local/state/ccwatch/usage/cursor`입니다. 에이전트 로그(`agent.log`)에
`cannot send token usage`·`the hub refused the token usage` 경고가 없는지도 보십시오.

> **검증 상태(2026-12-11): 자동 시험만 통과했습니다.** 줄 해석·묶기·살피기·다시 보내기,
> 마이그레이션(임시 DB 올리기), 덮어쓰기·합계·보관 기간, 두 끝점의 계약(401·403·400
> 코드·413·멱등·묻는 기준·창·시간대), 실제 `ccwatch hook`과 실제 `ccwatch usage
> backfill`을 확인했습니다. **허브로 나가는 POST 본문 그 자체**를 가짝 허브가 받아 심어
> 둔 대화 글과 경로가 없는지, 키와 글자 값이 허용 목록 안인지도 봤습니다. 기록 파일
> 조각은 모두 손으로 만든 것입니다. 실제 기록 파일에서는 `ccwatch usage backfill
> --dry-run`만 돌려 봤습니다(30일: 세션 435개, 17.5초, 출력에 경로 없음). **실제 데이터의
> 보내기, 실제 Claude Code의 hook 페이로드, 실제 운영 허브 DB의 올리기, Linux 실행은
> 아직 확인하지 못했습니다.**

**알려진 오차.** 실제 기록 파일에는 **같은 응답이 다른 세션의 기록 파일에도 복사**되어
있는 경우가 있습니다. 이어 가기·포크로 앞의 대화가 새 세션 파일에 들어간 것과, 세션
도중에 작업 디렉터리가 바뀌어 같은 세션 id의 파일이 두 프로젝트 디렉터리에 있는
것입니다. 수집기는 세션마다 `message.id`로 한 번만 세므로 이런 응답은 **세션마다 한
번씩, 합계에서는 두 번** 셉니다. 어떻게 중복을 제거할지는 후속 과제로 남겨 두었습니다.

### 3.14 토큰 사용량 화면 (M8 2단계): `#/usage`, 제공자, `GET /api/v1/usage.svg`

허브에 모인 사용량을 웹 UI와 서버 렌더 SVG로 봅니다. 에이전트, 전송 형식, DB 스키마는
바뀌지 않으므로 **허브 바이너리만 바꾸고 다시 띄우면** 됩니다.

- **세션 목록 "토큰" 열:** 사용량 행이 있는 세션마다 4개 합계(입력 + 캐시 생성 + 캐시
  읽기 + 출력)를 줄임 숫자(`1.2M`)로 보여 줍니다. 마우스를 올리면 네 부분과 사고 토큰,
  그리고 모델별 줄(`제공자 · 모델: 합계`)이 뜹니다.
- **세션 상세 "사용량" 섹션:** 사용량 행이 있는 세션에만 보입니다. 제공자·모델별 표(제공자,
  모델, 입력, 캐시 생성, 캐시 읽기, 출력, 사고, 응답 수, 합계)와 그 세션의 시간별 쌓은
  막대 그림(`GET /api/v1/usage.svg?session=<세션 id>`, 내려받기 포함)이 들어 있습니다.
- **"사용량" 탭(`#/usage`):** 기간 빠른 선택(오늘 · 7일 · 30일)과 직접 입력(`from`·`to`,
  최대 400일), 묶기(제공자 · 모델 · 기기 · 날짜 · 세션 상위 20개), 걸러내기(제공자 · 기기 —
  그 기간의 데이터로 채움), "캐시 읽기 숨기기" 체크박스(기본 꺼짐 — 합계 칸·그림·표에 모두
  반영), 서버 렌더 SVG(`GET /api/v1/usage.svg`)와 내려받기 단추(`ccwatch-usage-<기간 끝 UTC>.svg`)가
  있습니다. 기간이 48시간 이하("오늘" 포함)이면 1시간 막대로, 그보다 길면 날짜 막대로
  그립니다.
- **제공자(provider) 규칙:** 에이전트가 보내는 `provider`는 도구(`"claude"`)이므로 모델의
  회사는 허브가 모델 이름 앞부분(대소문자 구분)으로 정합니다. 기본 규칙은
  `claude-` → `Anthropic`, `glm-` → `Z.ai`, `gemini-` → `Google`,
  `gemma-` → `Google (Gemma)`, `qwen` → `Qwen`, `gpt-`·`o1`·`o3`·`o4` → `OpenAI`,
  `deepseek` → `DeepSeek`, `llama` → `Meta (Llama)`, 그 밖은 `기타`입니다. 덮어쓰거나
  늘리려면 §3.3의 `[[usage.providers]]`를 적고 허브를 다시 시작하십시오(기본 규칙보다
  먼저 검사하며 첫 일치가 이깁니다. 빈 `prefix`·`name`이나 64개 초과는 허브 시작 시
  거절됩니다).
- **`<synthetic>` 제외:** Claude Code의 내부 자리표시자 모델 `<synthetic>`(토큰이 모두
  0)은 DB에 저장은 유지하되 **모든 읽기**(`GET /api/v1/usage`, `GET /api/v1/usage.svg`,
  세션 JSON의 `usage`, 웹 UI)에서 건너뜁니다.
- **API 추가(거꾸로 호환):** `GET /api/v1/usage`에 `group=provider`와 걸러내기
  `provider=`·`session=`이 늘었고, `group=model`의 각 행과 세션 `usage.models[]`에
  `provider` 필드가 붙습니다. 기존 필드는 바뀌지 않습니다. 새 끝점 `GET /api/v1/usage.svg`는
  같은 질의 매개변수에 `hide_cache_read=1`, `hourly=1`(48시간 초과 시 `400 range_too_long`),
  `download=1`을 받습니다. `session=<id>`만 주면 허브가 그 세션의 처음~마지막 묶음 범위로
  기간을 잡으며 48시간 이하일 때 1시간 막대로 그립니다.

확인:

```sh
# 허브: 제공자별·모델별(각 행에 provider 포함)·제공자 걸러내기
curl -s 'http://127.0.0.1:7878/api/v1/usage?group=provider' | head -c 700; echo
curl -s 'http://127.0.0.1:7878/api/v1/usage?group=model' | head -c 700; echo
curl -s 'http://127.0.0.1:7878/api/v1/usage?group=model&provider=Z.ai' | head -c 500; echo
# <synthetic>은 읽기에 나오지 않아야 합니다 (→ 0)
curl -s 'http://127.0.0.1:7878/api/v1/usage?group=model' | grep -c synthetic
# 그림: Content-Type(image/svg+xml)과 CSP 확인, 앞부분 확인
curl -s -D - -o /tmp/usage.svg 'http://127.0.0.1:7878/api/v1/usage.svg?from=2026-12-01T00:00:00Z&to=2026-12-11T00:00:00Z' \
  | grep -i -E '^(http/|content-type:|content-security-policy:)'
head -c 120 /tmp/usage.svg; echo
# 캐시 읽기 숨기기: 그림 안의 cache_read 막대 조각 수가 0이어야 합니다
curl -s 'http://127.0.0.1:7878/api/v1/usage.svg?from=2026-12-01T00:00:00Z&to=2026-12-11T00:00:00Z&hide_cache_read=1' \
  | grep -c 'cu-seg cu-k-cache_read'
# 1시간 막대: 48시간 안이면 200, 넘으면 400과 {"error":"range_too_long"}
curl -s -o /dev/null -w '%{http_code}\n' 'http://127.0.0.1:7878/api/v1/usage.svg?from=2026-12-10T00:00:00Z&to=2026-12-11T00:00:00Z&hourly=1'
curl -s -w ' %{http_code}\n' 'http://127.0.0.1:7878/api/v1/usage.svg?from=2026-12-01T00:00:00Z&to=2026-12-11T00:00:00Z&hourly=1'
# 세션 그림과 내려받기 머리글 (실제 세션 id로 바꾸십시오)
curl -s -D - -o /dev/null 'http://127.0.0.1:7878/api/v1/usage.svg?session=<세션 id>&download=1' \
  | grep -i -E '^(http/|content-disposition:)'
```

브라우저에서 `http://127.0.0.1:7878/#/usage`(또는 tailnet 주소의 `#/usage`)를 열어
오늘·7일·30일, 묶기, 제공자·기기 걸러내기, "캐시 읽기 숨기기", SVG 내려받기와 밝은·어두운
테마를 확인하고, 목록의 "토큰" 열과 세션 상세의 "사용량" 섹션도 보십시오.

> **검증 상태(2026-12-11): 자동 시험과 루프백의 실제 실행 파일·헤드리스 Chrome까지
> 확인했습니다.** Rust 시험(제공자 규칙과 덮어쓰기, SQL·Rust 일치, `<synthetic>` 제외,
> SVG 결정성과 XML 이스케이프, 세션 그림 범위)과 웹 UI 하네스(31건 추가)가 통과했고,
> 빌드 Mac의 임시 허브(`127.0.0.1`)에서 실제 바이너리와 헤드리스 Chrome으로 JSON·SVG·
> 웹 화면(밝은·어두운 테마, 오늘 1시간 막대, 목록 토큰 열, 상세 사용량, 잘못된
> `[[usage.providers]]` 시작 거절)을 확인했습니다. **실제 브라우저에서의 마우스 올리기·클릭·
> SVG 내려받기 동작, 실제 360px 휴대폰 화면(헤드리스 Chrome 최소 창 너비 때문에 가짜 DOM
> 배치 모형으로만 확인), 운영 규모 데이터, Safari·Firefox 렌더는 아직 확인하지
> 못했습니다.**

### 3.15 세션 사이 메시지 경로 (M9 1단계): `session_links`, `GET /api/v1/links`, `session_message`

Claude 세션 사이 `SendMessage`로 주고받은 메시지를 허브가 짝지어 저장하고 API·활동
스트림으로 내보냅니다. **에이전트·봉투·필터와 웹 UI는 바뀌지 않으므로 허브 실행 파일만
바꾸고 다시 띄우면** 됩니다. 화면 표시(흐름 화살표·맵 선·대화 흐름 레인)는 3단계에 있습니다.

**올리기 전에 허브 DB를 백업하십시오.** 이 단계에는 스키마 마이그레이션(8번)이 있습니다.
허브가 처음 시작할 때 `session_links` 표와 세 색인을 만들고, 같은 트랜잭션 안에서 기존
`events`의 `<cross-session-message` 머리글이 든 `UserPromptSubmit`을 시각순으로 한 번
훑어 채웁니다(로그에는 `scanned`·`linked`·`skipped` 건수만 남김).

- **짝짓기 규칙(순서대로):** (1) `name == from-name`이면서 받은 시각 60초 안에
  `SendMessage` `PreToolUse`가 있는 가장 가까운 다른 세션(`name+tool`), (2) `name ==
  from-name`이고 24시간 안에 활동이 있는 유일한 다른 세션(`name`), (3) 기기 무관하게
  10초 안에 `SendMessage` `PreToolUse`를 낸 유일한 다른 세션(`tool`), (4) 그 밖은 외부
  노드(`local`·`bridge`, `none`). 받는 세션 자신은 항상 제외합니다.
- **지연 보낸 쪽 격상:** 보낸 쪽 `SendMessage` `PreToolUse`가 받는 쪽보다 늦게 도착하면
  이후 60초 안에 들어온 `none`·`name` 링크를 다시 짝지어 `name+tool`이나 `tool`로 격상하고
  **같은 `link_id`**로 새 `session_message` SSE 항목을 발행합니다.
- **끝점과 활동 항목:**
  - `GET /api/v1/links?from=&to=&session=` (인증 없음, 다른 읽기 끝점과 같음): 기본 최근
    24시간, 최대 7일(넘으면 `400 range_too_long`), 최신순 최대 5,000행(`truncated` 플래그).
    `session`은 받는 쪽·보낸 쪽 어느 한쪽이라도 일치하는 행을 돌려줍니다.
  - `GET /api/v1/activity`와 SSE `activity`: 받는 세션에 `kind = "session_message"` 항목
    (`link_id`, `receiver_session`, `sender_session`, `sender_label`, `sender_kind`,
    `matched_by`)이 추가됩니다. 기존 `user` 항목은 그대로 유지되고 현재 웹 UI는 모르는
    종류를 무시합니다.
- **개인정보와 보관:** `session_links`·`/api/v1/links`·`session_message`에는 머리글 속성과
  세션·기기 id/표시 이름만 저장·출력하며 메시지 본문은 절대 포함하지 않습니다. 보관 기간은
  `events`와 같은 30일입니다(`Store::retain`).

확인:

```sh
# 허브: 최근 24시간 세션 사이 메시지 링크 (최신순)
curl -s 'http://127.0.0.1:7878/api/v1/links' | head -c 700; echo
# 특정 세션이 보냈거나 받은 링크만 조회
curl -s 'http://127.0.0.1:7878/api/v1/links?session=<세션 id>' | head -c 700; echo
# 7일 초과 기간은 400과 {"error":"range_too_long"}
curl -s -w ' %{http_code}\n' \
  'http://127.0.0.1:7878/api/v1/links?from=2026-12-01T00:00:00Z&to=2026-12-08T00:00:01Z'
# 활동 API에 session_message 항목 확인 (기존 user 항목과 공존)
curl -s 'http://127.0.0.1:7878/api/v1/activity?session=<받는 세션 id>' | grep -o '"kind":"[^"]*"'
# 허브 DB: 표 행 수와 규칙별 분포
sudo -u ccwatch sqlite3 /var/lib/ccwatch/hub.db \
  'SELECT matched_by, sender_kind, COUNT(*) FROM session_links GROUP BY matched_by, sender_kind'
```

> **검증 상태(2026-12-12): 자동 시험만 통과했습니다.** 순수 머리글 해석기(실측 2가지 모양,
> 속성 순서, XML 엔티티, 잘린 머리글, `"><script>` 주입 형태, 제어 문자·200자 제한)와
> 4단계 짝짓기·본인 제외·지연 보낸 쪽 격상·8번 마이그레이션과 초기 채우기 멱등성·보관
> 기간 삭제·`GET /api/v1/links`·`GET /api/v1/activity`·SSE `session_message`와 UI 하네스를
> 확인했습니다. **실제 운영 허브 DB 사본 올리기와 실제 다중 기기 `SendMessage` 지연 도착은
> 아직 실측하지 못했습니다.**

### 3.16 하위 실행의 부모 찾기 (M9 2단계): 봉투 `parent_claude_pid`·`entrypoint`, 세션 JSON `kind`·`children`, `[notify] headless`

다른 Claude Code 세션의 Bash 도구가 `claude -p`로 띄우는 **하위 실행**(임시 실행)을
띄운 세션 밑으로 잇습니다. 하위 실행이 많아지면 목록이 길어지고 알림이 묻히는 문제를
줄이기 위한 기능입니다. **스키마
마이그레이션은 없습니다.** 쓰는 열(`parent_session_id`·`lineage_kind`·`entrypoint`)과
`(host_id, pid, proc_start)` 색인은 M1부터 있던 것입니다. 하트비트도 웹 UI도 바뀌지
않습니다(화면에서 접는 일은 3단계에 있습니다).

**무엇이 바뀌는가.**

- **hook → 봉투:** `ccwatch hook`이 부모 사슬을 올라가 가장 가까운 `claude`(자기
  프로세스, 최대 8단계)를 찾은 뒤 그 위에서 최대 16단계(`MAX_SPAWN_LEVELS`)까지 더
  올라가 다음으로 만나는 `claude`를 **이 세션을 띄운 세션의 프로세스**로 보고, 봉투에
  `parent_claude_pid`·`parent_proc_start`를 적습니다. 함께 hook 환경 변수
  `CLAUDE_CODE_ENTRYPOINT`(예: `claude-desktop`, `cli`, `sdk-cli`, `claude-vscode`)를
  읽어 앞뒤 공백을 떼고 32자 이하 `[A-Za-z0-9._-]`일 때만 `entrypoint`에 적습니다.
  없거나 형식 밖이면 `null`입니다. 기기 밖으로 나가는 새 정보는 **정수 하나, 시작 시각
  하나, 32자 이하의 짧은 식별자 하나**뿐입니다(프로세스의 경로·이름·인자는 나가지
  않습니다).
- **hub:** 봉투에 `entrypoint`가 있고 세션 행의 `entrypoint`가 비어 있으면(NULL·빈 글자)
  그 값으로 채웁니다(하트비트 등 이미 정해진 값은 덮어쓰지 않고 다르면 debug 로그만
  남깁니다). 같은 기기에서 `parent_claude_pid`와 `parent_proc_start`가 모두 같은
  세션을 부모로 `sessions.parent_session_id`에 잇고 `lineage_kind`을 `spawned`로
  적습니다. 한 번 정해진 부모는 바꾸지 않고 순환(A → B → A)은 거절합니다. 부모를 아직
  모르면 비워 두고 그 세션의 다음 봉투에서 다시 봅니다.
- **세션 JSON**(`GET /api/v1/sessions`, `GET /api/v1/sessions/{id}`, SSE `session`):
  - `kind`: 모든 행에 있습니다. `entrypoint == "sdk-cli"`이거나 부모가 이어진
    (`lineage_kind == "spawned"`) 세션이면 `"headless"`, 그 밖은 `"interactive"`입니다.
  - `parent_session_id`: M1부터 있던 키입니다. 이제 임시 실행에도 채워집니다.
  - `children`: **자식이 있는 행에만** 있는 키입니다. `{"total": N, "live": M}`은 이
    세션을 부모로 둔 세션의 수와 그중 살아 있는(끝나지도 죽지도 않은) 수입니다.
  - 자식이 처음 이어지거나 살아 있게·끝나게 바뀌면 부모 행도 SSE `session`으로 다시
    나갑니다.
- **알림:** `hub.toml`의 `[notify] headless`(기본 `false`)입니다. 꺼져 있으면 임시 실행의
  **죽음·오류·승인 대기** 알림을 ntfy·webhook(Mattermost용 webhook과 그 글의 버튼
  포함) 어디로도 보내지 않고 알림 기록에도 남기지 않습니다. 대화형 세션의 알림, 기기
  끊김·다시 연결, 원격 조작 실패는 그대로 나갑니다.
- **Mattermost:** `/ccw ls`와 고정 상태 글에서 임시 실행은 자기 줄을 갖지 않습니다.
  띄운 세션의 줄에 ` +N`(살아 있는 하위 실행의 수)로만 세고, 띄운 세션을 모르는 임시
  실행은 맨 뒤 `백그라운드 실행 N개` 한 줄로 셉니다. `/ccw map`은 기기 줄에 ` · +N`을
  더합니다. `/ccw show`·`kill`·`resume`은 모든 세션을 그대로 찾습니다.
- **웹 UI·SVG 화면 접기 (M9 3단계 A):** 허브 실행 파일만 올리면 적용됩니다(마이그레이션
  없음).
  - **목록(`#/`):** 기본은 대화형 세션만 최상위 행으로 보이고, 부모 행 아래 `"하위 실행
    N개 · M개 작업 중"`(클릭·Enter로 펼침/접기, SSE 갱신 뒤에도 펼침 유지)과 맨 아래
    `"백그라운드 실행 N개"` 묶음으로 접힙니다. 요약 카운터는 세션 수를 그대로 셉니다.
  - **흐름·다시보기(`#/flow`)·타임라인(`#/timeline`, `/api/v1/timeline.svg`):** 하위
    실행은 부모 줄 아래 갈래로, 부모 없는 임시 실행은 `"백그라운드 실행"` 한 줄로
    접히며 줄 수 상한에 들지 않습니다. 흐름에서는 갈래나 줄 라벨을 눌러 자기 줄로
    펼칠 수 있습니다.
  - **구조 맵(`#/map`, `/api/v1/map.svg`):** 부모 카드에 `+N` 배지(살아 있는 수, 없으면
    전체 수; 툴팁에 기준과 최대 10개 제목)를 붙이고, 부모 없는 임시 실행은 기기별
    `"백그라운드 실행 N개"` 작은 카드로 묶습니다.
  - **`headless=all`:** 목록·맵·타임라인·흐름의 "임시 실행 모두 보기" 토글(주소 조각
    `?headless=all`)과 API 질의 `GET /api/v1/map?headless=all`, `map.svg?headless=all`,
    `timeline?headless=all`, `timeline.svg?headless=all`로 접지 않은 전체 화면을 되살릴
    수 있습니다.
  - **세션 상세(`#/s/<id>`):** 부모가 있으면 머리글에 `"상위 세션: <제목>"` 링크를,
    자식이 있으면 `GET /api/v1/sessions?all=1&parent=<id>`로 조회한 `"하위 실행"` 목록을
    보여 줍니다.

**알려진 한계.** 이제 hook이 환경 변수 `CLAUDE_CODE_ENTRYPOINT`를 봉투에 함께 싣고 hub가
세션의 빈 `entrypoint`를 바로 채우며, 부모가 이어진(`lineage_kind == "spawned"`) 세션도
`kind = "headless"`로 분류합니다. 실제 확인에서 Claude Desktop 세션의 Bash 도구로
`env -i` 없이 띄운 `claude -p`는 부모의 `CLAUDE_CODE_ENTRYPOINT=claude-desktop`을 물려받아
하트비트 전에 끝나면 `entrypoint`가 `claude-desktop`으로 남았으나, 부모 연결로 첫
이벤트부터 `headless`가 되어 알림 가림과 Mattermost 접기가 적용됩니다. 다만 부모를 찾지
못했고 `CLAUDE_CODE_ENTRYPOINT`도 `sdk-cli`가 아닌 환경, 또는 기기의 hook·에이전트를 아직
올리지 않은 경우에는 하트비트가 올 때까지 `kind = "interactive"`로 남습니다.

**올리는 순서 — 모든 기기의 실행 파일을 올려야 합니다.**

1. 허브 실행 파일을 올리고 다시 띄웁니다. 마이그레이션이 없으니 DB 백업은 평소처럼
   하면 됩니다.
2. **기기마다 설치 스크립트를 다시 실행합니다.** hook과 에이전트는 같은 실행 파일
   하나에 들어 있고, hook은 이미 `~/.claude/settings.json`에 등록돼 있으니 `--no-hooks`로
   6단계를 건너뜁니다. 이미 등록된 hook(cc-status 따위)은 그대로 남습니다.

   ```sh
   curl -fsSL http://100.64.0.10:7878/install.sh | sh -s -- --no-hooks
   ```

   **에이전트까지 올려야 하는 이유:** 에이전트는 spool 줄을 읽었다가 다시 만들어 허브로
   보냅니다. 옛 에이전트는 새 hook이 적은 `parent_claude_pid`·`parent_proc_start`·
   `entrypoint`를 모르는 키로 버립니다. hook만 새로워도 부모 연결과 hook 진입점이
   허브까지 닿지 않습니다.

3. 허브만 먼저 올리거나 기기만 먼저 올려도 깨지지 않습니다(아래 "호환"). 다만 **둘 다
   올라간 뒤의 봉투부터** 이어집니다. 올리기 전 세션은 채우지 않습니다(프로세스 정보가
   남아 있지 않습니다).

**호환.** 어느 쪽을 먼저 올려도 동작합니다. 옛 hub는 새 봉투의 세 키를 모르는 키로
넘기고, 새 hub는 옛 봉투의 빠진 키를 `null`로 읽습니다. 새 hub는 이미 올린 기기의 세션에
`kind`(진입점을 아는 세션)과 `children`(`/clear`·`/compact`으로 이어진 세션의 수)을 바로
냅니다.

확인:

```sh
# 허브: 세션 행의 kind·parent_session_id·children
#   children 키는 자식이 있는 행에만 있어 없으면 null로 보입니다
curl -s 'http://127.0.0.1:7878/api/v1/sessions' \
  | jq -c '.[] | {id: .session_id[0:8], kind, parent: .parent_session_id, children}'
# → {"id":"0b1d96c1","kind":"interactive","parent":null,"children":{"total":2,"live":1}}
#   {"id":"dddd4444","kind":"headless","parent":"0b1d96c1-…","children":null}
# jq가 없으면 앞부분만 봅니다
curl -s 'http://127.0.0.1:7878/api/v1/sessions' | grep -o '"kind":"[a-z]*"' | sort | uniq -c

# 기기: 오늘의 spool 줄이 세 키를 실었는지
#   새 hook은 값 또는 null을 적고, 옛 hook이 쓴 줄에는 키 자체가 없습니다
grep -ho '"parent_claude_pid":[^,]*,"parent_proc_start":[^,]*,"entrypoint":[^,]*' \
  ~/.local/state/ccwatch/spool/$(date -u +%Y%m%d).jsonl | sort | uniq -c

# 허브 DB: 이어진 세션의 수
sudo -u ccwatch sqlite3 /var/lib/ccwatch/hub.db \
  'SELECT lineage_kind, COUNT(*) FROM sessions WHERE parent_session_id IS NOT NULL GROUP BY lineage_kind'
```

임시 실행을 하나 띄워 보는 확실한 방법은 아무 Claude Code 세션에서 Bash 도구로
`claude -p "1 더하기 1은?"`을 실행하는 것입니다. 그 세션의 하위 실행이 `kind = "headless"`,
`parent_session_id` = 그 세션의 id로 나와야 합니다.

> **검증 상태(2026-12-12): 자동 시험만 통과했습니다.** 합성 프로세스 사슬로 걷기(자기
> 프로세스 8단계·그 위 16단계 별도 상한·순환·자기 참조·읽을 수 없는 조상 포함), hook의
> 주입 가능한 환경 변수 조회와 `entrypoint` 정제, serde 수준의 양방향 호환, 임시 DB에서의
> 봉투 `entrypoint` 채우기(NULL·빈 글자 채움·기존 값 유지 및 debug 로그·하트비트 없는
> 짧은 `headless` 알림 가림)와 부모 연결(같은 묶음·나중에 알려진 부모·덮어쓰지 않음·자기
> 제외·순환 거절·다른 기기의 같은 pid·시작 시각 불일치), `kind`·`children`, 루프백 가짜
> sink로 보내지는 알림(`[notify] headless` 켜고 끄고), `/ccw ls`·`/ccw map`·고정 상태 글의
> 접기를 확인했습니다. **실제 기기의 프로세스 사슬 깊이와 이어지는 비율, 실제 Claude Code
> hook 환경의 `CLAUDE_CODE_ENTRYPOINT` 값, 운영 규모의 DB에서 자식 수를 세는 시간, 실제
> Mattermost 앱의 ` +N`·`백그라운드 실행 N개` 줄, 실제 ntfy·webhook으로 가려진 알림이 나가지
> 않는 일, Linux(WSL2)에서의 동작은 아직 실측하지 못했습니다.**

#### 화면의 메시지 경로 `links=0` (M9 3단계 B)

세션 사이 메시지(M9 1단계, §3.15)를 화면에 경로로 그립니다. **마이그레이션도 새 설정
키도 없습니다. 허브 실행 파일만 바꾸면 됩니다**(기기의 hook·에이전트는 그대로). 어느
화면도 메시지 본문을 보여 주지 않고 제목·세션 id·기기·시각·짝짓기 규칙만 씁니다.

- **흐름(`#/flow`)·다시보기:** 메시지가 도착한 시각에 보낸 줄에서 받은 줄로 화살표가
  생기고 4초 동안 강조된 뒤 흐려진 채 창 안에 남습니다. 보낸 세션이 화면에 없으면(필터·
  창 밖, 보낸 세션을 모름) 맨 위 "다른 세션" 띠에서 출발합니다. 화살표에 마우스를 올리면
  `보낸 → 받은 · 시각`이 보이고, 시각으로만 짝지은 것에는 "시각으로 짐작함"이 붙습니다.
- **구조 맵(`#/map`, `GET /api/v1/map`, `/api/v1/map.svg`):** 기준 시각 전 24시간의
  메시지를 세션 카드 사이 선으로 그립니다(굵기 = 건수, 화살표 = 방향, 점선 = 보낸
  세션을 모름, 기기 사이 선 포함). 맵에 없는 보낸 쪽은 열 아래 "외부" 상자 하나에서
  출발하고 접힌 임시 실행은 부모 카드에 붙습니다. 마우스를 올리면
  `보낸 → 받은 · N건 · 마지막 HH:MM`(UTC)이 보입니다. "메시지 경로" 체크박스(기본
  켜짐)를 끄면 주소가 `#/map?links=0`이 되고 그림과 내려받기에서 선이 빠집니다.

  | 끝점 | 하는 일 |
  |---|---|
  | `GET /api/v1/map?at=<RFC3339>&all=0\|1&headless=all&links=0\|1` | 시점의 구조. 링크가 있으면 `edges`·`external_senders`를 함께 돌려주고 `links=0`이면 뺍니다 |
  | `GET /api/v1/map.svg?at=&all=&headless=&links=0\|1&download=0\|1` | 같은 질의로 그린 SVG. 선은 카드의 글을 가리지 않는 별도 층에 있습니다 |

- **세션 상세(`#/s/<id>`):** "대화 흐름"에 "다른 세션" 세로줄이 생기고 받은 메시지는
  거기서 세션으로, 보낸 메시지는 세션에서 거기로 화살표가 갑니다. 화살표의 글은 상대
  세션 제목이고 누르면 그 세션의 상세로 갑니다. mermaid 내려받기에도 `X`(다른 세션)
  참가자와 화살표가 들어갑니다. 상세의 "타임라인" 목록에서는 받은 메시지가
  `받은 메시지 · ← <보낸 세션>`으로, 보낸 메시지가 `보낸 메시지 · → <받는 세션>`으로
  보이고 상대 세션을 알면 링크입니다(이 줄에는 머리글 글과 메시지 앞부분을 보이지
  않습니다). 보낸 메시지는 받는 쪽 기록에만 남으므로 페이지가
  `GET /api/v1/links?session=<id>`로 읽습니다.

확인:

```sh
# 구조 맵의 엣지 수 (최근 24시간 메시지가 없으면 edges 키 자체가 없습니다)
curl -s 'http://127.0.0.1:7878/api/v1/map' | jq -c '.edges // [] | length'
# → 400 과 {"error":"the query parameter `links` must be 0 or 1, not \"2\""}
curl -s -w ' %{http_code}\n' 'http://127.0.0.1:7878/api/v1/map.svg?links=2'
# 그림 속 선의 수 (엣지마다 하나)와 꺼졌을 때의 0
curl -s 'http://127.0.0.1:7878/api/v1/map.svg' | grep -c 'class="cm-edge-path"'
curl -s 'http://127.0.0.1:7878/api/v1/map.svg?links=0' | grep -c 'class="cm-edge-path"'
```

> **검증 상태(2026-12-12): 자동 시험만 통과했습니다.** Rust 시험(엣지 집계·점선·기기
> 사이 선·외부 상자·접힌 임시 실행이 부모 카드에 붙음·`links=0`일 때 카드 좌표 불변과
> 골든 SVG), HTTP 통합 시험(2개 기기와 모든 짝짓기 규칙의 픽스처)과 웹 UI 하네스 16건
> (SSE 화살표·같은 `link_id` 교체·"다른 세션" 띠·다시보기·체크박스·상세 세로줄과
> 링크·mermaid 이스케이프)를 확인했고 골든 SVG는 QuickLook(밝은 테마)으로만
> 보았습니다. **실제 브라우저의 화살표와 선의 모양·마우스 설명, 어두운 테마, 휴대폰
> 화면, Safari·Firefox, 운영 규모에서의 읽기 시간은 아직 확인하지 못했습니다.**

## 4. Mac 에이전트 설치

> 보통은 위 "새 기기 추가 (설치 스크립트)"의 한 줄이 이 절차를 자동으로 합니다. 여기는
> 손으로 하는 예비 절차입니다. 건드리는 파일과 권한은 스크립트와 같습니다.

### 4.1 실행 파일

```sh
mkdir -p ~/.local/bin ~/.local/state/ccwatch
install -m 0755 target/release/ccwatch ~/.local/bin/ccwatch
```

### 4.2 토큰

허브에서 받은 토큰을 파일에 둡니다. **권한이 정확히 `0600`이어야 합니다.** 느슨하면
에이전트는 시작을 거절합니다.

```sh
printf '%s\n' '<gen-token의 첫 줄>' > ~/.config/ccwatch/token
chmod 600 ~/.config/ccwatch/token
```

기기에서 직접 만들 수도 있습니다(M4). 기기에서 `ccwatch token init`을 실행하면 토큰
파일을 만들고(없을 때만, 권한 `0600`) **해시 블록만** 출력합니다. 토큰 파일이 이미 있으면
건드리지 않고 그 토큰의 블록을 보여 줍니다. 블록을 운영자에게 보내 `hub.toml`에 넣게
하면 됩니다. 토큰 자체는 기기 밖으로 나가지 않습니다. 설치 스크립트의 5단계가 바로
이 방법입니다. 있는 토큰의 블록은 `ccwatch token show-hash`로 다시 볼 수 있습니다.

```text
$ ccwatch token init --host linux-a
[[hosts]]
name = "linux-a"
token_sha256 = "9f2c…"
```

### 4.3 `config.toml`

`~/.config/ccwatch/config.toml` (hook과 에이전트가 같은 파일을 씁니다):

```toml
host = "mac-a"                         # 허브의 [[hosts]] name과 같아야 합니다

[agent]
hub_url = "https://hub.example.internal"
token_file = "~/.config/ccwatch/token" # 기본값
heartbeat_secs = 30
use_session_registry = true
spool_keep_days = 7
remote_actions = []                    # 기본값: 원격 조작 끔. 켜려면 §4.6
usage = true                          # 기본값: 토큰 사용량 수집 (M8, §3.13)
```

- `hub_url`: `http://` 또는 `https://`. 끝의 `/`는 있어도 없어도 됩니다.
- `heartbeat_secs`: 1 이상 86400 이하.
- `use_session_registry`: `~/.claude/sessions/<pid>.json`을 읽어 세션 이름·진입점을
  덧붙입니다. 문서화되지 않은 내부 파일이라 형식이 바뀌어도 나머지는 그대로 동작합니다.
- `spool_keep_days`: 허브가 확인한 spool 파일을 며칠 남길지. 확인되지 않은 파일은 지우지
  않습니다.
- `remote_actions`, `claude_path`: 원격 조작입니다(§4.6).
- `usage`: 토큰 사용량 수집입니다(M8, §3.13). 기본값은 `true`입니다. 끄면 hook이 기록
  파일 경로를 적지 않고 에이전트의 수집기도 돌지 않습니다. 이벤트·하트비트에는 영향이
  없습니다.
- `redact_paths`: `~/working/<도메인>/<프로젝트>/**`처럼 적습니다. `~/working`이 다른
  볼륨으로 연결된 Mac(부록 참고)에서 Claude Code가 실제 경로를 보고해도 가림이
  일어납니다. hook이 세션의 작업 폴더를 주소 그대로와 실제 경로 둘 다에서 `redact_paths`와
  대조하기 때문입니다.

### 4.4 hook 설치

기존 hook 항목은 건드리지 않고 덧붙입니다.

```sh
ccwatch install-hooks                  # 바뀔 내용을 먼저 보려면 --dry-run
```

### 4.5 launchd

서식은 [`deploy/launchd/com.ccwatch.agent.plist`](../deploy/launchd/com.ccwatch.agent.plist)입니다.
`__HOME__`을 홈 경로로 바꿔 설치합니다.

```sh
sed -e "s|__HOME__|$HOME|g" \
  deploy/launchd/com.ccwatch.agent.plist > ~/Library/LaunchAgents/com.ccwatch.agent.plist
plutil -lint ~/Library/LaunchAgents/com.ccwatch.agent.plist
launchctl bootstrap gui/$(id -u) ~/Library/LaunchAgents/com.ccwatch.agent.plist
launchctl print gui/$(id -u)/com.ccwatch.agent | head
tail -f ~/.local/state/ccwatch/agent.log
```

- **LaunchAgent(GUI 세션)로 띄웁니다.** 사용자 세션 안에서 돌아야 합니다. 비대화형 SSH에서는
  `claude` 로그인이 안 되는 것이 확인되어 있고, M3의 resume이 키체인을 쓰기 때문입니다.
- 홈 볼륨 안의 경로만 씁니다. launchd 작업은 TCC 허용 없이 외장 볼륨을 읽지 못합니다.
- 설정 오류로 exit 1로 끝나면 10초 뒤 다시 띄웁니다. `launchctl bootout`으로 멈춘 것
  (SIGTERM, exit 0)은 되살리지 않습니다.
- 에이전트는 SIGTERM을 받으면 진행 중인 요청을 마무리하고 커서를 저장한 뒤 exit 0으로
  끝납니다. 받아 둔 원격 조작이 있으면 그것부터 끝내고 보고한 뒤 멈춥니다.

### 4.6 원격 조작 켜기 (M3)

원격 조작(원격 `kill`, 죽은 세션 `resume`)은 **기본값으로 꺼져 있습니다.** 스위치는
`config.toml`의 `[agent]` 표 하나뿐입니다. `install-hooks`에 켜는 깃발은 없습니다.

```toml
[agent]
remote_actions = ["kill", "resume"]   # 기본값 []: 원격 조작을 하나도 받지 않습니다
claude_path = "~/.local/bin/claude"   # 선택. resume에 쓸 실행 파일
```

- `remote_actions`: `kill`, `resume` 가운데 하나나 둘 다입니다. 그 밖의 값이나 겹침은
  설정 오류라 에이전트가 시작하지 않습니다.
- `claude_path`: 적으면 그 파일이 존재하고 실행 가능해야 에이전트가 시작합니다. 적지
  않으면 에이전트가 `PATH`의 `claude`, 그래도 없으면 `~/.local/bin/claude`를 찾습니다.
- 설정을 바꾼 뒤에는 에이전트를 다시 띄웁니다. 능력은 에이전트가 **시작할 때 한 번**
  정해서 하트비트에 싣습니다. 원격 조작을 켜면 에이전트가 25초짜리 long-poll로 허브에
  묻기 시작합니다(기기 → 허브 한 방향입니다. 기기에 열린 포트는 없습니다).

**LaunchAgent의 PATH.** launchd는 `~/.local/bin`을 `PATH`에 넣지 않습니다
(`deploy/launchd/com.ccwatch.agent.plist`의 `PATH` 참조). 그래서 에이전트는 다음과 같이
찾습니다.

| 것 | 찾는 순서 | 요건 |
|---|---|---|
| `tmux` | `PATH` 위의 `tmux` | `tmux -V`가 3.3 이상. 버전을 읽을 수 없거나 더 오래되면 없는 것으로 봅니다 |
| `claude` | `claude_path` → `PATH`의 `claude` → `~/.local/bin/claude` | 실행 가능한 보통 파일 |

`tmux`이 쓸 수 없거나 `claude`를 못 찾으면 에이전트는 그대로 도지만 `resume`을 허브에
"할 수 없음"으로 알립니다(경고 로그 한 번). `kill`에는 둘 다 필요 없습니다. 세 기기의
실측(2026-12-05)은 `tmux 3.8`(`/opt/homebrew/bin`), `claude 2.1.329`
(`~/.local/bin/claude`)입니다.

**켜졌는지 확인**합니다. 허브가 기기의 능력을 돌려줍니다.

```sh
curl -s http://127.0.0.1:7878/api/v1/hosts | grep -o '"capabilities":{[^}]*}'
# → "capabilities":{"remote_actions":["kill","resume"],"tmux":true}
```

**쓰는 법.** 세션 상세 화면(목록에서 행을 누름)에만 단추가 있습니다. 살아 있는 세션에는
`kill`, 죽었거나 끝난 세션에는 `resume`이 보이고, 기기가 할 수 없는 단추는 보이지
않습니다. 단추를 누르면 같은 화면 안에 확인 패널이 열리고, **세션 id의 앞 8자를 직접
입력해야** 실행됩니다. 요청 뒤에는 목록의 상태 옆에 "조작 중"이 붙고, 상세 화면의
"원격 조작 이력"에 경과가 쌓입니다(대기 → 전달됨 → 성공·거절·실패·만료).

- 한 세션에는 한 번에 하나의 요청만 됩니다. 결과가 올 때까지 다음 요청은 거절됩니다.
- 허브 전체로 1분에 10건으로 제한됩니다.
- 요청은 60초 안에 기기가 가져가지 않으면 만료되고, 가져간 뒤 120초 안에 결과가 없으면
  실패로 적힙니다.
- 기기가 거절하면 그 이유(예: `pid not running`, `process start differs`, `session differs`)가
  이력에 영어로 남습니다. 기기는 허브가 털려도 자기 규칙을 지킵니다. kill은 지금 스캔한
  `claude` 프로세스이면서 같은 사용자·같은 pid와 시작 시각·같은 세션인 경우에만 실행합니다.

**resume으로 연 세션에 붙기.** 원격 resume은 사용자가 평소 쓰는 tmux과 분리된 전용
소켓 `ccwatch` 안에서 세션을 엽니다. 권한 모드는 항상 `default`입니다(원래 세션의
bypass 모드를 이어받지 않습니다). 상세 화면의 "tmux 붙기" 복사 단추가 만들어 주는
명령입니다.

```sh
ssh <기기> -t tmux -L ccwatch attach -t ccw-xxxxxxxx
```

이어 갈 transcript는 `CLAUDE_CONFIG_DIR`(에이전트의 환경에 있으면), 없으면
`~/.claude` 아래의 `projects/*/<세션 id>.jsonl`에서 찾습니다.

**끄기.** `remote_actions = []`로 되돌리고 에이전트를 다시 띄웁니다. 허브는 능력 목록에
없는 조작을 요청받지 않고(409 `not_allowed`), 에이전트는 묻지도 않습니다. 당장 막아야
한다면 에이전트를 멈추십시오. 기기가 `offline`이 되면 허브가 그 기기의 요청을 받지
않습니다(409 `host_offline`).

**`nonces.json`은 지우지 마십시오.** 에이전트는 실행한 원격 조작의 nonce를
`~/.local/state/ccwatch/nonces.json`에 적어, 에이전트를 다시 시작한 뒤에도 같은 요청을
두 번 실행하지 않습니다. 만료된 항목은 저절로 지워집니다.

**운영자 끝점에는 사용자별 인증이 없습니다.** `POST /api/v1/sessions/{id}/actions`는
기기 토큰 없이, tailnet 안이면 누구나 부를 수 있습니다(§6). 보호는 네 가지뿐입니다.
`X-Requested-With: ccwatch` 머리글, 세션 id 앞 8자 입력, 허브 전체 1분 10건, 그리고 기기
쪽 검증. **tailnet 밖으로는 절대 노출하지 마십시오.** 누가 요청했는지는 조작마다
`requested_by`(`ui@<피어 주소>`)로 이력에 남습니다.

거절·실패·만료된 원격 조작은 `action_failed` 알림(§3.6)으로도 나갑니다. 성공은 알리지
않습니다.

## 5. 확인

각 기기에서 먼저 `ccwatch agent --check`(M4)를 돌려 보십시오. 설정·토큰·허브 연결을 한
번에 확인하고 `OK …` 한 줄이나 실패한 단계를 알려 줍니다.

1. 허브: `curl -s http://127.0.0.1:7878/api/v1/hosts`에 기기가 `online`으로 나오는지 봅니다.
   첫 하트비트는 에이전트가 뜬 직후에 나갑니다.
2. 기기: 아무 Claude Code 세션에서 프롬프트를 하나 보낸 뒤 화면에 나타나는지 봅니다.
   에이전트는 1초마다 spool을 살핍니다.
3. 끊김 시험: 허브를 잠시 `systemctl stop ccwatch-hub`으로 멈추고 기기에서 세션을
   쓴 뒤 다시 시작합니다. 멈춘 동안의 이벤트가 빠짐없이 들어옵니다.
4. 죽음 판정: 아무 세션이나 `kill -9`로 끝냅니다. 하트비트(30초) 두 번 뒤, 그러니까 70초
   안에 화면에서 `죽음`으로 바뀝니다. 세션을 누르면 상세 화면에서 "확인함"을 누를 수 있고,
   요약 숫자에서 빠집니다.
5. 알림: §3.6의 `hub notify-test`로 받을 곳을 먼저 확인합니다. 알림을 켠 허브에서 기기의
   `ccwatch agent`를 멈추면 90초에서 100초 사이에 "기기 끊김" 알림이 옵니다.
6. 원격 조작(M3, §4.6): 원격 조작을 켠 기기의 살아 있는 세션 상세 화면에서 `kill`을
   요청합니다. "원격 조작 이력"이 대기 → 전달됨 → 성공으로 바뀌고 세션이 `죽음`으로
   바뀝니다. 죽은 세션에서 `resume`을 요청하면 이력에 붙기 명령이 나타나고, 그 명령으로
   붙으면 `default` 권한 모드의 `claude`가 떠 있어야 합니다.
7. Mattermost 슬래시 명령(M5, §3.7): Mattermost에서 `allowed_user_ids`에 적은 계정으로
   `/ccw ls`를 쳐서 표가 본인에게만 보이는지 봅니다. 목록에 없는 계정으로는 "이 명령을
   쓸 권한이 없습니다."가 나와야 합니다. 허브만 먼저 보려면 §3.7의 확인을 쓰십시오.
8. Mattermost 고정 상태 글(M5 2단계, §3.7): `[mattermost.status]`를 켠 뒤 채널에
   "📋 현재 세션" 글이 고정돼 있는지, 세션 상태가 바뀐 뒤 30초 안에 고쳐지는지,
   허브를 다시 시작해도 글이 하나인지 봅니다.
9. Mattermost 시각의 시간대(M5 4단계, §3.7): `/ccw show <id>`의 시작 시각과 고정 글의
   "갱신" 시각이 각각 명령을 친 사용자·`allowed_user_ids` 첫 사용자의 시간대(`KST`)로
   적히는지 봅니다.
10. 세션 맵(M6 1단계, §3.8): `GET /api/v1/map`의 세션 상태가 `GET /api/v1/sessions`와
    같은지, 세션 상태를 바꾼 뒤 `transitions` 표에 행이 늘었는지, `GET /api/v1/timeline`에
    방금 바뀐 구간이 보이는지 봅니다. 올린 직후의 과거 시점은 §3.8의 "기록 시작"을
    읽고 해석하십시오.
11. 구조 맵(M6 2단계, §3.8): 웹 UI의 "맵" 탭에서 기기마다 열이 하나씩 서고 승인 대기
    세션만 굵은 테두리인지 봅니다. 세션 상태를 바꾸면 1초 안에 그림이 바뀌어야 합니다.
    카드를 누르면 상세 화면으로 가야 합니다. "시점 선택"에서 10분 전을 고르면 주소가
    `#/map?at=…`로 바뀌고 그 시점의 그림이 나옵니다. "SVG 내려받기"로 받은 파일을
    브라우저로 열어 봅니다. 밝은 테마와 어두운 테마 둘 다 보십시오.
12. 타임라인(M6 3단계, §3.8): 웹 UI의 "타임라인" 탭에서 기간 단추(1시간·6시간·
    24시간·7일)를 누르면 주소의 `from`·`to`와 그림이 바뀌는지 봅니다. 기본 6시간
    그림에 끝난 지 오래된 세션의 줄이 없는지(§3.8의 줄 규칙), 마우스를 올리면 상태·
    시각·지속·도구가 보이는지, 줄을 누르면 상세 화면으로 가는지 봅니다. 목록에서
    기기를 골라 두고 타임라인으로 오면 같은 기기로 걸러지는지도 보십시오. 후속(제목·
    메시지 표시): 줄 이름이 세션 제목으로 읽히는지, 막대 위아래의 표시에 마우스를
    올리면 종류·시각·글이 보이는지(겹친 표시는 `메시지 N개`)도 보십시오.
13. Mattermost `/ccw map`(M6 4단계, §3.7): `/ccw map`을 쳐서 기기마다 한 줄과 웹 화면
    링크가 나오는지 봅니다. 링크를 누르면 tailnet 안의 기기에서 "맵"·"타임라인" 탭이
    열려야 합니다. 링크 줄 대신 "설정되지 않아" 글이 나오면 `[dist] public_url`을
    적거나 버튼을 켜십시오.
14. 라이브 흐름(M7 2단계, §3.10): 웹 UI의 "흐름" 탭에서 세션마다 한 줄에 상태 띠와
    표식이 보이는지 봅니다. 프롬프트를 보내면 ▼가 "지금" 끝에 찍히고 왼쪽으로 흘러야
    합니다. 창 단추(2분·10분·30분)와 기기·프로젝트를 바꾸면 주소(`#/flow?win=…`)와
    그림이 따라가야 합니다. "일시정지" 동안에 프롬프트를 보내면 그림은 멈춰 있고,
    풀면 받아 둔 표식이 한 번에 보여야 합니다. 표식에 마우스를 올리면 시각·종류·
    글이 보이는지, 줄 이름을 누르면 상세 화면으로 가는지도 보십시오.
15. 다시보기(M7 3단계, §3.11): 흐름 탭에서 "다시보기"를 누르면 지난 1시간이 60배로
    재생되는지 봅니다. 진행 막대를 끌면 그 시각의 그림으로 바뀌고(끄는 동안 멈추고
    놓으면 다시 재생), 끝에 닿으면 멈추는지, 배속 단추와 기간 단추가 주소(`from`·`to`)와
    그림을 따라가는지 보십시오. 다시보기 동안 프롬프트를 보내도 그림이 바뀌지 않다가
    "지금으로"를 누르면 라이브 흐름으로 돌아와야 합니다. 24시간을 넘는 기간을 주소로
    열면 허브의 거절 이유가 안내 줄에 보여야 합니다.
16. 대화 흐름(M7 4단계, §3.12): 살아 있는 세션의 상세 화면에서 "대화 흐름"에 사용자 ↔ 세션
    화살표와 도구 묶음 한 줄이 보이는지 봅니다. 도구 묶음을 누르면 호출마다 시각과 이름이
    펼쳐져야 합니다. 프롬프트를 보내면 새 사용자 메시지가 아래에 붙고(다른 세션의 활동은
    붙지 않습니다) 맨 아래에 있었으면 따라 내려가야 합니다. "이전 더 보기"로 앞 하루를
    읽고, "mermaid 내려받기"로 받은 파일을 mermaid로 열어 봅니다. 끝난 세션에서는 첫 그림이
    위에서 시작하는지도 보십시오.
17. 토큰 사용량(M8 1단계, §3.13): 아무 세션에서 프롬프트를 두세 번 보낸 뒤 1분 안에(응답이
    끝났다면 거의 바로) `GET /api/v1/usage`의 합계가 그 세션 묶음만큼 늘어나는지 봅니다.
    기기에서 `ccwatch usage backfill --dry-run`의 합계가 비슷한 크기인지도 보십시오.
    어느 출력(에이전트 로그, backfill의 출력, hub의 응답)에도 기록 파일 경로나 대화
    글이 없어야 합니다. 경로가 들어 있는 파일은 기기의
    `~/.local/state/ccwatch/usage/` 아래뿐입니다.
18. 토큰 사용량 화면(M8 2단계, §3.14): 웹 UI의 "사용량" 탭(`#/usage`)에서 오늘(1시간
    막대)·7일·30일(날짜 막대)과 묶기(제공자·모델·기기·날짜·세션 상위 20개), 제공자·기기
    걸러내기, "캐시 읽기 숨기기", SVG 내려받기가 모두 주소와 그림·표에 맞게 바뀌는지 봅니다.
    목록의 "토큰" 열(마우스 올리면 네 부분·사고·모델별 줄)과 세션 상세의 "사용량" 섹션
    (제공자·모델별 표와 세션 그림)에 `<synthetic>`이 나타나지 않는지도 보십시오.
    `hub.toml`에 `[[usage.providers]]`(§3.3)를 넣어 허브를 다시 시작하면 모델의 제공자가
    그 규칙대로 바뀌는지 확인하십시오.
19. 세션 사이 메시지 경로(M9 1단계, §3.15): 허브 DB를 백업하고 올린 뒤 로그에 초기 채우기
    건수(`backfilled cross-session message links`)가 찍히는지, `GET /api/v1/links`에 기존·신규
    교차 세션 메시지가 최신순으로 나오고 메시지 본문이 없는지, 7일 초과 요청이 `400
    range_too_long`인지, `GET /api/v1/activity`와 SSE `activity`에 받는 세션의 `session_message`가
    기존 `user` 항목과 함께 나오는지 확인하십시오.
20. 하위 실행의 부모 찾기(M9 2단계, §3.16): 허브와 **모든 기기의** 실행 파일을 올린 뒤(기기는
    설치 스크립트에 `--no-hooks`), 아무 Claude Code 세션의 Bash 도구에서 `claude -p "1 더하기
    1은?"`을 실행해 보십시오. `GET /api/v1/sessions`에서 그 하위 실행의 `kind`가 `headless`,
    `parent_session_id`가 명령을 실행한 세션의 id이고, 그 세션의 `children`이
    `{"total":N,"live":M}` 꼴인지 봅니다. `/ccw ls`에서 하위 실행에 자기 줄이 없고 띄운
    세션의 상태 칸에 ` +N`이 붙는지도 보십시오. `[notify] headless`를 켜지 않은 허브에서는
    하위 실행이 끝나거나 죽어도 알림이 오지 않고 대화형 세션의 알림은 그대로 와야
    합니다.
21. 하위 실행 화면 접기(M9 3단계 A, §3.16): 웹 UI 목록(`#/`)에서 하위 실행이 부모 아래
    `"하위 실행 N개 · M개 작업 중"`으로, 부모 없는 임시 실행이 맨 아래 `"백그라운드 실행
    N개"`로 접히고 클릭·Enter로 펼친 상태가 실시간 갱신 뒤에도 유지되는지 봅니다.
    "임시 실행 모두 보기"(`?headless=all`)를 켜면 목록·맵·타임라인·흐름이 모두 평평하게
    바뀌고 `/api/v1/map.svg`·`/api/v1/timeline.svg`에서도 `+N` 배지·갈래·백그라운드 묶음이
    `headless=all`로 풀리는지 확인하십시오. 자식 세션 상세의 `"상위 세션"` 링크와 부모
    세션 상세의 `"하위 실행"` 목록도 눌러 이동해 보십시오.
22. 화면의 메시지 경로(M9 3단계 B, §3.16): 두 Claude Code 세션을 열고 한쪽에서
    `SendMessage`로 다른 쪽에 메시지를 보내 보십시오. "흐름" 탭에 보낸 줄에서 받은 줄로
    화살표가 생기고 잠깐 강조되는지, "맵" 탭의 카드 사이에 선이 생기고 "메시지 경로"
    체크박스를 끄면 주소가 `#/map?links=0`으로 바뀌며 선이 사라지는지 봅니다. 받은
    세션 상세의 "대화 흐름"에 "다른 세션"에서 세션으로 오는 화살표가, 보낸 세션 상세에는
    세션에서 "다른 세션"으로 가는 화살표가 있는지, 화살표의 글을 누르면 상대 세션으로
    가는지도 보십시오. 어느 화면에도 메시지 본문이 보이지 않아야 합니다.

## 6. 보안 (M1·M2)

- **읽기 엔드포인트에 인증이 없습니다.** `/`, `/api/v1/hosts`, `/api/v1/sessions`,
  `/api/v1/stream`은 토큰 없이 누구나 읽습니다. 세션 이름과 마지막 프롬프트 앞부분이
  들어 있습니다. 그래서 허브는 `127.0.0.1`에만 묶이고 tailnet에만 공개됩니다.
  tailnet 밖으로는 절대 노출하지 마십시오. (인증 추가는 뒷단계 과제입니다.)
- **M2의 읽기 엔드포인트도 같습니다.** 세션 상세(`/api/v1/sessions/{id}`, 그 아래
  `/events`)와 알림 기록(`/api/v1/notifications`)에도 인증이 없습니다. 상세의 타임라인에는
  프롬프트 앞부분이 들어 있습니다.
- **M6의 세션 맵(`/api/v1/map`, `/api/v1/map.svg`, `/api/v1/timeline`,
  `/api/v1/timeline.svg`)도 같습니다(§3.8).** 인증이 없고 응답에 세션 이름·작업
  디렉터리·기기 이름이 들어 있습니다. 토큰은 내보내지 않습니다. 타임라인은 7일까지만
  볼 수 있고 읽기에는 10초의 상한이 있습니다.
  - **타임라인(`/api/v1/timeline`, `/api/v1/timeline.svg`)에는 프롬프트 앞부분도
    들어 있습니다(2026-12-11, "M6 후속" 제목·메시지 표시).** 이름 없는 세션의 제목은
    마지막 프롬프트의 첫 줄이고, 메시지 표시의 글은 창 안 사용자 메시지의
    `prompt_excerpt`(수집 때 이미 가림 처리된 앞 200글자)와 알림의 제목·내용입니다.
    `/api/v1/sessions`·세부 화면의 이벤트에 이미 나가는 글과 같지만 한 응답에 여러
    세션분이 함께 나갑니다. 구조 맵(`/api/v1/map`, `/api/v1/map.svg`)은 프롬프트를
    내보내지 않습니다. `capture_prompts = false`인 기기는 글이 없고 표시만 있습니다.
  - **활동 데이터(`/api/v1/activity`)와 SSE `activity` 이벤트에도 같은 글이
    들어 있습니다(M7 1단계, §3.9).** 프롬프트 앞부분과 알림·오류의 글이 24시간
    안의 여러 세션분씩 한 응답에 나가고, SSE로는 항목이 생길 때마다 실시간으로
    나갑니다. 글은 에이전트가 가림 처리한 것뿐이고 허브는 다시 가리지 않습니다.
  - `/api/v1/map.svg`·`/api/v1/timeline.svg`·`/api/v1/usage.svg`는 사용자·모델 이름이
    들어간 SVG입니다(`usage.svg`에는 프롬프트가 없고 모델·기기·제공자 이름과 숫자만
    들어 있습니다). 글은 모두 XML
    이스케이프되어 있고(렌더러 시험이 지킵니다) 스크립트·외부 참조가 없습니다. 문서로
    직접 열 수 있어 `/icon.svg`과 같은 CSP 머리글을 싣습니다. 웹 UI가 이 그림을 문서
    안에 넣을 때는 `fetch`로 받아 XML로 읽은 노드를 옮기며, 그 자리에서 `on*` 속성과
    스크립트·`foreignObject`를 한 번 더 걸러 냅니다. 웹 UI의 CSP는 넓어지지
    않았습니다.
  - 내려받은 SVG 파일에는 세션 이름과 작업 디렉터리가, 타임라인에는 프롬프트 앞부분까지
    들어 있으니 공유할 때 조심하십시오.
- 쓰기 엔드포인트(`/api/v1/ingest`, `/api/v1/heartbeat`)은 기기 토큰이 필요합니다.
  모르는 토큰은 401, 토큰의 기기 이름과 다른 `host`는 403입니다.
- **"확인함"(`POST /api/v1/sessions/{id}/ack`)은 기기 토큰 없이 쓰는 쓰기
  엔드포인트입니다.** 화면의 "확인함" 단추가 부릅니다. 읽기 엔드포인트와 같은 이유로
  tailnet 안에서만 닿을 수 있으니, tailnet 밖에서 이 경로를 받아 주면 안 됩니다.
  - 다른 사이트의 폼으로는 못 부르게 `X-Requested-With: ccwatch` 머리글을 요구합니다.
    브라우저는 다른 사이트의 폼에서 이런 머리글을 보내지 못합니다. 머리글이 없으면
    **403**입니다.
  - 할 수 있는 일은 죽었거나 오류난 세션에 "확인했다"는 표시를 하는 것뿐입니다. 살아
    있는 세션은 409, 없는 세션은 404입니다. 본문은 보지 않고 1 KiB까지만 받습니다.
- **원격 조작 요청(`POST /api/v1/sessions/{id}/actions`)도 기기 토큰 없이 쓰는 끝점이며
  사용자별 인증이 없습니다(§4.6).** tailnet 안이면 누구나 세션을 끝내거나 다시 열 수
  있습니다. tailnet 안에서만 닿을 수 있게 하고, tailnet 멤버십을 좁게 유지하십시오.
  - `X-Requested-With: ccwatch` 머리글이 없으면 **403**입니다.
  - 본문의 `confirm`이 세션 id의 앞 8자와 글자 하나까지 같지 않으면 **400**입니다.
  - 허브 전체로 1분에 10건을 넘기면 **429**입니다.
  - 기기가 `offline`이거나, 기기가 그 조작을 허락하지 않았거나, 세션 상태가 맞지
    않거나, 진행 중인 요청이 있으면 **409**입니다. 기기 쪽 검증은 에이전트가 따로 합니다.
  - 누가 요청했는지는 조작마다 `requested_by`(`ui@<피어 주소>`)로 기록에 남고 1년 보관됩니다.
- 기기 쪽 원격 조작 끝점(`GET /api/v1/actions/next`, `POST /api/v1/actions/{id}/result`)은
  ingest와 같은 기기 토큰이 필요합니다. 조작의 nonce는 기기에 건넬 때 한 번만 나가며,
  운영자 쪽 응답·화면·알림에는 없습니다.
- 토큰 파일(`~/.config/ccwatch/token`)을 git이나 Syncthing 대상에 두지 마십시오.
  알림의 webhook 주소와 ntfy 토큰(§3.6), Mattermost 슬래시 명령 토큰과 고정 상태 글의
  봇 토큰(§3.7)도 마찬가지입니다.
- **Mattermost 슬래시 명령(`POST /api/v1/mattermost/command`)은 토큰과 사용자 id로
  막습니다(M5, §3.7).** 이 끝점은 `X-Requested-With` 머리글을 요구하지 않습니다. 요청은
  브라우저가 아니라 Mattermost 서버가 보내기 때문입니다. 토큰이 틀리면 **401**이고,
  토큰은 맞지만 `allowed_user_ids`에 없는 사용자면 권한 없음 글입니다. 끝점을 통해
  할 수 있는 일은 웹 화면에서 tailnet 안의 누구나 할 수 있는 일과 같습니다(§4.6).
  `[mattermost]` 표가 없으면 끝점은 404입니다.
- **M5 2단계의 고정 상태 글은 허브가 Mattermost로 보내는 요청입니다(§3.7).** 봇 개인
  액세스 토큰을 `Authorization: Bearer`로 싣고 `api_url`로만 보내며 리다이렉트는
  따라가지 않습니다. 봇 토큰은 로그·오류 메시지에 적히지 않습니다. 대신 **글 자체에
  슬래시 명령과 같은 표**(세션 상태·기기·프로젝트·프롬프트 앞 30글자)가 들어가므로,
  그 채널을 읽을 수 있는 사람은 누구나 세션 프롬프트 앞부분을 봅니다. 고정 글을 올릴
  채널의 멤버십은 알림 채널과 같은 기준으로 좁게 두십시오. M5 3단계의 대화상자·채널 글과
  M5 4단계의 사용자 시간대 조회(`GET /api/v4/users/{id}`)도 같은 방식으로 봇 토큰을
  씁니다. 시간대를 묻는 사용자는 `allowed_user_ids`에 든 id뿐입니다.
- **M4의 `/install.sh`와 `/dist/<이름>`에도 인증이 없습니다.** 첫 설치의 한 줄은 토큰이
  없는 상태에서 시작해야 하기 때문입니다. 내보내는 것은 공개용 실행 파일과 그
  체크섬뿐이고 비밀은 없습니다. `/dist/<이름>`은 `SHA256SUMS`과
  `ccwatch-(x86_64|aarch64)-(apple-darwin|unknown-linux-musl)` 꼴의 네 이름만 글자
  하나까지 받고, 그 밖의 이름은 무엇이든 404입니다(`..%2F` 같은 순회 시도 포함).
  디렉터리 밖의 파일은 읽히지 않습니다. `/manifest.webmanifest`와 `/icon.svg`도
  인증 없이 내보냅니다. 화면과 같은 이유로 허브는 tailnet 안에서만 공개해야 합니다.
- 기기 토큰은 기기 안에서 만드는 쪽을 권합니다(`ccwatch token init`, 위 "새 기기
  추가"). 그러면 토큰 자체는 기기를 떠나지 않고 허브에는 해시만 남습니다.
  `hub gen-token`처럼 운영자가 만들어 보내는 방법도 여전히 쓸 수 있습니다.
- 프롬프트 앞부분은 hook이 비밀값을 가린 뒤 씁니다. 그래도 화면은 신뢰하는 사람에게만
  공유하십시오. 민감한 프로젝트는 기기 설정의 `redact_paths`로 수집을 끌 수 있습니다.

## 7. 운영

### 7.1 흔한 오류

에이전트 로그(`~/.local/state/ccwatch/agent.log`)에 남는 말입니다.

| 로그 | 뜻 | 할 일 |
|---|---|---|
| `refusing to start: the token file … has mode 0644` | 토큰 파일 권한이 `0600`이 아닙니다 | `chmod 600 ~/.config/ccwatch/token` |
| `[agent] hub_url is missing` | 설정에 `[agent] hub_url`이 없습니다 | config.toml에 추가 |
| `the hub answered 401` | 허브가 이 토큰을 모릅니다 | `gen-token` 블록이 hub.toml에 있는지, 토큰 파일이 그 토큰인지 확인 |
| `the hub answered 403` | 기기 이름이 토큰의 것과 다릅니다 | 기기 `host`와 허브 `[[hosts]] name`을 맞춥니다 |
| `the request did not complete` | 허브에 닿지 않습니다 | `hub_url`, Tailscale 연결, `tailscale serve status` 확인 |

같은 경고는 한 번만 로그에 남습니다. 상황이 풀린 뒤 다시 생기면 다시 남습니다.

기기에서 뭐가 잘못됐는지 한눈에 보려면 `ccwatch agent --check`를 실행합니다(M4). 설정
읽기, 토큰 파일 권한, 허브 연결(`/healthz`), 하트비트 하나를 차례로 확인하고 결과를 한
줄로 출력합니다. 통과하면 `OK host=… hub=… remote_actions=[…] tmux=…`(exit 0),
실패하면 `FAIL <단계>: …`(exit 1)입니다. 401은 "hash not in hub.toml yet", 즉 허브가
아직 이 기기의 해시를 모른다는 뜻입니다(위 "새 기기 추가").

### 7.2 보관 기간

| 것 | 기간 | 둘 |
|---|---|---|
| 허브의 이벤트 | 30일 | 하루 한 번 삭제 |
| 허브의 끝난·죽은 세션 | 90일 | 하루 한 번 삭제. 이벤트가 사라진 세션은 마지막 프롬프트 앞부분도 비웁니다 |
| 허브의 알림 기록 | 90일 | 하루 한 번 삭제(§3.6) |
| 허브의 원격 조작 기록 | 1년 | 하루 한 번 삭제(감사 기록). 세션 행이 먼저 지워져도 조작 기록은 남습니다 |
| 허브의 상태 전이 (M6) | 30일 | 하루 한 번 삭제. 세션·기기마다 **가장 최근 행 하나**는 남겨서 오래 한 상태가 시점의 구조에서 빠지지 않게 합니다. 세션 행이 지워지면 그 세션의 전이도 함께 지웁니다 |
| 허브의 토큰 사용량 누계 (M8) | 400일 | 하루 한 번 삭제(§3.13). 기준은 허브가 행을 **받은 시각**이라 채우기로 넣은 과거 묶음도 400일은 남습니다 |
| 기기의 spool | 7일 (`spool_keep_days`) | **확인된 파일만** 지웁니다. 커서의 파일은 안 지웁니다 |
| 기기의 사용량 경로·상태 (`usage/`, M8) | 끝난 뒤 7일, SessionEnd가 없으면 30일 | 한 시간마다 삭제. 기록 파일 자체는 건드리지 않습니다. 지워도 기록 파일이 있으면 다시 셉니다 |

허브가 오래 죽어 있으면 그동안 spool은 지워지지 않습니다. 확인받지 못한 데이터는
보관 기간과 상관없이 남습니다.

### 7.3 백업

허브는 데이터베이스 파일 하나입니다. 실행 중에도 SQLite의 온라인 백업으로 복사본을
만들 수 있습니다.

```sh
sudo -u ccwatch sqlite3 /var/lib/ccwatch/hub.db ".backup '/var/lib/ccwatch/hub-$(date +%F).db'"
```

`sqlite3` CLI가 없다면 `systemctl stop ccwatch-hub` 뒤 `hub.db`를 복사하고 다시
시작합니다(그 사이의 이벤트는 기기 spool에 남아 있다가 다시 전달됩니다).

> **스키마 마이그레이션이 있는 올리기 전에는 반드시 백업하십시오.** 허브는 시작할 때
> 번호가 붙은 마이그레이션을 차례로 적용합니다(`applied a database migration` 로그).
> 지금까지 M2·M3·M4·M5 2단계·M6 1단계·M8 1단계에 마이그레이션이 있습니다. 하나의 마이그레이션은
> 한 트랜잭션 안에서 돌므로 절반만 적용되지는 않습니다. 다만 적용된 뒤 옛 실행 파일로
> 돌아가면 허브는 돌지만 그동안 상태 전이는 기록되지 않고(그리고 옛 허브는 사용량
> 행을 받는 끝점이 없어 기기의 수집기가 10분간 보내기를 쉰 뒤 다시 시도합니다), 다시
> 올려도 그 사이가 채워지지 않습니다. M6 1단계(6번)는 `transitions` 표를 만들고 현재
> 세션·기기 상태로 채웁니다(§3.8). M8 1단계(7번)는 빈 `usage` 표를 하나 더 만들 뿐입니다
> (§3.13). 백업본은 적용 **전**의 모습이므로 문제가 생기면 그것으로 되돌립니다.

### 7.4 기기의 state 디렉터리를 지우면 안 되는 이유

`~/.local/state/ccwatch/seq`가 이벤트 일련 번호를 세고, 허브는 `(기기, seq)`로 중복을
버립니다. state 디렉터리를 지우면 seq가 1부터 다시 시작하고, 허브는 새 이벤트를
"이미 받은 것"으로 보고 버립니다. 지워야 한다면 허브의 그 기기 행(`hosts`, `sessions`,
`events`)도 함께 지우십시오.

## 8. 제거

기기:

```sh
launchctl bootout gui/$(id -u)/com.ccwatch.agent
rm ~/Library/LaunchAgents/com.ccwatch.agent.plist
ccwatch uninstall-hooks
rm ~/.local/bin/ccwatch
rm -f ~/.local/bin/ccwatch.prev
```

Linux(WSL2):

```sh
systemctl --user disable --now ccwatch-agent
rm ~/.config/systemd/user/ccwatch-agent.service
systemctl --user daemon-reload
ccwatch uninstall-hooks
rm -f ~/.local/bin/ccwatch ~/.local/bin/ccwatch.prev
```

허브:

```sh
sudo systemctl disable --now ccwatch-hub
sudo rm /etc/systemd/system/ccwatch-hub.service
sudo systemctl daemon-reload
tailscale serve reset
```

## 9. WSL2·Linux 기기

보통은 위 "새 기기 추가 (설치 스크립트)"의 한 줄로 끝납니다. 설치 스크립트의 7단계가
[`deploy/systemd/ccwatch-agent.service`](../deploy/systemd/ccwatch-agent.service)를
`~/.config/systemd/user/`에 넣고 등록합니다. 이 절은 그 뒤에 알아둘 것과 손으로 하는
예비 절차입니다.

> **검증 상태(2026-12-06):** Linux용 실행 파일과 이 서비스는 아직 실제 기기(WSL2)에서
> 실행하지 못했습니다. Linux 전용 코드(프로세스 조회, uid)는 M4 전에 arm64 Ubuntu 허브
> VM에서 빌드와 시험이 통과했습니다. M4에서 더한 것(WSL 판정, `(deleted)`가 붙은 실행
> 파일 경로)은 macOS에서 순수 함수 시험만 했습니다. 에이전트로서의 Linux도 아직 한 번도
> 돌리지 않았습니다. 처음 붙일 때는 아래 순서대로 확인하세요.

### 9.1 WSL2에 필요한 것

- **Tailscale은 Windows 쪽에서** 돌아야 합니다. WSL2는 Windows 호스트를 거쳐 tailnet에
  닿습니다. 설치 1단계에서 허브에 닿지 않으면 Windows에서 Tailscale이 켜져 있는지
  먼저 보십시오.
- **자동 시작에는 systemd가 필요합니다.** 배포본과 버전에 따라 기본으로 켜져 있지
  않습니다. `ps -p 1 -o comm=`이 `systemd`이면 켜져 있습니다. 아니면 `/etc/wsl.conf`에
  넣고 Windows에서 `wsl --shutdown`을 실행한 뒤 배포판을 다시 엽니다.

  ```ini
  [boot]
  systemd=true
  ```

  systemd 없이 설치 스크립트를 돌리면 서비스 등록 없이 경고와 함께 끝납니다(exit 0).
  두 가지 방법(systemd 켜기, `ccwatch agent` 직접 띄우기)을 알려 줄 뿐, 다른 감독
  프로그램을 지어내지 않습니다.
- **linger**: 마지막 셸이 닫히면 user 서비스가 멈춥니다. 오래 돌리려면 한 번만
  실행합니다(설치 7단계가 꺼져 있으면 알려 줍니다).

  ```sh
  sudo loginctl enable-linger $USER
  ```
- `curl`이 없는 최소 배포판에서는 먼저 `sudo apt install -y curl`을 하십시오. 설치
  한 줄이 `curl`로 시작합니다.

### 9.2 Linux에서 달라지는 것

- 하트비트의 `os`는 WSL2에서 `linux-wsl`, 그 밖의 Linux에서 `linux`입니다. macOS는
  `macos`입니다.
- Claude Code의 네이티브 설치 경로(`~/.local/share/claude/versions/<버전>`)를
  알아봅니다. 올라오면서 옛 버전 파일이 지워진 경우(`/proc/<pid>/exe`에 `(deleted)`가
  붙은 경로)도 같은 Claude Code 프로세스로 봅니다.
- 세션 레지스트리(`~/.claude/sessions/<pid>.json`)와 원격 resume은 macOS와 같은
  코드를 씁니다. `tmux`(3.3 이상)가 없으면 원격 resume만 기기 능력에서 빠지고 허브에
  "할 수 없음"으로 알립니다(`sudo apt install -y tmux`).
- 서비스의 `PATH`는 `%h/.local/bin:/usr/local/bin:/usr/bin:/bin`입니다. user 서비스는
  셸의 `PATH`를 물려받지 못하기 때문입니다.

### 9.3 예비 절차 (수동)

```sh
mkdir -p ~/.config/systemd/user
install -m 0644 deploy/systemd/ccwatch-agent.service ~/.config/systemd/user/
systemctl --user daemon-reload
systemctl --user enable --now ccwatch-agent
journalctl --user -u ccwatch-agent -f
```

- `Restart=on-failure`, `RestartSec=10`: 0이 아닌 코드로 끝나면 10초 뒤 다시 띄웁니다.
- `TimeoutStopSec=75`: SIGTERM 뒤에 에이전트가 진행 중인 요청(최대 30초)과 받아 둔
  원격 조작(최대 30초)을 끝낼 시간입니다.
- `WantedBy=default.target`: 사용자 세션이 시작될 때 띄웁니다. linger를 켜면 세션이
  없어도 계속 돕니다.

## 10. 릴리스와 공개 저장소 동기화 (관리자)

### 10.1 공개 저장소 동기화 (`scripts/sync-public.sh`)

비공개 작업 저장소의 변경 사항을 기존 공개 저장소 클론(`main` 브랜치, 깨끗한 작업 트리)에
반영할 때 사용합니다. 임시 디렉터리에 `scripts/export-public.sh --no-git`으로 내보내고
`scripts/check-public.sh` 검사를 통과한 뒤에만 클론에 미러링(`.git` 유지, 제외·삭제된
파일 정리)하고 로컬 커밋을 만듭니다. 변경이 없으면 커밋하지 않고 종료하며, `push`는
자동으로 실행하지 않습니다.

```sh
bash scripts/sync-public.sh ../ccwatch-public
# 필요하면 커밋 메시지·작성자 지정:
CCWATCH_PUBLIC_AUTHOR="ccwatch maintainers <noreply@example.com>" \
  bash scripts/sync-public.sh -m "Sync release v0.1.0" ../ccwatch-public

# 변경 내용을 검토한 뒤 직접 push:
git -C ../ccwatch-public log -1 --stat
git -C ../ccwatch-public push origin main
```

### 10.2 릴리스 절차 (GitHub Actions)

태그 `v*`를 공개 저장소에 올리면 `.github/workflows/release.yml`이 자동으로 세 대상
(`aarch64-apple-darwin`, `x86_64-unknown-linux-musl`, `aarch64-unknown-linux-musl`)을
빌드해 `SHA256SUMS`와 함께 GitHub Release에 게시합니다.

1. `Cargo.toml`의 `[workspace.package] version`을 올리고 `cargo check`로 `Cargo.lock`을
   갱신한 뒤 `CHANGELOG.md`를 정리합니다.
2. 전체 관문을 확인합니다:
   ```sh
   cargo fmt --all -- --check
   cargo clippy --workspace --all-targets -- -D warnings
   cargo test --workspace
   node crates/ccwatch-hub/tests/ui/harness.js crates/ccwatch-hub/src/ui/index.html
   bash scripts/tests/check-public.sh
   ```
3. 비공개 저장소에 커밋하고 `scripts/sync-public.sh`로 공개 클론에 동기화한 뒤
   `main`을 push하여 CI(`.github/workflows/ci.yml`) 통과를 확인합니다.
4. 공개 저장소 클론에서 `Cargo.toml` 버전과 정확히 일치하는 태그를 만들고 push합니다:
   ```sh
   git -C ../ccwatch-public tag v0.1.0
   git -C ../ccwatch-public push origin v0.1.0
   ```
5. `release.yml`이 태그와 워크스페이스 버전 일치 여부(`v0.1.0` ↔ `0.1.0`)와 유출 검사를
   확인하고, `CCWATCH_BUILD_COMMIT`을 주입해 실행 파일과 `SHA256SUMS`를 GitHub Release에
   올립니다. (선택: 향후 `cosign`·`minisign`으로 `SHA256SUMS` 서명을 추가할 수 있습니다.)

## 부록: 홈이 외장 볼륨인 Mac

홈 디렉터리가 소유권이 꺼진 외장 볼륨에 있으면 launchd가 `~/Library/LaunchAgents`의 plist를
`Bootstrap failed: 5: Input/output error`로 거부합니다. 설치 스크립트는 7단계에서 이 경우를 알아서 처리합니다(`df -P ~`로 볼륨을 봅니다).
plist와 로그를 `/Users/Shared/ccwatch/`에 두고, 재부팅 뒤 자동 시작에 쓰는 `sudo install …`
줄만 출력합니다. 스크립트는 `sudo`를 쓰지 않습니다. 손으로 할 때는 다음과 같이 합니다.

1. plist와 로그를 내장 디스크에 둡니다: `/Users/Shared/ccwatch/com.ccwatch.agent.plist`,
   `StandardErrorPath`는 `/Users/Shared/ccwatch/agent.log`.
2. 당장 띄우기: `launchctl bootstrap gui/$(id -u) /Users/Shared/ccwatch/com.ccwatch.agent.plist`
3. 재부팅 뒤 자동 시작(관리자 비밀번호 필요):
   `sudo install -m 644 -o root -g wheel /Users/Shared/ccwatch/com.ccwatch.agent.plist /Library/LaunchAgents/`

# ccwatch

여러 기기(macOS · Linux · WSL2)에서 도는 Claude Code 세션의 상태(작업 중 · 승인 대기 · 입력 대기 · 오류 · 종료 · 죽음)를 hook 기반으로 모아 한 화면에서 보는 관제 도구.

> 상태: M0·M1·M2·M3·M4·M5와 M6 1–4단계, M7 1–4단계, M8 1·2단계, M9 1·2·3단계 구현 — 설계는 [docs/design.md](docs/design.md), 설치는 [docs/deploy.md](docs/deploy.md), 보안 정책은 [SECURITY.md](SECURITY.md), 변경 이력은 [CHANGELOG.md](CHANGELOG.md)에 있습니다.
>
> | 단계 | 산출물 | 상태 |
> |---|---|---|
> | M0 | `ccwatch hook` · `ls` · `install-hooks` | 구현 |
> | M1 | `ccwatch agent` · `ccwatch hub` · 첫 화면 | 구현. 루프백 시험 통과; 실제 기기(Linux VM·Tailscale·launchd) 배포 절차는 [docs/deploy.md](docs/deploy.md) 참고 |
> | M2 | 하트비트 대조, "확인함", 세션 상세, 목록 필터, 알림 | 구현. 루프백 시험만 통과했고 실제 기기(ntfy·Mattermost)와 브라우저에서는 아직 검증하지 않았습니다 |
> | M3 | 원격 kill · resume, 조작 기록 | 구현. 실제 프로세스와 실제 tmux을 상대로 한 루프백 시험만 통과했습니다. 실제 기기의 launchd에서 resume된 `claude`가 로그인 상태로 뜨는지는 아직 보지 못했습니다 |
> | M4 | 설치 스크립트, 기기 토큰(`token init`), `agent --check`, WSL2 대응, 휴대폰 화면 | 구현. 설치 스크립트는 빌드 Mac에서 루프백 허브를 상대로 끝까지 돌려 봤습니다(서비스 등록 단계는 `--dry-run` 출력으로만). **WSL2·Linux 에이전트, launchd·systemd 등록, Linux 크로스 빌드(`scripts/build-dist.sh`)는 아직 실행하지 못했습니다.** 휴대폰 화면은 가짜 DOM 배치 모형으로만 확인했습니다 |
> | M5 | Mattermost 슬래시 명령 `/ccw`, 채널의 고정 상태 글, 글의 버튼·대화상자, 사용자 시간대 | 슬래시 명령은 운영 배포. Mattermost 앱에서 `/ccw ls` 동작 확인(2026-12-09). `show`·`kill`·`resume`은 자동 시험만 통과. 고정 상태 글(2단계), 버튼·대화상자(3단계), 사용자 시간대(4단계)는 루프백의 가짜 Mattermost를 상대로 한 자동 시험만 통과 |
> | M6 | 세션 맵: 상태 전이 기록, 지난 시점의 구조와 타임라인 JSON API (1단계), 구조 맵 SVG와 웹 UI "맵" 탭 (2단계), 타임라인 SVG와 웹 UI "타임라인" 탭 (3단계), Mattermost `/ccw map` (4단계) | 1–4단계 구현. 자동 시험만 통과. 실제 운영 허브의 DB를 올려 보지는 못했고 "맵"·"타임라인" 탭은 실제 브라우저에서, `/ccw map`은 실제 Mattermost 앱에서 보지 못했습니다. 1단계의 타임라인 줄 규칙은 운영에서 찾은 뒤(6시간에 232줄, 거의 끝난 세션) 3단계에서 고쳤지만 고친 뒤의 운영 데이터는 아직 보지 못했습니다 |
> | M7 | 활동 데이터(SSE `activity`, `GET /api/v1/activity`), 웹 UI "흐름" 탭과 다시보기(2·3단계), 세션 상세의 "대화 흐름"(4단계) | 1–4단계 구현. 자동 시험만 통과. 실제 브라우저의 흐름·대화 흐름 그림과 운영 허브의 데이터 양에서의 읽기 시간은 아직 보지 못했습니다 |
> | M8 | 토큰 사용량: 수집기·`usage` 표·`POST`/`GET /api/v1/usage`·`ccwatch usage backfill` (1단계), 제공자 분류(`[[usage.providers]]`)·`GET /api/v1/usage.svg`·목록 "토큰" 열·상세 "사용량"·웹 UI "사용량" 탭 `#/usage` (2단계) | 1·2단계 구현. 1단계는 자동 시험 통과(실제 기록 파일은 `backfill --dry-run`만 확인; 실제 hook 페이로드·보내기·운영 DB 올리기·Linux 미확인). 2단계는 자동 시험과 빌드 Mac 루프백의 실제 실행 파일·헤드리스 Chrome까지 확인(실제 브라우저 조작·360px 실제 화면·운영 데이터 규모 미확인). 3단계(Mattermost `/ccw usage`, 단가)는 구현하지 않았습니다 |
> | M9 | 세션 사이 메시지 경로: 머리글 해석·4단계 짝짓기·지연 보낸 쪽 격상·`session_links` 표(마이그레이션 8)·`GET /api/v1/links`·활동/SSE `session_message` (1단계). 하위 실행의 부모 찾기: hook 봉투 `parent_claude_pid`·`parent_proc_start` → `sessions.parent_session_id`(`lineage_kind = spawned`), 세션 JSON `kind`·`children`, `[notify] headless`(기본 꺼짐), Mattermost `/ccw ls`·`/ccw map`·고정 상태 글의 ` +N` 접기 (2단계). 화면 접기: 목록·흐름/다시보기·타임라인·구조 맵의 하위 실행 접기·백그라운드 묶음·`headless=all` 토글, 세션 상세의 상위 세션·하위 실행 목록과 `GET /api/v1/sessions?parent=` (3단계 A). 화면의 메시지 경로: 흐름 화살표와 "다른 세션" 띠, 구조 맵 카드 사이 선과 `links=0`, 세션 상세 "다른 세션" 세로줄·mermaid, 이벤트 목록의 받은·보낸 메시지 (3단계 B) | 1·2·3단계 구현. 자동 시험(Rust·node UI 하네스)만 통과(실제 운영 DB 올리기·실제 다중 기기 지연 도착·실제 브라우저 화면·운영 규모 조회 시간 미확인). 2·3단계는 마이그레이션이 없고 **3단계 A는 모든 기기의 실행 파일을 올려야** 부모가 이어집니다([docs/deploy.md §3.16](docs/deploy.md)). 3단계 B(화면의 메시지 경로)는 허브 실행 파일만 바꾸면 됩니다 |

**세션 맵(M6).** 허브가 세션 상태가 바뀐 순간과 기기의 접속·끊김을 `transitions`
표에 따로 적습니다(30일). `GET /api/v1/map?at=…`은 그 시점의 기기 → 프로젝트 → 세션
구조이고, `GET /api/v1/timeline?from=…&to=…`는 세션별 상태 구간입니다. `at`이 없거나 지금이면
`/api/v1/sessions`의 행과 같은 값을 냅니다. 1단계에는 DB 마이그레이션(6번)이 있어
**올리기 전에 허브 DB를 백업**해야 하고, 과거 이력은 올린 뒤부터 쌓입니다.

2단계에서는 그 구조를 그림으로 봅니다. 웹 UI 머리글 아래의 "맵" 탭(`#/map`)이 기기마다
열 하나, 프로젝트마다 상자, 세션마다 카드를 놓은 그림을 보여 주고 카드를 누르면 세션
상세로 갑니다. "지금"에서는 실시간으로 바뀌고 "시점 선택"에서 고른 때의 모습은
`#/map?at=…`으로 주소에 남습니다. 같은 그림을 `GET /api/v1/map.svg`로 받거나(밝은·어두운
테마를 따라감) "SVG 내려받기"로 파일로 내려받을 수 있습니다. 상태 색과 이름은 목록과
같습니다. 2단계에는 마이그레이션이 없습니다.

3단계에서는 시간에 따른 흐름을 그림으로 봅니다. "타임라인" 탭(`#/timeline?from=&to=`)이
세션마다 한 줄에 상태 구간을 놓습니다. 기간 빠른 선택(1시간·6시간·24시간·7일)과 직접
입력이 있고 기기·프로젝트는 목록 화면의 필터와 같은 값을 씁니다. 지금으로 끝나는 기간은
실시간으로 바뀌고 같은 그림을 `GET /api/v1/timeline.svg`로 받거나 내려받을 수 있습니다.
끝난 세션의 줄은 끝난 시각에서 멈춥니다(끝난 뒤의 막대와 창 내내 죽어 있던 세션은
기본에서 빼고, 죽은 줄만 `?all=1`로 되살립니다). 3단계에도 마이그레이션이 없습니다.
자세한 것은 [docs/deploy.md §3.8](docs/deploy.md)에 있습니다.

4단계에서는 같은 구조를 Mattermost에서 봅니다. `/ccw map`을 치면 기기마다 상태별 개수를
한 줄씩 답하고 웹 UI의 "맵"·"타임라인" 탭으로 건 링크를 답니다. 그림은 넣지 않습니다.
링크의 기본 주소는 `[mattermost.actions] hub_url`이고 그 표가 없으면 `[dist] public_url`이며,
둘 다 없으면 링크를 빼고 그 사실을 적습니다. 마이그레이션과 새 설정 키는 없습니다.

**라이브 흐름(M7 2·3·4단계).** 웹 UI의 "흐름" 탭(`#/flow?win=10m&host=…&project=…`)이 세션마다
가로 한 줄에 최근 2분·10분·30분의 일을 보여 주고, 시간은 오른쪽 "지금"에서 왼쪽으로
흐릅니다. 줄에 상태 띠, 띠 위아래의 표식(사용자 메시지 ▼, Claude 응답 완료 ●, 알림 ◆,
승인 요청 ◆, 오류 ✕), 띠 안의 도구 눈금과 서브에이전트 갈래가 있습니다. 열 때
`GET /api/v1/activity`로 채우고 그 뒤에는 SSE `activity`를 바로 그립니다. 맵·타임라인과
달리 허브가 그림을 만들지 않고 브라우저가 그립니다(그림의 논리는 순수 모형 `FlowModel`에
있고 node 하네스가 시험합니다). 같은 탭의 "다시보기" 단추나 주소의 `from`·`to`
(`#/flow?from=…&to=…`)는 지난 기간(최대 24시간)을 가상 시계로 1·10·60·600배 재생합니다.
범위 전체의 활동 데이터를 한 번 받아 순수 블록 `FlowReplay`(가상 시계·대본·재생기)로
다시 그리고, 진행 막대로 시각을 옮기며 "지금으로"로 라이브 흐름으로 돌아갑니다. 다시보기
동안에는 실시간 활동을 그림에 넣지 않습니다. 상태 띠는 응답에 있는 상태 변화만 그리므로
범위 안의 모든 전이를 보여 주지는 못합니다. 4단계는
세션 상세(`#/s/<id>`)의 "대화 흐름"입니다: 사용자 ↔ 세션 ↔ 서브에이전트를 화살표로 잇는
시퀀스 다이어그램을 브라우저가 그리며(순수 블록 `SeqModel`), 지금부터 24시간씩 읽어 최근
50번의 주고받기를 보여 주고 살아 있는 세션은 실시간으로 이어 붙입니다. 보이는 행은
`sequenceDiagram` 글(`.mmd`)로 내려받을 수 있습니다. 마이그레이션과 새 설정 키는 없습니다.
자세한 것은 [docs/deploy.md §3.10–§3.12](docs/deploy.md)에 있습니다.

**토큰 사용량(M8 1·2단계).** 기기 에이전트가 Claude Code 기록 파일의 토큰 수를 모델·1시간
묶음으로 더해 허브로 보내고(`POST /api/v1/usage`), 허브는 모델 이름 접두사로 제공자를
붙여(`hub.toml`의 `[[usage.providers]]`로 덮어쓰기 가능, `<synthetic>`은 읽기에서 제외)
JSON(`GET /api/v1/usage`)과 쌓은 막대 그림(`GET /api/v1/usage.svg`)으로 내보냅니다.
웹 UI에는 세션 목록의 "토큰" 열, 세션 상세의 "사용량"(제공자·모델별 표와 세션 시간별 그림),
새 탭 "사용량"(`#/usage` — 오늘·7일·30일·직접 입력, 제공자·모델·기기·날짜·세션 상위 20개
묶기, 제공자·기기 걸러내기, 캐시 읽기 숨기기, SVG 내려받기)이 있습니다. 자세한 것은
[docs/deploy.md §3.13–§3.14](docs/deploy.md)에 있습니다.

**세션 사이 메시지 경로(M9 3단계 B).** Claude 세션끼리 `SendMessage`로 주고받은 메시지를
"누가 누구에게 언제"로 보여 줍니다(본문은 보이지 않습니다). "흐름" 탭에서는 메시지가 도착한
시각에 보낸 줄에서 받은 줄로 화살표가 생기고 잠깐 강조되며, 보낸 세션이 화면에 없으면 맨 위
"다른 세션" 띠에서 출발합니다. "맵" 탭과 `/api/v1/map.svg`에서는 기준 시각 전 24시간의
메시지를 카드 사이 선(굵기 = 건수, 화살표 = 방향, 점선 = 보낸 세션을 모름)으로 그리고
"메시지 경로" 체크박스(`#/map?links=0`)로 끌 수 있습니다. 세션 상세의 "대화 흐름"에는
"다른 세션" 세로줄이 있어 받은 것은 거기서, 보낸 것은 거기로 화살표가 가고 상대 세션
제목을 누르면 그 세션으로 갑니다(mermaid 내려받기에도 듭니다). 상세의 이벤트 목록에서는
받은·보낸 메시지가 `← 보낸 세션`·`→ 받는 세션` 링크로 보입니다. 마이그레이션과 새 설정
키는 없습니다. 자세한 것은 [docs/deploy.md §3.16](docs/deploy.md)에 있습니다.

**원격 조작(M3).** 죽은 세션은 세션 상세 화면의 `resume` 단추로 다시 열고, 살아 있는 세션은 `kill` 단추로
끝냅니다. 단추를 누르면 같은 화면 안의 확인 패널이 열리고 세션 id의 앞 8자를 직접 입력해야 실행됩니다.
허브는 요청을 60초 동안 유효한 조작으로 적어 두고, 기기의 `ccwatch agent`가 long-poll로 가져가
검증한 뒤 실행합니다. 기기가 받아들이는 kill은 지금 스캔한 `claude` 프로세스이면서 같은
사용자·같은 pid와 시작 시각·같은 세션인 경우뿐이고, resume은 전용 tmux 소켓(`-L ccwatch`) 안에서
권한 모드 `default`로만 엽니다. 원격 조작은 **기본값으로 꺼져 있고** `config.toml`의
`[agent] remote_actions`로 켭니다([docs/deploy.md §4.6](docs/deploy.md)). 요청 끝점에는 사용자별
인증이 없으므로 허브는 tailnet 안에서만 공개해야 합니다.

**Mattermost 슬래시 명령(M5).** `hub.toml`에 `[mattermost]` 표를 두면 Mattermost 채팅에서
`/ccw ls`(세션 표), `/ccw show <id>`(상세), `/ccw map`(기기별 상태 개수와 웹 UI 맵·타임라인 링크),
`/ccw kill <id 앞 8자>`·`/ccw resume <id 앞 8자>`를
쓸 수 있습니다. 표가 없으면 끝점은 404입니다. 이 끝점은 명령 토큰과 `allowed_user_ids`에 적은
Mattermost 사용자 id로 막으며, 토큰은 `command_token_file`이 가리키는 파일(권한 `0600`·`0640`)에서만
읽습니다.

**Mattermost 고정 상태 글(M5 2단계).** 같은 표에 부분 표 `[mattermost.status]`를 두면, 봇 계정의
개인 액세스 토큰으로 채널에 "현재 세션" 글 하나를 올려 고정해 두고 상태가 바뀔 때마다(30초에
묶어서) 고칩니다. 표가 없으면 꺼져 있습니다. 봇 토큰은 `bot_token_file`이 가리키는 파일(같은
권한 규칙)에서만 읽고 로그에는 적지 않습니다. 글에 세션 표가 들어가므로 채널 멤버십은
알림 채널과 같은 기준으로 두어야 합니다. 설정과 Mattermost 쪽 준비는
[docs/deploy.md §3.7](docs/deploy.md)에 있습니다.

**Mattermost 버튼(M5 3단계).** 같은 표에 부분 표 `[mattermost.actions]`를 두면 `/ccw show <id>`의
응답과 webhook 알림(sink에 `mattermost_actions = true`)에 kill·resume 버튼이 붙습니다. 버튼을 누르면
대화상자가 열리고 세션 id 앞 8자를 적어야 요청이 나갑니다. 버튼에 적은 값은 허브의 서명 키
(`secret_file`, 32바이트 이상)로 서명되고 `expires`(기본 7일) 뒤 만료됩니다. 대화상자와 채널 알림에
봇 토큰을 쓰므로 `[mattermost.status]` 표가 있어야 합니다. 표가 없으면 버튼을 달지 않고 두 끝점은
404입니다. 허브가 `resume`을 받는 세션은 죽었거나 끝난 세션뿐이라, 살아 있는 세션(오류 포함)에는
`kill` 버튼만, 죽었거나 끝난 세션에는 `resume` 버튼만 붙습니다.

**Mattermost 시각의 시간대(M5 4단계).** `/ccw show`의 시작 시각과 고정 상태 글의 "갱신" 시각은 읽는
사람의 시간대(Mattermost 프로필의 IANA 이름, 예: `Asia/Seoul`)로 적습니다. `/ccw show`는 명령을 친
사용자, 고정 글은 `allowed_user_ids`의 첫 사용자의 시간대입니다. 프로필은 `[mattermost.status]`의 봇
토큰으로 읽고, 알 수 없으면 `[mattermost] timezone`(기본 `UTC`)으로 적습니다. 시간대 규칙은 허브 기기의
시스템 tzdb(`/usr/share/zoneinfo`)에서 읽습니다. 설정의 `utc_offset`은 없어졌습니다. 자세한 것은
[docs/deploy.md §3.7](docs/deploy.md)의 "시각의 시간대"에 있습니다.

```toml
[mattermost]
command_token_file = "/etc/ccwatch/mattermost-command-token"   # 슬래시 명령 토큰(비밀)
allowed_user_ids = ["user01example0000000000001"]               # 명령을 쓸 수 있는 Mattermost 사용자 id
timezone = "Asia/Seoul"                                          # 선택, 기본 "UTC". 사용자의 시간대를 알 수 없을 때 쓰는 시간대

[mattermost.status]                                             # 고정 상태 글. 없으면 꺼짐
api_url = "http://127.0.0.1:8065"                               # Mattermost 서버 주소
bot_token_file = "/etc/ccwatch/mattermost-bot-token"            # 봇 개인 액세스 토큰(비밀)
channel_id = "chan01example0000000000001"                       # 글을 올릴 채널의 id

[mattermost.actions]                                            # 글의 버튼. 없으면 꺼짐. status 표가 필요
hub_url = "http://100.64.0.10:7878"                             # Mattermost가 버튼·대화상자로 부르는 hub 주소
secret_file = "/etc/ccwatch/mattermost-action-secret"           # 버튼 서명 키(비밀, 32바이트 이상)
```

## 설치

기기 설치는 두 가지 길 가운데 하나를 씁니다(허브 준비는 [docs/deploy.md](docs/deploy.md)의 "새 기기 추가 (설치 스크립트)").

1. **허브에서 받기** (허브에 `[dist]`가 켜져 있을 때):

```sh
curl -fsSL http://100.64.0.10:7878/install.sh | sh -s -- --host linux-a
```

2. **GitHub에서 바로 받기** (허브 `[dist]` 없이 GitHub Releases에서 실행 파일을 받을 때):

```sh
curl -fsSL https://raw.githubusercontent.com/yarang/ccwatch/main/deploy/install.sh | sh -s -- --hub http://HUB:7878 --host NAME
```

특정 릴리스 태그나 포크 저장소를 지정하려면 `--release vX.Y.Z`(기본값 `latest`)와 `--repo OWNER/NAME`(기본값 `yarang/ccwatch`)을 덧붙입니다. 허브에서 내려받은 스크립트에서도 `--release`를 주면 GitHub Releases에서 실행 파일을 받습니다.

두 경로 모두 실행 파일과 `SHA256SUMS`를 내려받아 검사하고, 토큰을 **기기 안에서** 만들고, hook과 서비스를 등록합니다. 화면에 나오는 것은 허브에 보낼 해시 블록뿐이고 토큰 자체는 기기를 떠나지 않습니다. `sudo`는 쓰지 않습니다. 설치 뒤와 무엇이 잘못됐을 때는 `ccwatch agent --check`로 확인합니다. 자세한 것은 [docs/deploy.md](docs/deploy.md)를 보십시오.

## 하위 명령

| 명령 | 하는 일 |
|---|---|
| `ccwatch hook` | Claude Code가 부릅니다. stdin JSON을 spool에 한 줄로 씁니다. |
| `ccwatch ls` | spool을 접어 이 기기의 세션 상태를 표로 보여 줍니다. |
| `ccwatch install-hooks` / `uninstall-hooks` | `settings.json`에 ccwatch hook을 덧붙이고 뺍니다. |
| `ccwatch agent` | 상주합니다. spool을 허브로 옮기고 30초마다 하트비트를 보냅니다. |
| `ccwatch hub` | 여러 기기의 세션을 모아 화면으로 내보냅니다. |
| `ccwatch hub gen-token <기기 이름>` | 기기 토큰과 그 `[[hosts]]` 블록을 출력합니다. |
| `ccwatch hub notify-test --config <경로>` | 허브를 띄우지 않고 알림 받을 곳마다 시험 메시지를 한 건 보내고 결과를 한 줄씩 출력합니다. 주소와 토큰은 출력하지 않습니다. |
| `ccwatch token init` / `ccwatch token show-hash` | 기기 토큰 파일을 만들고(없을 때만, 권한 0600) 허브에 보낼 `[[hosts]]` 해시 블록만 출력합니다. 토큰 자체는 출력하지 않습니다. |
| `ccwatch agent --check` | 상주하지 않고 설정·토큰·허브 연결을 한 번 확인하고 `OK …` 또는 `FAIL <단계>: …` 한 줄을 출력합니다 (exit 0/1). |
| `ccwatch usage backfill [--since 30d] [--dry-run]` | 지난 기간에 바뀐 Claude Code 기록 파일의 토큰 수를 모델·1시간 묶음으로 더해 허브로 보냅니다 (M8). 기기 밖으로 나가는 것은 세션 id·모델·숫자뿐입니다. `--dry-run`은 묶음 수와 합계만 출력하고 보내지 않습니다. 자세한 것은 [docs/deploy.md §3.13](docs/deploy.md)에 있습니다. |

## 개발

```sh
cargo fmt --all -- --check && cargo clippy --workspace --all-targets -- -D warnings && cargo build --workspace && cargo test --workspace
```

시험은 임시 디렉터리와 `127.0.0.1`만 씁니다. 실제 `~/.claude`, `~/.config/ccwatch`,
`~/.local/state/ccwatch`는 읽지도 쓰지도 않습니다.

화면의 자바스크립트는 위 관문이 글자만 검사합니다. 실행해 보려면 `node`가 있는 곳에서

```sh
node crates/ccwatch-hub/tests/ui/harness.js crates/ccwatch-hub/src/ui/index.html
```

을(를) 돌립니다. 가짜 DOM과 가짜 허브 API 위에서 실제 페이지 스크립트를 돌리는 시험
하네스입니다(`crates/ccwatch-hub/tests/ui/`). `node`가 없어도 관문에는 영향이 없습니다.

원격 조작처럼 프로세스와 tmux을 상대로 하는 에이전트 시험은 `cargo test -p ccwatch-agent`
에 들어 있습니다. `/bin/sleep`을 `claude`라는 이름으로 복사해 띄우고, tmux은 시험 전용 소켓
이름(`ccwatch-test-<pid>`)으로 씁니다. 쓸 수 있는 tmux(3.3 이상)가 `PATH`에 없으면 실제 tmux
시험은 그 사실을 적고 건너뜁니다.

## English Summary

**ccwatch** is a hook-based multi-device session monitor for Claude Code (CLI, Desktop App, and SDK sessions) across macOS, Linux, and WSL2.

- **Architecture:** A single Rust binary (`ccwatch`) runs three roles:
  - `ccwatch hook` — appends filtered, secret-redacted hook events to a local JSONL spool (no network calls, always exits 0).
  - `ccwatch agent` — tails the local spool, sends heartbeats and token usage counters to the hub, and optionally polls for verified remote actions (`kill` / `resume`). All connections are outbound (device → hub).
  - `ccwatch hub` — aggregates sessions in SQLite (WAL) and serves an embedded single-page web UI (live session list, structure map, timeline, live flow & replay, sequence diagram, token usage, cross-session message links), Server-Sent Events, notifications (ntfy / webhooks), and optional Mattermost integration.
- **Install (device):** Either serve from your hub (`curl -fsSL http://HUB:7878/install.sh | sh -s -- --host NAME`) or fetch directly from GitHub Releases (`curl -fsSL https://raw.githubusercontent.com/yarang/ccwatch/main/deploy/install.sh | sh -s -- --hub http://HUB:7878 --host NAME`). Both verify `SHA256SUMS`.
- **Security note:** The web UI and read APIs currently do **not** have user login or built-in TLS. Run `ccwatch hub` only on `127.0.0.1` or inside a trusted private network (e.g., Tailscale/Headscale tailnet). See [SECURITY.md](SECURITY.md) for details.
- **Docs:** [Design](docs/design.md) · [Deployment Guide](docs/deploy.md) · [Security Policy](SECURITY.md) · [Changelog](CHANGELOG.md)

## 라이선스 / License

MIT 라이선스입니다. 전문은 [`LICENSE`](LICENSE)에 있습니다.

Released under the MIT License. See [`LICENSE`](LICENSE).

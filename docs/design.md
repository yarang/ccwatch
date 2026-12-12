# ccwatch — 다중 기기 Claude Code 세션 관제 설계서

- 상태: **제안(proposed) v0.2** · 2026-12-04
- 범위: 여러 기기(macOS, Linux, Windows PC의 WSL2)에서 도는 **모든** Claude Code 세션을 한 화면에서 봅니다. 대상은 터미널 CLI, Claude 데스크톱 앱 Code 탭, SDK 세션입니다.
  - 상태 종류: 작업 중, 승인 대기, 입력 대기, 오류, 종료, 죽음, 모름.
  - 원격 조작: 세션 **kill**, 죽은 세션 **resume**.
- 비범위: 세션에 입력 보내기, 원격 승인, 클라우드 세션(로컬 프로세스가 없는 것), 비용 집계.

### v0.2 변경 (2026-12-04 결정)

| 항목 | v0.1 | v0.2 |
|---|---|---|
| 허브 위치 | 로컬 Mac | **클라우드 Linux VM**(tailnet) |
| 원격 조작 | v2로 미룸 | **v1에 포함** (kill, resume) |
| 프롬프트 수집 | 기본 끔 | **기본 켬** (앞 200자, 비밀값 가림) |
| 저장소 구성 | 미정 | **독립 저장소**. 다른 도구와 나중에 연동할 수 있도록 프로토콜 형식만 맞춤(§11) |

---

## 1. 왜 직접 만드는가

| 필요 | 기존 도구(ccboard, cltop, claudectl 등) |
|---|---|
| 여러 기기를 한 화면에서 | 대부분 한 기기만 봄 |
| "죽음"·"정상 종료"·"모름(기기 꺼짐)" 구분 | 프로세스 유무만 봐서 구분하지 못함 |
| 데스크톱 앱 세션 포함 | tmux 화면을 읽는 도구는 데스크톱 앱 세션을 못 봄 |
| 기기가 잠들거나 VPN이 끊겨도 이벤트 유실 없음 | 실시간 전송형은 끊긴 동안 유실 |
| 기존 hook(iTerm2 `cc-status`)과 공존 | settings.json을 덮어쓰는 설치기가 있음 |
| 원격 kill·resume | 없음, 또는 한 기기 안에서만 |

## 2. 상태 판정의 원칙

세 신호를 함께 씁니다. **어느 하나만으로 판정하지 않습니다.** tmux 화면 글자는 신호로 쓰지 않습니다.

| 신호 | 출처 | 알려 주는 것 | 신뢰도 |
|---|---|---|---|
| **Hook 이벤트** | `~/.claude/settings.json` hooks → `ccwatch hook` | 지금 무엇을 하는지 | 높음 (공식 기능) |
| **프로세스 생존** | 에이전트가 `ps`로 `(pid, 시작 시각)` 확인 | 살아 있는가. SessionEnd 없이 사라지면 **죽음** | 높음 |
| **세션 레지스트리** | `~/.claude/sessions/<pid>.json` | pid↔sessionId 연결, 세션 이름, 데스크톱/CLI 구분 | 중간 — **문서화되지 않은 내부 파일**. 설정 `use_session_registry`로 끌 수 있고, 꺼도 M2 기준을 만족해야 함 |

2026-12-04 macOS 실측(Claude Code 2.1.329~2.1.335): 레지스트리에 `pid, sessionId, cwd, procStart, version, kind, entrypoint("claude-desktop"), name, status("idle"), updatedAt` 필드가 있습니다.

## 3. 전체 구조

```mermaid
flowchart LR
  subgraph HOST["각 기기 (mac-a · mac-b · mac-c · linux-a)"]
    CC["claude 프로세스들<br/>CLI · 데스크톱 앱 · SDK"]
    HK["ccwatch hook"]
    SP[("spool<br/>JSONL")]
    REG[("~/.claude/sessions")]
    AG["ccwatch agent<br/>(상주)"]
    TM["tmux -L ccwatch<br/>(resume된 세션)"]
    CC -- "hook stdin JSON" --> HK
    HK -- "append" --> SP
    AG -- "tail" --> SP
    AG -- "10초 스캔" --> REG
    AG -- "ps 확인 · 검증된 kill" --> CC
    AG -- "resume 실행" --> TM
  end
  subgraph HUB["허브 VM (tailnet)"]
    API["ccwatch hub<br/>ingest · API · SSE"]
    DB[("SQLite")]
    UI["웹 UI"]
    API --- DB
    API --> UI
  end
  AG -- "이벤트·하트비트 POST<br/>명령 long-poll<br/>(모두 기기 → 허브 방향)" --> API
  BR["브라우저 · 휴대폰<br/>(tailnet)"] --> UI
```

### 3.1 설계 결정

1. **hook은 네트워크를 쓰지 않습니다.** 로컬 spool에 한 줄 쓰고 끝납니다. hook은 Claude 동작을 붙잡고, SessionEnd hook은 예산이 1.5초뿐이기 때문입니다.
2. **연결은 기기 → 허브 한 방향뿐입니다.** 이벤트와 하트비트는 POST로 보내고, 원격 명령은 에이전트가 long-poll로 받아 갑니다. 기기에는 열린 포트가 없습니다.
3. **전달 보장:** 에이전트는 허브가 확인응답한 `seq`까지만 spool 오프셋을 전진시킵니다. 최소 한 번 전달하고, 허브는 `(host, seq)`로 중복을 제거합니다.
4. **생존 판정과 원격 조작의 최종 권한은 에이전트에 있습니다.** 허브가 털려도 에이전트 규칙(§8) 밖의 일은 일어나지 않아야 합니다.
5. **저장소는 SQLite(WAL)입니다.** 쓰는 곳이 허브 하나뿐입니다.

## 4. `ccwatch hook`

- Rust 바이너리 하나에 하위 명령(`hook`, `agent`, `hub`)을 모두 담습니다. hook은 10 ms 안팎, 최대 50 ms가 목표입니다.
- 등록 이벤트: `SessionStart, SessionEnd, UserPromptSubmit, PreToolUse, PostToolUse, PostToolUseFailure, PermissionRequest, PermissionDenied, Notification, Stop, StopFailure, SubagentStart, SubagentStop, PreCompact, PostCompact, CwdChanged`
- 동작:
  1. stdin JSON을 읽습니다.
  2. 허용 목록(§5.1)에 있는 필드만 남깁니다. `tool_input`, `tool_response`, `last_assistant_message`는 버립니다.
  3. `host`, `seq`, `ts`(UTC), `claude_pid`, `proc_start`를 붙입니다. `claude_pid`는 부모 프로세스 사슬에서 가장 가까운 `claude` 프로세스입니다.
  4. spool 파일 `~/.local/state/ccwatch/spool/<YYYYMMDD>.jsonl`에 `O_APPEND`로 한 줄(4 KiB 미만) 씁니다. `seq`는 `flock`으로 잠근 카운터 파일에서 받습니다.
- **반드시 지킬 것**
  - stdout에 아무것도 쓰지 않습니다. SessionStart·UserPromptSubmit hook의 stdout은 Claude 컨텍스트에 들어갑니다.
  - 항상 `exit 0`. 오류는 `hook-errors.log`에만 남깁니다.
  - 기존 hook 항목을 지우거나 순서를 바꾸지 않고 **덧붙입니다**.
- 설치: `ccwatch agent install-hooks [--dry-run]`
  - `settings.json.bak-<날짜>`로 백업한 뒤 병합하고, 바뀐 부분을 보여 줍니다.
  - `uninstall-hooks`는 ccwatch 항목만 지웁니다.
- **원격 조작(kill·resume)은 설치 때 켜지 않습니다.** 스위치는 기기 설정 `config.toml`의 `[agent] remote_actions` 하나뿐입니다(기본값 `[]`, §8.2). `install-hooks`에 원격 조작을 켜는 깃발은 없습니다.

### 4.1 프롬프트 수집 (기본 켬)

- UserPromptSubmit의 프롬프트 **앞 200자**를 `prompt_excerpt`로 보냅니다.
- **가림 처리는 hook에서, spool에 쓰기 전에** 합니다. 대상 모양:
  - `sk-…`, `ghp_…`·`github_pat_…`, `AKIA…`, `xox?-…`
  - `Bearer …`, PEM 블록
  - `key|token|secret|password = 값` 형태
  - 32자 이상 hex·base64 덩어리
- 기기 설정 `redact_paths`(glob 목록, 예 `~/working/client-x/**`)에 걸리는 세션은 다음과 같이 처리합니다.
  - 프롬프트를 수집하지 않습니다.
  - 화면의 `cwd`는 앞 두 단계 경로만 보여 줍니다.
- 기기별로 `capture_prompts = false`로 끌 수 있습니다.

## 5. 데이터 계약

### 5.1 이벤트 봉투 (hook → spool → hub)

```json
{
  "v": 1,
  "provider": "claude",
  "host": "mac-b",
  "seq": 18234,
  "ts": "2026-12-04T05:12:33.120Z",
  "claude_pid": 22380,
  "proc_start": "2026-12-04T04:02:22Z",
  "event": "PermissionRequest",
  "session_id": "caafa479-2eb5-46ea-a355-7cb7625fe2e2",
  "cwd": "/Users/alice/working/apps/project-a",
  "data": { "tool_name": "Bash", "permission_mode": "default" }
}
```

| 이벤트 | `data`에 남기는 필드 |
|---|---|
| 공통 | `permission_mode`, `prompt_id` |
| SessionStart | `source`, `model`, `agent_type`, `session_title` |
| SessionEnd | `reason` |
| UserPromptSubmit | `prompt_excerpt` (§4.1) |
| Notification | `notification_type`, `title`, `message`(앞 80자) |
| Pre/PostToolUse, PostToolUseFailure, PermissionRequest/Denied | `tool_name` |
| StopFailure | 오류 종류 |
| SubagentStart/Stop | `agent_type` |
| CwdChanged | 새 `cwd` |

### 5.2 하트비트 (agent → hub, 30초)

```json
{
  "v": 1, "host": "mac-b", "ts": "...", "agent_version": "0.1.0",
  "capabilities": { "remote_actions": ["kill", "resume"], "tmux": true },
  "processes": [
    { "pid": 22380, "proc_start": "2026-12-04T04:02:22Z", "exe": "claude-desktop",
      "session_id": "caafa479-...", "name": "project-a 기능 정리",
      "registry_status": "idle", "cwd": "..." }
  ]
}
```

### 5.3 저장 모델 (SQLite)

```text
hosts(host_id PK, display_name, tailscale_ip, os, agent_version,
      capabilities_json, last_heartbeat_at, status)        -- online | offline

sessions(session_id PK, host_id, pid, proc_start,
         name, cwd, project, entrypoint, model, permission_mode,
         state, state_since, last_event_at, last_tool, last_prompt_excerpt,
         subagents_active, started_at, ended_at, end_reason,
         parent_session_id, lineage_kind,                   -- clear | compact | fork | resume
         missing_beats, acked_at)

events(host_id, seq, session_id, event, ts, received_at, data_json,
       PRIMARY KEY(host_id, seq))

actions(action_id PK, session_id, host_id, kind,            -- kill | resume
        requested_at, requested_by, expires_at, nonce,
        status,                                             -- pending | delivered | succeeded | rejected | failed | expired
        result_detail, completed_at,
        pid, proc_start, cwd,                               -- 요청받은 때의 세션 행에서 베낸 값(M3). 기기가 이 값으로 검증합니다
        delivered_at, tmux_session)                         -- 전달 시각, 성공한 resume이 연 tmux 세션(M3)
```

- `project`는 `cwd`에서 `~/working/<도메인>/<프로젝트>`를 뽑아 채웁니다.
- 한 프로세스에서 `/clear`나 compact를 하면 새 `session_id`가 생깁니다(SessionStart `source=clear|compact`). 이때 다음과 같이 처리합니다.
  - 같은 `(host, pid, proc_start)`의 이전 세션을 `parent_session_id`로 잇습니다.
  - 이전 세션은 `ended(reason=clear)`로 닫습니다.
- 보관 기간:
  - `events`(프롬프트 앞부분 포함): 30일
  - `sessions`: 종료 후 90일. 이벤트를 지울 때 `last_prompt_excerpt`도 비웁니다.
  - `actions`: 1년(감사 기록)

## 6. 상태 기계

### 6.1 세션 상태

| 상태 | 뜻 | 들어가는 조건 |
|---|---|---|
| `starting` | 막 시작됨 | SessionStart |
| `working` | 일하는 중 | UserPromptSubmit, PreToolUse, PostToolUse, PostToolUseFailure, PermissionDenied, SubagentStart, Pre/PostCompact |
| `needs_approval` | **사람의 결정을 기다림** | PermissionRequest; Notification(`permission_prompt`, `elicitation_dialog`) |
| `waiting_input` | 턴이 끝나 다음 입력을 기다림 | Stop; Notification(`idle_prompt`) |
| `idle` | 입력 대기가 오래됨 | `waiting_input` 상태로 30분(설정값) 지남 |
| `errored` | 턴이 API 오류로 끝남 | StopFailure |
| `ended` | 정상 종료 | SessionEnd(`reason` 저장) |
| `dead` | SessionEnd 없이 프로세스가 사라짐 | §6.2 |
| `unknown` | 기기와 연락이 끊겨 살았는지 모름 | 기기 `offline` |

`notification_type`과 SessionEnd `reason`의 실제 값은 M0에서 로그로 확인하고 이 표를 고칩니다.

**지금까지 실측한 값 (2026-12-05, 라이브 허브 · M2):**

| 것 | 본 값 | 상태 |
|---|---|---|
| `Notification.notification_type` | `permission_prompt` | `idle_prompt`와 `elicitation_dialog`는 **아직 한 번도 보지 못해 확정되지 않았습니다.** 둘 다 표대로 처리하는 코드와 시험은 들어 있지만, 실제로 그 값으로 오는지는 확인하지 못했습니다. |
| `SessionEnd.reason` | `other` | |
| `StopFailure.data.error` | `model_not_found` | 긴 글이 아니라 짧은 오류 코드입니다. |
| 하트비트 `registry_status` | `idle`, `busy` | 허브는 `busy` → `working`, `idle` → `waiting_input`, 그 밖에는 `starting`으로 옮깁니다. |
| 레지스트리 `entrypoint` | `claude-desktop`, `claude-vscode`, `cli`, `sdk-cli` | 화면은 `sdk-*`를 SDK로 묶습니다. |

세션 레지스트리가 세션 id를 알려 주는 살아 있는 프로세스 24개 가운데 **8개는 허브에 세션 행이 없었습니다.** hook을 설치하기 전에 시작했거나, 그 뒤로 이벤트가 한 번도 오지 않은 세션입니다. 그래서 하트비트의 프로세스 목록만으로도 세션 행을 만들고(출처 `heartbeat`, 화면에는 "발견됨") 있다가, 첫 이벤트가 오면 그때부터 이벤트가 상태를 정합니다.

### 6.2 죽음 판정

하트비트가 올 때마다 허브가 대조합니다.

1. 그 기기의 세션 중 `ended`·`dead`가 아닌 것을 고릅니다.
2. 세션의 `(pid, proc_start)`가 `processes`에 **2회 연속** 없으면 `dead`로 바꿉니다. 1회로 판정하지 않는 이유는, 막 끝난 세션의 SessionEnd가 다음 배치로 올 수 있기 때문입니다.
3. `dead`로 바꾼 뒤 SessionEnd가 늦게 도착하고 그 `ts`가 사라진 시각보다 앞서면, `ended`로 정정합니다.

### 6.3 기기 상태

- 하트비트는 30초마다 오고, 90초 동안 없으면 `offline`입니다.
- `offline`이 된 기기의 살아 있던 세션은 `unknown`으로 표시하고, **`dead`로 바꾸지 않습니다**.
- 다시 연결되면 밀린 spool과 새 하트비트로 정리합니다. 그동안 재부팅됐다면 세션은 그때 `dead`가 됩니다.
- 기기 사이의 순서는 허브 수신 시각으로 정하고, 기기 시계끼리는 비교하지 않습니다.

## 7. 화면 설계

### 7.1 첫 화면 — 주의할 것부터

```text
┌ ccwatch ─────────────────────────────────────────── 05:12 ● 실시간 ┐
│ ⚠ 승인 대기 2   ✖ 오류 1   ☠ 죽음 3(미확인)   ? 연락 끊김 1대        │
├────────────────────────────────────────────────────────────────────┤
│ 기기    mac-a ●7   mac-b ●12   mac-c ●4   linux-a ○ (14분 전)       │
├────────────────────────────────────────────────────────────────────┤
│ 상태        기기     이름 / 마지막 프롬프트             지속  도구  │
│ ⚠ 승인 대기 mac-b   project-a 기능 정리                 3분   Bash  │
│                     "검토 결과를 바탕으로 초안…"                    │
│ ⚠ 승인 대기 mac-c   docs-site 색인                      11분  Edit  │
│ ✖ 오류      mac-a   project-c 설계 검토                 1분   —     │
│ ▶ 작업 중   mac-b   service-a 빌드 (+2 sub)             40초  Bash  │
│ ☠ 죽음      mac-c   project-b 정리 (pid 4412) [조작 중] 어제  Write │
└────────────────────────────────────────────────────────────────────┘
```

- 정렬 순서: 승인 대기 → 오류 → 죽음(미확인) → 작업 중 → 입력 대기 → 유휴 → 종료.
- 필터: 기기, 프로젝트(도메인), 진입점(데스크톱/CLI/SDK), 상태.
- 폭이 좁은 화면(휴대폰)에서는 표 대신 카드 목록으로 바꿉니다. 필터는 "필터 (n)" 한 줄로 접히고, 긴 글은 어디서든 꺾이며, 누르는 것은 44px 이상입니다(M4).
- **원격 조작 단추(kill·resume)는 목록 행에 없고 세션 상세 화면(§7.2)에만 있습니다.** 목록 행에는 요청 뒤 결과가 올 때까지 "조작 중" 표시만 붙습니다.
- 상세 화면의 단추는 할 수 있는 것만 보여 줍니다. 살아 있는 세션에는 `kill`만, 죽거나 끝난 세션에는 `resume`만 나옵니다. 기기의 `capabilities`에 없는 동작은 숨깁니다. 기기가 `offline`이면 단추를 누를 수 없고 이유를 머리글에 적습니다.

### 7.2 세션 상세

- 이벤트 타임라인(상태 변화, 도구 이름, 서브에이전트, 프롬프트 앞부분)
- 계보(clear·compact·fork·resume으로 이어진 세션 사슬)
- 원격 조작 단추(M3): 살아 있는 세션에는 `kill`을, 죽었거나 끝난 세션에는 `resume`을, 기기가 할 수 있는 것만 보여 줍니다. 단추를 누르면 **같은 페이지 안의 확인 패널**이 열리고, 무엇이 일어날지 적힌 뒤 세션 id의 앞 8자를 직접 입력해야 실행됩니다(§8.1). `window.prompt`는 쓰지 않습니다.
- 원격 조작 이력(누가, 언제, 결과): 시각, 종류, 상태(대기·전달됨·성공·거절·실패·만료), 요청한 곳, 결과 설명. 실시간으로 갱신됩니다.
- 복사 버튼: `ssh <host> 'claude --resume <session_id>'`, transcript 경로. 성공한 resume이 있으면 `ssh <host> -t tmux -L ccwatch attach -t <tmux 세션>`도 복사할 수 있습니다. 단, 세션이 살아 있고 그 resume이 세션의 마지막 끝보다 나중일 때만 보입니다(M4). resume 뒤에 다시 죽은 세션에는 붙을 tmux 세션이 없습니다.

### 7.3 알림 (M2)

- 알리는 경우:
  - `needs_approval`이 5분 넘게 지속될 때
  - 세션이 `errored`가 되거나 새로 `dead`가 될 때
  - 기기가 `offline`이 될 때
  - 원격 조작이 실패했을 때
- 전달 경로는 하나로 시작합니다(예: tailnet 안 ntfy). 임계값은 설정 파일에서 정합니다.

## 8. 원격 조작 (v1)

### 8.1 요청 흐름

1. 운영자가 **세션 상세 화면**에서 요청합니다.
   - 같은 페이지 안의 확인 패널에 무엇이 일어날지 적히고, 세션 짧은 id(앞 8자)를 직접 입력해야 실행됩니다(오클릭 방지). 허브도 같은 8자를 검사합니다.
   - 1분에 10건으로 제한합니다(허브 전체, 굴리는 창).
   - 다른 사이트의 폼으로는 못 누르게 `X-Requested-With: ccwatch` 머리글을 요구합니다.
2. 허브가 `actions` 행을 만듭니다. 상태는 `pending`, 만료는 60초 뒤, 난수 nonce를 붙입니다. 이때 세션 행의 `pid`·`proc_start`·`cwd`를 행에 베껴 적습니다. 기기는 나중에 바뀐 세션 행이 아니라 이 값으로 검증합니다.
3. 그 기기 에이전트가 long-poll로 받아 갑니다(`delivered`). 기기가 꺼져 있으면 만료되고, 받은 뒤 120초 안에 결과가 없으면 실패로 적습니다.
4. 에이전트가 §8.2·§8.3 규칙으로 판단해 실행하거나 거절하고, 결과를 보고합니다(`succeeded`·`rejected`·`failed`).
5. 거절·실패·만료는 알림(§7.3)으로 나갑니다. 성공은 알리지 않습니다.

### 8.2 kill — 에이전트 규칙

아래가 **모두** 맞을 때만 실행합니다.

1. 기기 로컬 설정의 `remote_actions` 허용 목록에 `kill`이 있습니다. 이 스위치는 **`config.toml`의 `[agent] remote_actions`에만** 있습니다(기본값 `[]`). `install-hooks`에 원격 조작을 켜는 깃발은 두지 않았습니다. hook 설치와 원격 조작 허용은 다른 결정이라 한 명령에 묶지 않습니다. 같은 세션에 진행 중인 요청이 있으면 허브가 새 요청을 받지 않습니다.
2. 만료되지 않았고(TTL 60초, 시계 차이 30초 허용), 처음 보는 nonce입니다. nonce는 실행 **전에** 기기의 `<state>/nonces.json`에 적으므로 에이전트를 다시 시작해도 같은 요청을 두 번 실행하지 않습니다.
3. 대상 `(pid, proc_start)`가 에이전트의 **지금** 스캔 결과에 있습니다. 또한 다음을 모두 확인합니다. 하나라도 어긋나면 거절입니다.
   - 같은 uid로 실행 중입니다.
   - 실행 파일이 알려진 Claude Code 경로입니다.
   - 그 프로세스의 session_id(레지스트리 또는 최근 hook)가 요청과 같습니다.
   - 대상이 에이전트 자신이 아니고 pid 1이 아닙니다.

실행 순서: `SIGTERM` → 10초 대기 → 아직 살아 있으면 `SIGKILL` → 다시 스캔해서 결과를 보고합니다.

**절대 하지 않음**

- 이름, 패턴, 프로세스 그룹, session_id만으로 kill하기
- 검증되지 않은 프로세스에 시그널 보내기
- 에이전트 자신과 tmux 서버를 kill하기
- 만료되거나 재사용된 요청을 실행하기

데스크톱 앱 세션을 kill하면 그 세션만 끝나고, 앱은 계속 실행됩니다.

### 8.3 resume — 에이전트 규칙

resume한 세션은 **전용 tmux 소켓 `ccwatch`** 안에서 돌아갑니다. 사용자가 평소 쓰는 tmux와 완전히 분리됩니다. 나중에 `ssh <host> -t tmux -L ccwatch attach -t ccw-xxxxxxxx`로 붙습니다.

아래가 **모두** 맞을 때만 실행합니다.

1. 허용 목록에 `resume`이 있고, 기기에 tmux 3.3 이상이 있습니다. 에이전트는 시작할 때 `tmux -V`로 버전을 읽어, 쓸 수 없으면 하트비트의 능력 목록에서 `resume`을 뺍니다. `claude` 실행 파일도 같은 방식으로 찾습니다(설정 `claude_path` → `PATH` → `~/.local/bin/claude`). LaunchAgent의 `PATH`에는 `~/.local/bin`이 없으므로 마지막 기본값이 필요합니다.
2. 만료되지 않았고, 처음 보는 nonce입니다.
3. 그 기기에 transcript `<claude_dir>/projects/*/<session_id>.jsonl`이 있습니다. `<claude_dir>`은 에이전트 환경의 `CLAUDE_CONFIG_DIR`, 없으면 `~/.claude`입니다.
4. 그 session_id로 살아 있는 프로세스가 없습니다(중복 resume 방지).
5. 기록된 `cwd`가 존재하는 디렉터리의 절대 경로입니다.

실행:

```text
tmux -L ccwatch new-session -d -s ccw-<8hex> -c <cwd> \
  -e PATH=<claude가 있는 디렉터리>:<에이전트의 PATH> \
  -- <claude 경로> --resume <session_id> --permission-mode default
```

- 3초 뒤 `has-session`으로 세션이 살아 있는지 확인합니다. 바로 사라졌으면 실패입니다.
- 권한 모드는 **항상 `default`로 고정**합니다. 원래 세션의 bypass·자동 승인 모드를 이어받지 않습니다.
- 데스크톱 앱에서 시작한 세션도 CLI로 이어집니다.

tmux 안전 규칙:

- `-L ccwatch` 소켓에만 명령을 보냅니다. 기본 소켓은 건드리지 않습니다.
- 세션 이름은 `^ccw-[0-9a-f]{8}$`인지 검사한 뒤에만 씁니다.
- 정리 대상은 ccwatch가 만든 세션뿐입니다.
- `send-keys`는 쓰지 않습니다.

### 8.4 보안 수준

v1은 다음 다섯 겹으로 막습니다.

1. tailnet
2. HTTPS
3. 기기별 토큰
4. 에이전트 쪽 허용 목록
5. TTL·nonce

> **현재 배포에는 2번(HTTPS)이 없습니다(2026-12-05).** 허브는 Headscale tailnet 안의 VM에서 평문 HTTP(`http://<tailnet 주소>:7878`)로 서비스합니다. Headscale은 `*.ts.net` 인증서를 발급하지 않습니다. 트래픽은 WireGuard로 암호화되지만, **허브와 같은 tailnet에 있는 누구나 운영자 끝점을 부를 수 있습니다.** 원격 조작 요청(`POST /api/v1/sessions/{id}/actions`)에는 사용자별 인증이 없습니다. tailnet 멤버십이 곧 "원격 조작을 요청할 수 있는 사람"입니다. 1번 겹을 좁게 유지하고, tailnet 밖으로는 절대 노출하지 마십시오. 운영자가 요청을 보낸 곳은 `requested_by`(`ui@<피어 주소>`)로 조작마다 기록에 남습니다.

허브가 클라우드에 있으므로, 허브가 털려도 원격 조작이 일어나지 않게 운영자 서명을 추가할지는 미결 사항입니다(§12-2).

## 9. 배포

- **허브:** Linux VM 한 대(tailnet 참여)
  - Tailscale 주소에만 바인드합니다. HTTPS는 `tailscale serve`(`*.ts.net` 인증서)가 맡합니다. 공인 인증서에는 포트를 열지 않습니다. Headscale처럼 `*.ts.net` 인증서를 발급하지 않는 tailnet에서는 허브를 tailnet 주소에 평문 HTTP로 띄울 수 있습니다(§8.4의 주석, `docs/deploy.md` §3.5).
  - SQLite는 정기적으로 온라인 백업합니다.
  - 허브가 죽어도 기기 쪽은 spool에 계속 쌓고, 허브가 살아나면 이어서 보냅니다.
- **에이전트:**
  - macOS 기기는 LaunchAgent로 띄웁니다. 사용자 GUI 세션에서 떠야 resume된 `claude`가 로그인 키체인을 씁니다. 비대화형 SSH에서는 `claude` 로그인이 안 되는 것이 확인돼 있습니다.
  - WSL2·Linux는 systemd user 서비스로 띄웁니다. **자동 시작에는 WSL2에 systemd가 필요합니다**(`/etc/wsl.conf`의 `[boot]` `systemd=true`). systemd 없이는 자동으로 뜨지 않습니다(M4).
  - **설치(M4):** 허브가 `[dist]` 설정으로 설치 스크립트와 실행 파일을 내보냅니다. 기기는 한 줄(`curl -fsSL <허브>/install.sh | sh -s -- --host <이름>`)로 설치합니다. 절차는 `docs/deploy.md`의 "새 기기 추가 (설치 스크립트)"에 있습니다.
- 홈이 외장 볼륨에 있는 macOS 기기는 LaunchAgent plist와 로그를 내장 디스크(`/Users/Shared/ccwatch/`)에 둡니다. launchd 작업은 TCC 허용 없이 외장 볼륨에 접근하지 못합니다.
- 토큰은 각 기기 `~/.config/ccwatch/token`(권한 600)에 두고, git·동기화 도구 대상에서 뺍니다. 토큰은 기기 안에서 만듭니다(M4, `ccwatch token init`). 기기 밖으로 나가는 것은 해시뿐입니다.

## 10. 기술 선택과 단계

| 부분 | 선택 |
|---|---|
| hook·agent·hub | Rust 워크스페이스, 바이너리 하나 |
| HTTP | axum. 화면 갱신은 SSE, 명령은 long-poll |
| DB | SQLite(rusqlite, WAL) |
| UI | 허브 바이너리에 내장한 단일 페이지. 프레임워크는 구현 착수 때 결정 |

| 단계 | 산출물 | 끝났다고 보는 기준 |
|---|---|---|
| **M0** 신호 확인 | hook + spool + `ccwatch ls`(로컬) | macOS에서 CLI·데스크톱 앱 세션 모두 이벤트가 찍힘. §6.1 값 표 확정. 기존 cc-status hook 정상 동작. 가림 처리 시험 통과 |
| **M1** 다중 기기 | agent + hub + 첫 화면 | 여러 기기 세션이 실시간으로 보임. VPN을 10분 끊었다 붙여도 이벤트 유실 0 |
| **M2** 죽음·알림 | 대조 작업, 세션 상세, 알림 | `kill -9`한 세션이 70초 안에 `dead`. 잠든 노트북은 `unknown` → 깨어나면 정정 |
| **M3** 원격 조작 | kill, resume, 감사 기록 | 검증된 kill 성공. 다른 pid·옛 proc_start·만료 요청은 거절. 죽은 세션 resume이 `ccw-` tmux 세션에 `default` 모드로 열림 |
| **M4** 확장 | WSL 기기, 휴대폰 화면, 설치 스크립트 | Windows(WSL2) 세션이 함께 보임 |

시험 시나리오(M1부터 자동화):

- 정상 종료, `/clear`, compact, resume, fork
- 승인 대기 중 kill, 서브에이전트 병렬
- 허브 재시작, 기기 오프라인 1시간 뒤 복귀, pid 재사용

## 11. 다른 도구와의 연동 고려

독립 도구로 유지하되 다른 관제·자동화 도구와 나중에 연동하기 쉽도록 다음 원칙을 맞춥니다.

- 연결 방향: 기기 → 허브만 씁니다(에이전트 쪽 인바운드 포트 없음).
- 하트비트: 30초 주기, 90초 무응답이면 offline.
- 끊김 동안 디스크에 쌓았다가 다시 보내는 방식(로컬 spool + `seq` 확인응답).
- 봉투에 `provider` 필드를 둡니다. 다른 CLI도 같은 형식으로 받을 수 있습니다.
- tmux 안전 규칙: 전용 소켓, 이름 정규식 검사, 자기 세션만 정리.

## 12. 미결 사항

1. **허브 서버 구성**: 클라우드 Linux VM 또는 사설망 내 상시 가동 서버 중 선택
2. **원격 조작 서명**: v1의 토큰 + 허용 목록 + TTL로 충분한지, 운영자 서명(에이전트가 검증)을 더할지
3. **세션 레지스트리 의존도**: 내부 파일이라 형식이 바뀔 수 있음. 꺼도 hook + ps만으로 M2 기준을 만족하게 만들지
4. **프롬프트 앞부분 길이·보관 기간**: 기본 200자, 30일
5. ~~**launchd에서 띄운 claude의 로그인**: resume이 키체인 접근 문제 없이 되는지 M3 전에 확인~~ — **해결(macOS, 2026-12-05).** launchd 작업에서 GUI 세션으로 `claude auth status`를 실행하면 로그인 상태(`loggedIn: true`)입니다. Resume 에이전트는 여전히 LaunchAgent(GUI 세션)로 띄웁니다.

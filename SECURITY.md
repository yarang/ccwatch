# 보안 정책 (Security Policy)

## 취약점 신고 / Reporting a Vulnerability

보안 취약점을 발견하셨다면 **공개 이슈(GitHub Issue)나 PR에 올리지 마십시오.**
비공개 채널로 다음 내용을 함께 알려 주십시오.

- 영향받는 버전 또는 커밋 해시
- 재현 절차 또는 최소 재현 예시
- 예상 영향 범위(권한 상승, 토큰 유출, 원격 명령 우회 등)

> **신고 창구 (TODO):** 공개 저장소 생성 후 GitHub Security Advisories 비공개 신고 경로와
> 보안 연락처(`security@example.com` 자리표시)를 이 자리에 확정해 적습니다.

If you discover a security vulnerability, **do not open a public issue or pull request.**
Please report it privately (via GitHub Security Advisories once the public repository is live,
or the maintainer security contact to be published here) with the affected commit/version,
reproduction steps, and expected impact.

---

## 보안 전제와 현재 한계 / Threat Model & Current Limitations

### 1. 사설망 전용 전제 (Private-network assumption — no web login yet)

- **웹 UI와 읽기 API에 사용자 로그인이 아직 없습니다.** `/`, `/api/v1/hosts`,
  `/api/v1/sessions`, `/api/v1/sessions/{id}`, `/api/v1/events`, `/api/v1/stream`,
  `/api/v1/map`, `/api/v1/timeline`, `/api/v1/activity`, `/api/v1/usage`, `/api/v1/links`,
  `/api/v1/notifications`, `/install.sh`, `/dist/*`는 토큰 없이 접근할 수 있습니다.
  응답에는 세션 이름, 작업 디렉터리, 가림 처리된 프롬프트 앞부분(최대 200자)이
  포함됩니다.
- **세션 확인(`POST /api/v1/sessions/{id}/ack`)과 원격 조작 요청
  (`POST /api/v1/sessions/{id}/actions`)에도 사용자별 인증이 없습니다.**
  `X-Requested-With: ccwatch` 헤더, 세션 ID 앞 8자 확인 입력, 속도 제한(분당 10건),
  에이전트 측 검증으로 오동작을 막지만, 허브에 도달할 수 있는 네트워크 피어는 누구나
  요청을 보낼 수 있습니다.
- **허브는 자체 HTTPS(TLS)를 아직 제공하지 않습니다.**
- **반드시 지켜야 할 운영 원칙:**
  - `hub.toml`의 `listen`은 `127.0.0.1:7878` 또는 신뢰하는 사설망(Tailscale / Headscale
    tailnet 등) 인터페이스에만 묶으십시오.
  - **공인 인터넷(`0.0.0.0`)이나 신뢰하지 않는 네트워크에 직접 노출하지 마십시오.**
    Tailscale의 `tailscale serve` 또는 인증·TLS를 제공하는 리버스 프록시 뒤에서만
    노출해야 합니다. (웹 로그인과 HTTPS 직접 지원은 후속 단계 예정입니다.)

**English summary:** The web UI, read endpoints, session acknowledgement, and remote action
request endpoints currently have **no web login** and **no built-in TLS**. Bind `ccwatch hub`
only to `127.0.0.1` or a trusted private network (such as a Tailscale/Headscale tailnet), and
never expose port `7878` directly to the public internet.

### 2. 기기 인증과 비밀값 관리 (Device Auth & Secrets)

- 기기 → 허브 쓰기 끝점(`/api/v1/ingest`, `/api/v1/heartbeat`, `/api/v1/usage`,
  `/api/v1/actions/next`, `/api/v1/actions/{id}/result`)은 기기별 Bearer 토큰을
  요구합니다.
- 허브는 `hub.toml`에 토큰의 **SHA-256 해시만** 보관합니다.
- 기기의 토큰 파일(`~/.config/ccwatch/token`)은 권한이 정확히 `0600`이어야 하고,
  허브의 비밀 파일(알림 웹훅 URL, ntfy 토큰, Mattermost 명령 토큰·봇 토큰·서명 키)은
  `0600` 또는 `0640`이어야 시작합니다.
- 비밀 파일은 git 저장소나 파일 동기화 대상에 넣지 마십시오.

### 3. 원격 조작 안전 장치 (Remote Actions Safety)

- 원격 `kill`·`resume`은 기본값으로 **꺼져 있으며**(`remote_actions = []`), 기기 로컬
  `config.toml`에서만 켤 수 있습니다.
- 에이전트는 허브가 손상되더라도 다음을 스스로 검증합니다: 허용 목록 일치, TTL(60초)과
  영속 nonce(`nonces.json`) 중복 방지, 동일 사용자(uid), 알려진 Claude Code 실행 파일
  경로, 현재 프로세스의 `(pid, proc_start, session_id)` 일치.
- 원격 `resume`은 전용 tmux 소켓(`-L ccwatch`) 안에서 항상 `--permission-mode default`로만
  세션을 엽니다.

### 4. 민감 정보 최소화 (Data Minimization)

- `ccwatch hook`은 `tool_input`, `tool_response`, `last_assistant_message`를 버리고,
  `prompt_excerpt`는 spool에 쓰기 전에 알려진 키·토큰·PEM·긴 hex/base64 패턴을
  가립니다. 민감한 작업 디렉터리는 `redact_paths`로 프롬프트 수집을 끌 수 있고,
  `capture_prompts = false`로 기기 전체의 프롬프트 수집을 끌 수 있습니다.
- 토큰 사용량 수집은 세션 ID·모델·시간 묶음·정수 카운터만 전송하며 대화 내용과 기록
  파일 경로는 기기 밖으로 보내지 않습니다.
- 세션 사이 메시지 경로는 헤더 메타데이터(보낸 쪽·받는 쪽·시각)만 기록하며 메시지
  본문은 저장·표시하지 않습니다.

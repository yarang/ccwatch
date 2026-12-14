# 변경 이력 (Changelog)

이 프로젝트의 주요 마일스톤(M0–M9) 기능 요약입니다.

## [Unreleased]

### 유령 세션 정리 · 상태 색상 재정의 · 타임라인 개선 (2026-12-14)
- 타임라인: 조상 없는 임시 실행(headless) 세션도 제 줄로 그림("백그라운드 실행" 묶음 폐지), 최근 `working` 구간이 있는 줄을 먼저 정렬해 실제 작업이 위로 오게 함
- 상태 색상 재정의: `unknown`은 채우기 색 제거 후 투명 바탕 사선 무늬(SVG `<pattern>`·CSS), `needs_approval` 진한 amber + 점멸 배지("개입 필요", `prefers-reduced-motion`에서는 정지), `dead` 채도 낮춤(#8a7a9e/#a08fb5), `starting` 회녹색, 유령 표시(점선 테두리 + 40% 투명도)
- 유령 세션 판정·숨김(soft): `session_hides` 표(DB 마이그레이션 9), 판정 기준 4가지(`stale_dead`·`never_worked`·`pid_missing`·`tmp_path`), `ccwatch hub prune [--dry-run|--apply]` CLI, 기본 목록·타임라인에서 제외하고 `?show=ghosts`로 사유와 함께 다시 보기 (보관·자동 삭제는 미구현)

### M10 (진행 중) — 릴리스 배포 (2단계)
- 빌드 메타데이터 버전 문자열 추가: `ccwatch --version`에 커밋·날짜 표시(`0.1.0 (abc1234 2026-12-12)`), 에이전트 하트비트 `agent_version`에 SemVer 빌드 메타데이터(`0.1.0+abc1234`, dirty 트리면 `-dirty`, git 정보 없으면 `0.1.0+unknown`) 적용(`crates/ccwatch-core/build.rs`, `CCWATCH_BUILD_COMMIT` 환경 변수 지원)
- GitHub Actions 워크플로 추가: PR·`main` 검증용 `.github/workflows/ci.yml`(Linux `fmt`·`clippy`·`test`·UI 하네스·`check-public.sh` 및 macOS `cargo test`) 및 태그 `v*` 크로스 빌드·`SHA256SUMS`·GitHub Release 게시용 `.github/workflows/release.yml`
- `deploy/install.sh`에 GitHub Releases 내려받기 옵션(`--release latest|vX.Y.Z`, `--repo OWNER/NAME`, 기본 `yarang/ccwatch`) 추가; `raw.githubusercontent.com`에서 직접 실행(자리표시자 미치환) 시 `--hub URL`을 필수로 요구하고 기본 실행 파일 출처를 GitHub Releases `latest`로 전환, 두 경로 모두 `SHA256SUMS` 검증 수행, `--dry-run`에서 네트워크 요청 생략
- 공개 저장소 지속 동기화 스크립트(`scripts/sync-public.sh`), `scripts/export-public.sh --no-git` 모드, `scripts/check-public.sh` 스모크 테스트(`scripts/tests/check-public.sh`) 추가 및 문서(`README.md`, `docs/deploy.md`) 갱신

### M10 (진행 중) — 공개 저장소 준비 (1단계)
- 공개 내보내기 스크립트(`scripts/export-public.sh`)와 자동 유출 검사 스크립트(`scripts/check-public.sh`) 추가
- 비공개 운영 기록(`ops/`)과 공개 문서·코드·시험 예시 데이터 분리
- `SECURITY.md`, `CHANGELOG.md` 추가 및 `README.md` 영문 요약 추가

---

## 마일스톤 요약 (M0–M9)

### M9 — 세션 사이 메시지 경로와 하위 실행 접기
- **1단계 (메시지 경로 수집·API):** 교차 세션 메시지 헤더 파싱, 4단계 보낸 세션 짝짓기(`name+tool` → `name` → `tool` → `none`), 지연 도착 격상, `session_links` 테이블(DB 마이그레이션 8), `GET /api/v1/links`, 활동·SSE `session_message` 이벤트 추가
- **2단계 (하위 실행 부모 연결·알림·Mattermost 접기):** `ccwatch hook` 봉투에 부모 프로세스(`parent_claude_pid`, `parent_proc_start`)와 `entrypoint` 추가, `sessions.parent_session_id`(`lineage_kind = spawned`) 자동 연결, 세션 JSON `kind`·`children` 필드, `[notify] headless` 옵션(기본 `false`), Mattermost `/ccw ls`·`/ccw map`·고정 상태 글 하위 실행 접기
- **3단계 A (화면 접기):** 웹 UI 목록·흐름/다시보기·타임라인·구조 맵에서 하위 실행을 부모 아래로 접고 부모 없는 임시 실행을 "백그라운드 실행"으로 묶음, `headless=all` 토글 및 `GET /api/v1/sessions?parent=` 추가
- **3단계 B (화면 메시지 경로):** 흐름 탭 화살표와 "다른 세션" 띠, 구조 맵 카드 간 방향·굵기 선(`links=0` 토글 포함), 세션 상세 대화 흐름의 "다른 세션" 레인·Mermaid 내보내기·이벤트 목록 송수신 링크 추가(메시지 본문 비노출)

### M8 — 토큰 사용량 수집과 화면
- **1단계 (수집·API·채우기):** 기기 내 JSONL 기록 파일 증분 읽기(`message.id` 기준 중복 제거), `POST`/`GET /api/v1/usage`, `usage` 테이블(DB 마이그레이션 7), `ccwatch usage backfill [--since] [--dry-run]` 추가(대화 내용·파일 경로 비전송)
- **2단계 (화면·제공자·SVG):** 모델 접두사 기반 제공자 분류 및 `[[usage.providers]]` 재정의, `<synthetic>` 읽기 제외, `GET /api/v1/usage.svg`(일별·1시간별 쌓은 막대, `hide_cache_read`), 목록 "토큰" 열, 상세 "사용량" 섹션, 웹 UI `#/usage` 탭 추가

### M7 — 활동 스트림·라이브 흐름·다시보기·대화 흐름
- **1단계 (활동 데이터):** `GET /api/v1/activity`와 SSE `activity` 이벤트 추가
- **2단계 (라이브 흐름):** 브라우저 렌더링 `#/flow` 탭(2분·10분·30분 창, 상태 띠·메시지 표식·도구 눈금·서브에이전트 갈래, 일시정지·시계 보정)
- **3단계 (다시보기):** `#/flow?from=&to=` 지난 기간(최대 24시간) 가상 시계 재생(1·10·60·600배속, 진행 막대 탐색)
- **4단계 (대화 흐름):** 세션 상세(`#/s/<id>`)의 사용자 ↔ 세션 ↔ 서브에이전트 시퀀스 다이어그램, 도구 묶음 펼치기, 실시간 추적, `.mmd`(Mermaid) 내보내기

### M6 — 세션 맵과 타임라인
- **1단계 (전이 기록·JSON API):** 상태·기기 접속 전이 기록 `transitions` 테이블(DB 마이그레이션 6, 30일 보관), `GET /api/v1/map`, `GET /api/v1/timeline`
- **2단계 (구조 맵 SVG·웹 UI):** `GET /api/v1/map.svg`(밝은·어두운 테마, 다운로드), 웹 UI `#/map` 탭 및 시점 선택
- **3단계 (타임라인 SVG·웹 UI):** `GET /api/v1/timeline.svg`, 웹 UI `#/timeline` 탭(1시간·6시간·24시간·7일, `ended` 구간 제외 규칙)
- **4단계 (Mattermost 연동):** `/ccw map` 명령으로 기기별 상태 개수와 웹 화면 링크 응답
- **후속:** 타임라인 세션 제목 우선순위(`name` → 마지막 프롬프트 첫 줄 → `프로젝트 · id8`) 및 메시지 표시(클러스터링 포함)

### M5 — Mattermost 연동
- **1단계 (슬래시 명령):** `POST /api/v1/mattermost/command` — `/ccw ls`, `/ccw show`, `/ccw kill`, `/ccw resume`(명령 토큰 + 허용 사용자 ID 제한)
- **2단계 (고정 상태 글):** `[mattermost.status]` 봇 토큰 기반 채널 고정 상태 글 자동 갱신(`kv` 테이블, DB 마이그레이션 5)
- **3단계 (대화형 버튼·대화상자):** `[mattermost.actions]` HMAC-SHA256 서명 버튼, 확인 대화상자, webhook 알림 버튼 부착
- **4단계 (사용자 시간대):** Mattermost 프로필 IANA 시간대 조회 및 시스템 tzdb(`/usr/share/zoneinfo`) 기반 시각 표시

### M4 — 설치 스크립트·WSL2·휴대폰 화면
- 단일 명령 설치 스크립트(`deploy/install.sh`), 허브 `[dist]` 바이너리·`SHA256SUMS` 배포 및 크로스 빌드 스크립트(`scripts/build-dist.sh`)
- 기기 로컬 토큰 생성(`ccwatch token init`, `ccwatch token show-hash`) 및 자가 점검(`ccwatch agent --check`)
- Linux·WSL2 에이전트 지원(systemd user 서비스, `(deleted)` 실행 파일 경로 인식, `linux-wsl` 감지)
- 반응형 모바일 카드 레이아웃, PWA 매니페스트·아이콘, DB 마이그레이션 4

### M3 — 원격 조작 (`kill` · `resume`)
- 허브 `actions` 테이블(DB 마이그레이션 3), 확인 입력(세션 ID 앞 8자), 속도 제한(분당 10건), long-poll 명령 전달
- 에이전트 측 검증된 `kill`(동일 uid, 알려진 Claude 경로, `(pid, proc_start, session_id)` 일치, TTL·영속 nonce) 및 전용 tmux 소켓(`-L ccwatch`, `default` 권한 모드) `resume`

### M2 — 죽음 판정·상세 화면·알림
- 하트비트 대조 기반 `dead` 판정(2회 연속 부재) 및 늦은 `SessionEnd` 정정, 하트비트 기반 세션 발견
- 세션 상세 화면(`#/s/<id>`), 이벤트 타임라인, 계보, "확인함"(`ack`), 목록 필터
- ntfy·수신 웹훅(Mattermost/Slack 호환) 알림 엔진, 재시도·속도 제한·`ccwatch hub notify-test`, DB 마이그레이션 2

### M1 — 다중 기기 에이전트·허브·첫 화면
- `ccwatch agent` 상주 프로세스(spool 테일·배치 전송·재시도·하트비트·보관 정리)
- `ccwatch hub` HTTP 서버(axum + SQLite WAL + SSE 실시간 스트림 + 내장 단일 페이지 웹 UI)
- 기기별 Bearer 토큰 인증(SHA-256 해시 저장), launchd·systemd 서비스 단위 파일

### M0 — 로컬 hook 신호 수집
- `ccwatch hook`(허용 필드 필터링, 프롬프트 가림 처리, `redact_paths`, `O_APPEND` JSONL spool)
- `ccwatch ls` 로컬 상태 요약 표, `ccwatch install-hooks` / `uninstall-hooks`

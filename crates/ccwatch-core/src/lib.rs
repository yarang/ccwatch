//! ccwatch의 순수 로직입니다. 프로세스·파일·네트워크 I/O는 하지 않습니다.
//!
//! - [`envelope`]: hook → spool → hub로 가는 v1 이벤트 봉투(설계 §5.1)
//! - [`filter`]: hook 페이로드에서 `data`로 남길 필드(허용 목록)
//! - [`redact`]: 비밀값 가림 처리(§4.1)
//! - [`config`]: 기기 설정(TOML)과 `redact_paths` 규칙
//! - [`state`]: 이벤트를 접어 세션 상태로 만드는 감소기(§6.1)와 읽을 때의 화면 상태
//! - [`duration`]: `30m` 같은 시간 길이 표기
//! - [`hooks`]: `install-hooks`·`uninstall-hooks`의 settings.json 병합 계획(§4)
//! - [`diff`]: `--dry-run`이 보여 주는 줄 단위 차이
//! - [`version`]: 빌드 메타데이터(커밋·날짜)가 포함된 버전 문자열
//! - [`wire`]: 허브 ↔ 에이전트 요청·응답의 모양(§5.2, §8, M1·M3)

#![forbid(unsafe_code)]

pub mod config;
pub mod diff;
pub mod duration;
pub mod envelope;
pub mod filter;
pub mod hooks;
pub mod redact;
pub mod state;
pub mod version;
pub mod wire;

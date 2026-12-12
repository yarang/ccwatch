//! 상태 감소기 (설계 §6.1). 세션별로 이벤트 봉투를 차례로 접어 한 화면의 상태로
//! 만듭니다.
//!
//! [`apply`]는 이벤트로 바뀌는 일곱 상태만 다룹니다. `idle`은 읽을 때 따로
//! 계산하고([`SessionView::effective_state`]), `dead`은 프로세스 생존을 확인한
//! 호출자가 정합니다([`mark_dead`]). `unknown`은 기기 연락 상태입니다. 이 셋을
//! 합친 것이 화면 상태 [`DisplayState`]입니다. 어느 하나만으로 판정하지 않는다는
//! §2의 원칙 때문입니다.
//!
//! `notification_type`의 실제 값은 M0 실측으로 확정해야 합니다. 지금은 설계 §6.1
//! 표의 값(`permission_prompt`, `elicitation_dialog`, `idle_prompt`)만 쓰고, 그
//! 외의 알림은 상태를 바꾸지 않습니다.

use serde::Deserialize;
use serde::Serialize;
use time::Duration;

use crate::envelope::Envelope;
use crate::envelope::Timestamp;
use crate::envelope::serialize_proc_start;

/// `waiting_input`이 `idle`이 되는 기본 시간입니다(§6.1, 설정값).
pub const DEFAULT_IDLE_AFTER: Duration = Duration::seconds(30 * 60);

/// 사람의 결정을 기다리게 만드는 알림 종류입니다.
const APPROVAL_NOTIFICATIONS: [&str; 2] = ["permission_prompt", "elicitation_dialog"];

/// 턴이 끝났음을 알리는 알림 종류입니다.
const WAITING_NOTIFICATIONS: [&str; 1] = ["idle_prompt"];

/// 세션 상태입니다. JSON에서는 `needs_approval`처럼 소문자 스네이크 표기입니다.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SessionState {
    /// 막 시작됨.
    Starting,
    /// 일하는 중.
    Working,
    /// 사람의 결정을 기다림.
    NeedsApproval,
    /// 턴이 끝나 다음 입력을 기다림.
    WaitingInput,
    /// 입력 대기가 오래됨.
    Idle,
    /// 턴이 API 오류로 끝남.
    Errored,
    /// 정상 종료.
    Ended,
    /// SessionEnd 없이 프로세스가 사라짐.
    Dead,
}

impl SessionState {
    /// 기본 출력의 정렬 순서입니다(§7.1): 승인 대기 → 오류 → 죽음 → 작업 중 →
    /// 입력 대기 → 유휴 → 시작. 종료는 맨 뒤입니다.
    pub fn sort_rank(self) -> u8 {
        match self {
            Self::NeedsApproval => 0,
            Self::Errored => 1,
            Self::Dead => 2,
            Self::Working => 3,
            Self::WaitingInput => 4,
            Self::Idle => 5,
            Self::Starting => 6,
            Self::Ended => 7,
        }
    }

    /// 상태 이름입니다. JSON 키워드와 같은 소문자 스네이크 표기입니다.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Starting => "starting",
            Self::Working => "working",
            Self::NeedsApproval => "needs_approval",
            Self::WaitingInput => "waiting_input",
            Self::Idle => "idle",
            Self::Errored => "errored",
            Self::Ended => "ended",
            Self::Dead => "dead",
        }
    }
}

/// `Display`은 상태 이름 그대로입니다.
impl std::fmt::Display for SessionState {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.as_str())
    }
}

/// 화면에 보이는 상태입니다: §6.1 표의 아홉 상태.
///
/// 일곱 상태([`SessionState`])에 읽을 때 정하는 `idle`과 기기 상태에서 오는
/// `unknown`을 더한 것입니다. [`DisplayState::derive`]로만 만듭니다.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DisplayState {
    /// 막 시작됨.
    Starting,
    /// 일하는 중.
    Working,
    /// 사람의 결정을 기다림.
    NeedsApproval,
    /// 턴이 끝나 다음 입력을 기다림.
    WaitingInput,
    /// 입력 대기가 오래됨.
    Idle,
    /// 턴이 API 오류로 끝남.
    Errored,
    /// 정상 종료.
    Ended,
    /// SessionEnd 없이 프로세스가 사라짐.
    Dead,
    /// 기기와 연락이 끊겨 살았는지 모름.
    Unknown,
}

impl DisplayState {
    /// 이벤트로 정해진 상태를 화면 상태로 옮깁니다.
    pub const fn from_session(state: SessionState) -> Self {
        match state {
            SessionState::Starting => Self::Starting,
            SessionState::Working => Self::Working,
            SessionState::NeedsApproval => Self::NeedsApproval,
            SessionState::WaitingInput => Self::WaitingInput,
            SessionState::Idle => Self::Idle,
            SessionState::Errored => Self::Errored,
            SessionState::Ended => Self::Ended,
            SessionState::Dead => Self::Dead,
        }
    }

    /// 읽을 때의 화면 상태입니다(M1 명세의 `display_state`).
    ///
    /// 1. 기기가 `offline`이고 세션이 `ended`·`dead`가 아니면 `unknown`입니다.
    ///    끊긴 기기의 세션을 `dead`로 바꾸지 않는다는 §6.3의 약속입니다.
    /// 2. `waiting_input`이 `idle_after` 이상 오래됐으면 `idle`입니다.
    /// 3. 아니면 저장된 상태 그대로입니다.
    pub fn derive(
        view: &SessionView,
        host_online: bool,
        now: Timestamp,
        idle_after: Duration,
    ) -> Self {
        let state = view.effective_state(now, idle_after);
        if !host_online && !matches!(state, SessionState::Ended | SessionState::Dead) {
            return Self::Unknown;
        }
        Self::from_session(state)
    }

    /// 첫 화면의 정렬 순서입니다(§7.1): 승인 대기 → 오류 → 죽음 → 작업 중 →
    /// 입력 대기 → 유휴 → 시작 → 모름. 종료는 맨 뒤입니다.
    pub fn sort_rank(self) -> u8 {
        match self {
            Self::NeedsApproval => 0,
            Self::Errored => 1,
            Self::Dead => 2,
            Self::Working => 3,
            Self::WaitingInput => 4,
            Self::Idle => 5,
            Self::Starting => 6,
            Self::Unknown => 7,
            Self::Ended => 8,
        }
    }

    /// 상태 이름입니다. JSON 키워드와 같은 소문자 스네이크 표기입니다.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Starting => "starting",
            Self::Working => "working",
            Self::NeedsApproval => "needs_approval",
            Self::WaitingInput => "waiting_input",
            Self::Idle => "idle",
            Self::Errored => "errored",
            Self::Ended => "ended",
            Self::Dead => "dead",
            Self::Unknown => "unknown",
        }
    }
}

/// `Display`은 상태 이름 그대로입니다.
impl std::fmt::Display for DisplayState {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.as_str())
    }
}

/// 이벤트를 접어 만든 세션 한 개의 현재 모습입니다.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SessionView {
    /// Claude Code 세션 id입니다.
    pub session_id: String,
    /// 이벤트로 정해진 상태입니다. `idle`과 `dead`은 여기에 반영되지 않습니다.
    pub state: SessionState,
    /// 세션 이름입니다. SessionStart의 `session_title`에서 옵니다.
    pub name: Option<String>,
    /// 마지막으로 알려진 작업 디렉터리입니다.
    pub cwd: String,
    /// SessionStart의 `model`입니다.
    pub model: Option<String>,
    /// 가장 최근 이벤트가 이름을 댄 도구입니다.
    pub last_tool: Option<String>,
    /// 마지막으로 수집된 사용자 프롬프트의 앞부분입니다.
    ///
    /// 글이 한 번도 온 적이 없으면(수집 꺼짐, 가린 경로) `null`입니다. 글 없이 온
    /// UserPromptSubmit는 앞선 값을 그대로 둡니다.
    pub last_prompt_excerpt: Option<String>,
    /// 아직 돌고 있다고 알려진 서브에이전트 수입니다. 0 아래로 내려가지 않습니다.
    pub subagents_active: u32,
    /// 지금 상태에 들어간 시각입니다.
    pub state_since: Timestamp,
    /// 마지막 이벤트의 시각입니다.
    pub last_event_at: Timestamp,
    /// 종료 사유입니다. SessionEnd의 `reason`입니다.
    pub end_reason: Option<String>,
    /// 세션을 돌리는 `claude` 프로세스의 pid입니다.
    pub claude_pid: Option<u32>,
    /// `claude_pid` 프로세스의 시작 시각입니다. JSON에서는 봉투와 같은 초 단위입니다.
    #[serde(serialize_with = "serialize_proc_start")]
    pub proc_start: Option<Timestamp>,
    /// 지금까지 적용한 이벤트 수입니다. 첫 이벤트인지 가리는 데만 씁니다.
    ///
    /// JSON에 나가지 않습니다. 저장했다가 읽을 때는 [`SessionView::from_json`]을
    /// 쓰십시오. 그러면 첫 이벤트가 아닌 것으로 맞춰집니다.
    #[serde(skip)]
    events_applied: u64,
}

/// `data`의 문자열 필드를 읽습니다. 없거나 문자열이 아니면 `None`입니다.
fn text<'a>(data: &'a serde_json::Map<String, serde_json::Value>, key: &str) -> Option<&'a str> {
    data.get(key).and_then(serde_json::Value::as_str)
}

/// 이벤트가 요구하는 상태입니다. 상태를 바꾸지 않는 이벤트는 `None`입니다.
///
/// 표에 없는 이벤트(`Stop` 제외한 나머지, `CwdChanged`, `SubagentStop`, 알 수 없는
/// 이벤트)는 상태를 바꾸지 않습니다.
fn next_state(
    event: &str,
    data: &serde_json::Map<String, serde_json::Value>,
) -> Option<SessionState> {
    use SessionState as S;
    match event {
        "SessionStart" => Some(S::Starting),
        "SessionEnd" => Some(S::Ended),
        "UserPromptSubmit" | "PreToolUse" | "PostToolUse" | "PostToolUseFailure"
        | "PermissionDenied" | "SubagentStart" | "PreCompact" | "PostCompact" => Some(S::Working),
        "PermissionRequest" => Some(S::NeedsApproval),
        "Stop" => Some(S::WaitingInput),
        "StopFailure" => Some(S::Errored),
        "Notification" => match text(data, "notification_type") {
            Some(kind) if APPROVAL_NOTIFICATIONS.contains(&kind) => Some(S::NeedsApproval),
            Some(kind) if WAITING_NOTIFICATIONS.contains(&kind) => Some(S::WaitingInput),
            _ => None,
        },
        // `SubagentStop`과 `CwdChanged`는 상태를 바꾸지 않습니다.
        _ => None,
    }
}

/// 봉투 하나를 보기에 접습니다.
///
/// - 상태는 이벤트가 바꾸는 경우에만, 그리고 **실제로 바뀔 때만** 바꿉니다.
///   `state_since`도 그때 함께 바뀝니다.
/// - `claude_pid`·`proc_start`는 봉투에 값이 있을 때만 덮어씁니다. 못 찾은
///   이벤트(`null`)가 앞서 알아낸 프로세스를 지우지 않습니다.
/// - `cwd`는 빈 문자열이 아닌 봉투로 덮어씁니다. `CwdChanged`의 새 경로가
///   여기로 들어갑니다.
/// - `last_prompt_excerpt`는 `prompt_excerpt`가 든 UserPromptSubmit로만 바뀝니다.
///   글이 없는 UserPromptSubmit는 상태만 `working`으로 바꾸고 앞선 프롬프트를
///   그대로 둡니다.
/// - `last_event_at`은 항상 봉투의 `ts`입니다.
pub fn apply(view: &mut SessionView, envelope: &Envelope) {
    if let Some(pid) = envelope.claude_pid {
        view.claude_pid = Some(pid);
        view.proc_start = envelope.proc_start;
    }
    if !envelope.cwd.is_empty() {
        view.cwd.clone_from(&envelope.cwd);
    }

    let data = &envelope.data;
    match envelope.event.as_str() {
        "SessionStart" => {
            if let Some(title) = text(data, "session_title") {
                view.name = Some(title.to_owned());
            }
            if let Some(model) = text(data, "model") {
                view.model = Some(model.to_owned());
            }
            // 이어 가기(resume)면 같은 세션 id가 다시 시작됩니다. 종료 사실과
            // 서브에이전트 수는 새로 시작합니다.
            view.end_reason = None;
            view.subagents_active = 0;
        }
        "SessionEnd" => view.end_reason = text(data, "reason").map(str::to_owned),
        "UserPromptSubmit" => {
            // 글이 없는 이벤트는 하네스가 주입한 메시지(`<task-notification>`
            // 따위), 수집 꺼짐, 가린 경로, 줄이 길어 덜어낸 경우입니다. 사람이 쓴
            // 마지막 프롬프트를 지우지 않습니다. 상태는 아래에서 `working`으로
            // 바뀝니다.
            if let Some(excerpt) = text(data, "prompt_excerpt") {
                view.last_prompt_excerpt = Some(excerpt.to_owned());
            }
        }
        "SubagentStart" => view.subagents_active = view.subagents_active.saturating_add(1),
        "SubagentStop" => view.subagents_active = view.subagents_active.saturating_sub(1),
        _ => {}
    }
    if let Some(tool) = text(data, "tool_name") {
        view.last_tool = Some(tool.to_owned());
    }

    let next = next_state(&envelope.event, data);
    let is_first = view.events_applied == 0;
    if is_first || next.is_some_and(|next| next != view.state) {
        if let Some(next) = next {
            view.state = next;
        }
        view.state_since = envelope.ts;
    }
    view.last_event_at = envelope.ts;
    view.events_applied += 1;
}

/// 세션을 `dead`으로 표시합니다.
///
/// 프로세스가 언제 사라졌는지는 알 수 없습니다. `state_since`에는 마지막으로 살아
/// 있었음이 확인된 시각(마지막 이벤트)을 둡니다. 호출자는 `ended`가 아닌 세션에만
/// 불러야 합니다.
pub fn mark_dead(view: &mut SessionView) {
    view.state = SessionState::Dead;
    view.state_since = view.last_event_at;
}

impl SessionView {
    /// 아직 이벤트가 없는 보기를 만듭니다. 상태는 `starting`입니다.
    pub fn new(session_id: impl Into<String>) -> Self {
        Self {
            session_id: session_id.into(),
            state: SessionState::Starting,
            name: None,
            cwd: String::new(),
            model: None,
            last_tool: None,
            last_prompt_excerpt: None,
            subagents_active: 0,
            state_since: Timestamp::UNIX_EPOCH,
            last_event_at: Timestamp::UNIX_EPOCH,
            end_reason: None,
            claude_pid: None,
            proc_start: None,
            events_applied: 0,
        }
    }

    /// 읽을 때의 상태입니다. `waiting_input`이 `idle_after` 이상 오래됐으면 `idle`입니다.
    pub fn effective_state(&self, now: Timestamp, idle_after: Duration) -> SessionState {
        if self.state != SessionState::WaitingInput {
            return self.state;
        }
        match self
            .state_since
            .as_offset_datetime()
            .checked_add(idle_after)
        {
            Some(deadline) if deadline <= now.as_offset_datetime() => SessionState::Idle,
            _ => self.state,
        }
    }

    /// 저장된 JSON([`Serialize`] 출력)에서 보기를 되읽습니다.
    ///
    /// 감소기 상태를 그대로 되돌려 다음 이벤트를 이어서 접을 수 있게 합니다. 이벤트
    /// 수는 JSON에 없는데, 저장된 보기는 이미 이벤트를 적용한 적이 있으므로 "첫
    /// 이벤트"가 아니게 맞춥니다. 그래야 상태가 바뀌지 않는 이벤트가 와도
    /// `state_since`가 흔들리지 않습니다.
    pub fn from_json(text: &str) -> Result<Self, serde_json::Error> {
        let mut view: Self = serde_json::from_str(text)?;
        view.events_applied = 1;
        Ok(view)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::Value;
    use serde_json::json;

    const MINUTE: i64 = 60;

    /// 유닉스 시각(초)을 [`Timestamp`]로 바꿉니다.
    fn at(secs: i64) -> Timestamp {
        Timestamp::from_unix_secs(secs).expect("valid timestamp")
    }

    /// 테스트용 봉투를 만듭니다. pid는 22380, 프로세스 시작은 epoch입니다.
    fn envelope(seq: u64, secs: i64, event: &str, data: Value) -> Envelope {
        Envelope {
            v: 1,
            provider: "claude".to_owned(),
            host: "mac-b".to_owned(),
            seq,
            ts: at(secs),
            claude_pid: Some(22_380),
            proc_start: Some(at(0)),
            parent_claude_pid: None,
            parent_proc_start: None,
            entrypoint: None,
            event: event.to_owned(),
            session_id: "s-1".to_owned(),
            cwd: "/work".to_owned(),
            data: data.as_object().cloned().unwrap_or_default(),
        }
    }

    /// 봉투를 차례로 접습니다.
    fn fold(events: &[Envelope]) -> SessionView {
        let mut view = SessionView::new("s-1");
        for event in events {
            apply(&mut view, event);
        }
        view
    }

    #[test]
    fn permission_request_post_tool_use_stop() {
        let view = fold(&[
            envelope(1, 0, "SessionStart", json!({})),
            envelope(
                2,
                1,
                "UserPromptSubmit",
                json!({"prompt_excerpt": "빌드해 줘"}),
            ),
            envelope(3, 2, "PreToolUse", json!({"tool_name": "Bash"})),
            envelope(4, 3, "PermissionRequest", json!({"tool_name": "Bash"})),
            envelope(5, 4, "PostToolUse", json!({"tool_name": "Bash"})),
            envelope(6, 5, "Stop", json!({})),
        ]);
        assert_eq!(view.state, SessionState::WaitingInput);
        assert_eq!(view.last_tool.as_deref(), Some("Bash"));
        assert_eq!(view.last_prompt_excerpt.as_deref(), Some("빌드해 줘"));
        assert_eq!(view.state_since, at(5));
        assert_eq!(view.last_event_at, at(5));

        // 중간 상태를 단계별로 확인합니다.
        let steps = [
            ("SessionStart", SessionState::Starting),
            ("UserPromptSubmit", SessionState::Working),
            ("PreToolUse", SessionState::Working),
            ("PermissionRequest", SessionState::NeedsApproval),
            ("PostToolUse", SessionState::Working),
            ("Stop", SessionState::WaitingInput),
        ];
        let mut view = SessionView::new("s-1");
        for (i, (event, expected)) in steps.iter().enumerate() {
            apply(
                &mut view,
                &envelope(i as u64 + 1, i as i64, event, json!({})),
            );
            assert_eq!(view.state, *expected, "after {event}");
        }
    }

    #[test]
    fn working_events_all_map_to_working() {
        for event in [
            "UserPromptSubmit",
            "PreToolUse",
            "PostToolUse",
            "PostToolUseFailure",
            "PermissionDenied",
            "SubagentStart",
            "PreCompact",
            "PostCompact",
        ] {
            let view = fold(&[
                envelope(1, 0, "Stop", json!({})),
                envelope(2, 1, event, json!({})),
            ]);
            assert_eq!(view.state, SessionState::Working, "after {event}");
        }
    }

    #[test]
    fn stop_failure_is_errored() {
        let view = fold(&[
            envelope(1, 0, "UserPromptSubmit", json!({})),
            envelope(2, 1, "StopFailure", json!({"error": "api_error"})),
        ]);
        assert_eq!(view.state, SessionState::Errored);
        assert_eq!(view.end_reason, None);
    }

    #[test]
    fn session_end_stores_reason() {
        let view = fold(&[
            envelope(1, 0, "Stop", json!({})),
            envelope(2, 1, "SessionEnd", json!({"reason": "exit"})),
        ]);
        assert_eq!(view.state, SessionState::Ended);
        assert_eq!(view.end_reason.as_deref(), Some("exit"));
    }

    #[test]
    fn subagent_counting_floors_at_zero() {
        let start = json!({"agent_type": "general-purpose"});
        let view = fold(&[
            envelope(1, 0, "SubagentStart", start.clone()),
            envelope(2, 1, "SubagentStart", start.clone()),
            envelope(3, 2, "SubagentStop", start.clone()),
        ]);
        assert_eq!(view.subagents_active, 1);

        let view = fold(&[
            envelope(1, 0, "SubagentStop", start.clone()),
            envelope(2, 1, "SubagentStop", start),
        ]);
        assert_eq!(view.subagents_active, 0);
    }

    #[test]
    fn subagent_stop_does_not_change_state() {
        let view = fold(&[
            envelope(1, 0, "Stop", json!({})),
            envelope(2, 1, "SubagentStop", json!({})),
        ]);
        assert_eq!(view.state, SessionState::WaitingInput);
    }

    #[test]
    fn notification_types_drive_state() {
        for kind in ["permission_prompt", "elicitation_dialog"] {
            let view = fold(&[
                envelope(1, 0, "Stop", json!({})),
                envelope(2, 1, "Notification", json!({"notification_type": kind})),
            ]);
            assert_eq!(view.state, SessionState::NeedsApproval, "{kind}");
        }
        let view = fold(&[
            envelope(1, 0, "UserPromptSubmit", json!({})),
            envelope(
                2,
                1,
                "Notification",
                json!({"notification_type": "idle_prompt"}),
            ),
        ]);
        assert_eq!(view.state, SessionState::WaitingInput);

        // 표에 없는 알림은 상태를 바꾸지 않습니다.
        let view = fold(&[
            envelope(1, 0, "UserPromptSubmit", json!({})),
            envelope(
                2,
                1,
                "Notification",
                json!({"notification_type": "auth_success"}),
            ),
        ]);
        assert_eq!(view.state, SessionState::Working);
    }

    #[test]
    fn cwd_changed_updates_cwd_without_changing_state() {
        let mut event = envelope(2, 1, "CwdChanged", json!({}));
        event.cwd = "/new/dir".to_owned();
        let view = fold(&[envelope(1, 0, "PermissionRequest", json!({})), event]);
        assert_eq!(view.state, SessionState::NeedsApproval);
        assert_eq!(view.cwd, "/new/dir");
        assert_eq!(view.state_since, at(0));
    }

    #[test]
    fn session_start_tracks_name_model_and_revives_ended_session() {
        let view = fold(&[envelope(
            1,
            0,
            "SessionStart",
            json!({"source": "startup", "model": "claude-opus-5-5", "session_title": "마케팅 포인트"}),
        )]);
        assert_eq!(view.state, SessionState::Starting);
        assert_eq!(view.name.as_deref(), Some("마케팅 포인트"));
        assert_eq!(view.model.as_deref(), Some("claude-opus-5-5"));

        // 같은 세션 id로 이어 가기(resume)하면 끝난 세션이 다시 시작합니다.
        let view = fold(&[
            envelope(
                1,
                0,
                "SessionStart",
                json!({"source": "startup", "session_title": "마케팅 포인트"}),
            ),
            envelope(2, 1, "SessionEnd", json!({"reason": "exit"})),
            envelope(3, 2, "SubagentStart", json!({})),
            envelope(4, 3, "SessionStart", json!({"source": "resume"})),
        ]);
        assert_eq!(view.state, SessionState::Starting);
        assert_eq!(view.end_reason, None);
        assert_eq!(view.subagents_active, 0);
        // `session_title`이 없는 SessionStart는 앞서 알아낸 이름을 지우지 않습니다.
        assert_eq!(view.name.as_deref(), Some("마케팅 포인트"));
    }

    #[test]
    fn idle_is_derived_at_read_time() {
        let view = fold(&[envelope(1, 0, "Stop", json!({}))]);
        let idle_after = DEFAULT_IDLE_AFTER;
        assert_eq!(
            view.effective_state(at(0), idle_after),
            SessionState::WaitingInput
        );
        assert_eq!(
            view.effective_state(at(29 * MINUTE + 59), idle_after),
            SessionState::WaitingInput
        );
        assert_eq!(
            view.effective_state(at(30 * MINUTE), idle_after),
            SessionState::Idle
        );
        assert_eq!(
            view.state,
            SessionState::WaitingInput,
            "read must not mutate"
        );

        // 작업 중인 세션은 아무리 오래돼도 idle이 아닙니다.
        let view = fold(&[envelope(1, 0, "UserPromptSubmit", json!({}))]);
        assert_eq!(
            view.effective_state(at(99 * MINUTE), idle_after),
            SessionState::Working
        );
    }

    #[test]
    fn mark_dead_sets_state_and_leaves_last_event_time() {
        let mut view = fold(&[
            envelope(1, 0, "UserPromptSubmit", json!({})),
            envelope(2, 7, "PreToolUse", json!({})),
        ]);
        mark_dead(&mut view);
        assert_eq!(view.state, SessionState::Dead);
        assert_eq!(view.state_since, at(7));
    }

    #[test]
    fn null_pid_does_not_erase_known_process() {
        let mut event = envelope(2, 1, "PreToolUse", json!({}));
        event.claude_pid = None;
        event.proc_start = None;
        let view = fold(&[envelope(1, 0, "SessionStart", json!({})), event]);
        assert_eq!(view.claude_pid, Some(22_380));
        assert_eq!(view.proc_start, Some(at(0)));

        // 새 프로세스를 알아낸 이벤트는 덮어씁니다.
        let mut moved = envelope(3, 2, "SessionStart", json!({}));
        moved.claude_pid = Some(999);
        moved.proc_start = Some(at(50));
        let view = fold(&[envelope(1, 0, "SessionStart", json!({})), moved]);
        assert_eq!(view.claude_pid, Some(999));
        assert_eq!(view.proc_start, Some(at(50)));
    }

    #[test]
    fn prompt_excerpt_survives_a_prompt_event_without_one() {
        // 턴이 끝난 뒤 하네스가 주입한 메시지가 UserPromptSubmit를 일으킵니다. 글이
        // 없는 이벤트는 앞선 프롬프트를 지우지 않고 상태만 바꿉니다.
        let view = fold(&[
            envelope(
                1,
                0,
                "UserPromptSubmit",
                json!({"prompt_excerpt": "빌드해 줘"}),
            ),
            envelope(2, 10, "Stop", json!({})),
            envelope(3, 20, "UserPromptSubmit", json!({"prompt_kind": "system"})),
        ]);
        assert_eq!(view.last_prompt_excerpt.as_deref(), Some("빌드해 줘"));
        assert_eq!(view.state, SessionState::Working);
        assert_eq!(view.state_since, at(20));
        assert_eq!(view.last_event_at, at(20));

        // 종류 표시도 없는 이벤트(수집 꺼짐, 가린 경로)도 같습니다.
        let view = fold(&[
            envelope(
                1,
                0,
                "UserPromptSubmit",
                json!({"prompt_excerpt": "빌드해 줘"}),
            ),
            envelope(2, 10, "UserPromptSubmit", json!({})),
        ]);
        assert_eq!(view.last_prompt_excerpt.as_deref(), Some("빌드해 줘"));
        assert_eq!(view.state, SessionState::Working);

        // 사람이 쓴 새 프롬프트가 오면 그것으로 바뀝니다.
        let view = fold(&[
            envelope(
                1,
                0,
                "UserPromptSubmit",
                json!({"prompt_excerpt": "빌드해 줘"}),
            ),
            envelope(2, 10, "UserPromptSubmit", json!({"prompt_kind": "system"})),
            envelope(
                3,
                20,
                "UserPromptSubmit",
                json!({"prompt_excerpt": "테스트도 돌려 줘"}),
            ),
        ]);
        assert_eq!(
            view.last_prompt_excerpt.as_deref(),
            Some("테스트도 돌려 줘")
        );

        // 글이 온 적이 없으면 그대로 `None`입니다.
        let view = fold(&[envelope(
            1,
            0,
            "UserPromptSubmit",
            json!({"prompt_kind": "system"}),
        )]);
        assert_eq!(view.last_prompt_excerpt, None);
        assert_eq!(view.state, SessionState::Working);
    }

    #[test]
    fn first_event_sets_state_even_when_it_maps_to_nothing() {
        let view = fold(&[envelope(1, 42, "SubagentStop", json!({}))]);
        assert_eq!(view.state, SessionState::Starting);
        assert_eq!(view.state_since, at(42));
        assert_eq!(view.last_event_at, at(42));
    }

    #[test]
    fn state_since_moves_only_on_real_change() {
        let view = fold(&[
            envelope(1, 0, "UserPromptSubmit", json!({})),
            envelope(2, 10, "PreToolUse", json!({})),
            envelope(3, 20, "PostToolUse", json!({})),
        ]);
        assert_eq!(view.state_since, at(0));
        assert_eq!(view.last_event_at, at(20));
    }

    #[test]
    fn unknown_event_keeps_state_and_only_refreshes_time() {
        let view = fold(&[
            envelope(1, 0, "PermissionRequest", json!({"tool_name": "Bash"})),
            envelope(2, 9, "SomeFutureEvent", json!({})),
        ]);
        assert_eq!(view.state, SessionState::NeedsApproval);
        assert_eq!(view.last_event_at, at(9));
    }

    #[test]
    fn sort_rank_follows_screen_order() {
        let order = [
            SessionState::NeedsApproval,
            SessionState::Errored,
            SessionState::Dead,
            SessionState::Working,
            SessionState::WaitingInput,
            SessionState::Idle,
            SessionState::Starting,
            SessionState::Ended,
        ];
        let mut sorted = order;
        sorted.sort_by_key(|state| state.sort_rank());
        assert_eq!(sorted, order);
    }

    #[test]
    fn state_names_are_snake_case() {
        let cases = [
            (SessionState::Starting, "starting"),
            (SessionState::Working, "working"),
            (SessionState::NeedsApproval, "needs_approval"),
            (SessionState::WaitingInput, "waiting_input"),
            (SessionState::Idle, "idle"),
            (SessionState::Errored, "errored"),
            (SessionState::Ended, "ended"),
            (SessionState::Dead, "dead"),
        ];
        for (state, name) in cases {
            assert_eq!(state.to_string(), name);
            assert_eq!(
                serde_json::to_value(state).expect("serializable"),
                json!(name)
            );
        }
    }

    #[test]
    fn session_view_serializes_timestamps_as_rfc3339() {
        let view = fold(&[envelope(1, 1_700_000_000, "Stop", json!({}))]);
        let json = serde_json::to_value(&view).expect("serializable");
        assert_eq!(json["session_id"], "s-1");
        assert_eq!(json["state"], "waiting_input");
        assert_eq!(json["state_since"], "2023-11-14T22:13:20.000Z");
        assert_eq!(json["claude_pid"], 22_380);
        assert_eq!(json["proc_start"], "1970-01-01T00:00:00Z");
        assert!(json.get("events_applied").is_none());
    }

    #[test]
    fn view_round_trips_through_json_and_keeps_folding() {
        let view = fold(&[
            envelope(
                1,
                0,
                "UserPromptSubmit",
                json!({"prompt_excerpt": "첫 프롬프트"}),
            ),
            envelope(2, 10, "PreToolUse", json!({"tool_name": "Bash"})),
        ]);
        let text = serde_json::to_string(&view).expect("serializable");
        let mut restored = SessionView::from_json(&text).expect("deserializable");
        assert_eq!(
            serde_json::to_value(&restored).expect("serializable"),
            serde_json::to_value(&view).expect("serializable"),
            "the stored view comes back unchanged"
        );

        // 되읽은 보기는 "첫 이벤트"가 아닙니다. 상태를 바꾸지 않는 이벤트를 접어도
        // `state_since`는 흔들리지 않고 이벤트 수만 늘어납니다.
        apply(
            &mut restored,
            &envelope(3, 20, "PostToolUse", json!({"tool_name": "Read"})),
        );
        assert_eq!(restored.state, SessionState::Working);
        assert_eq!(restored.state_since, at(0));
        assert_eq!(restored.last_event_at, at(20));
        assert_eq!(restored.last_tool.as_deref(), Some("Read"));
        assert_eq!(restored.last_prompt_excerpt.as_deref(), Some("첫 프롬프트"));

        // 죽은 세션으로 저장한 것도 그대로 되돌아옵니다.
        let mut dead = restored.clone();
        mark_dead(&mut dead);
        let text = serde_json::to_string(&dead).expect("serializable");
        let dead = SessionView::from_json(&text).expect("deserializable");
        assert_eq!(dead.state, SessionState::Dead);
        assert_eq!(dead.state_since, at(20));
    }

    #[test]
    fn from_json_rejects_what_it_cannot_read() {
        assert!(SessionView::from_json("not json").is_err());
        assert!(SessionView::from_json("{}").is_err(), "fields are required");
        assert!(SessionView::from_json("[]").is_err());
        let missing_pid = serde_json::to_value(fold(&[]))
            .expect("serializable")
            .to_string();
        assert!(SessionView::from_json(&missing_pid).is_ok(), "a full view");
    }

    #[test]
    fn display_state_follows_host_and_idle_rules() {
        let idle_after = DEFAULT_IDLE_AFTER;
        let working = fold(&[envelope(1, 0, "UserPromptSubmit", json!({}))]);
        let waiting = fold(&[envelope(1, 0, "Stop", json!({}))]);
        let mut dead = fold(&[envelope(1, 0, "UserPromptSubmit", json!({}))]);
        mark_dead(&mut dead);
        let ended = fold(&[envelope(1, 0, "SessionEnd", json!({"reason": "exit"}))]);

        // 기기가 연결된 동안은 저장된 상태, 그리고 오래된 입력 대기는 `idle`입니다.
        assert_eq!(
            DisplayState::derive(&working, true, at(0), idle_after),
            DisplayState::Working
        );
        assert_eq!(
            DisplayState::derive(&waiting, true, at(29 * MINUTE), idle_after),
            DisplayState::WaitingInput
        );
        assert_eq!(
            DisplayState::derive(&waiting, true, at(30 * MINUTE), idle_after),
            DisplayState::Idle
        );
        assert_eq!(
            DisplayState::derive(&ended, true, at(0), idle_after),
            DisplayState::Ended
        );
        assert_eq!(
            DisplayState::derive(&dead, true, at(0), idle_after),
            DisplayState::Dead
        );

        // 기기가 끊기면 살아 있던 세션은 `unknown`이고 `dead`로 바꾸지 않습니다(§6.3).
        assert_eq!(
            DisplayState::derive(&working, false, at(0), idle_after),
            DisplayState::Unknown
        );
        assert_eq!(
            DisplayState::derive(&waiting, false, at(99 * MINUTE), idle_after),
            DisplayState::Unknown
        );
        // 이미 끝났거나 죽은 세션은 끊겨도 그대로입니다.
        assert_eq!(
            DisplayState::derive(&ended, false, at(0), idle_after),
            DisplayState::Ended
        );
        assert_eq!(
            DisplayState::derive(&dead, false, at(0), idle_after),
            DisplayState::Dead
        );
        // 판정은 읽기만 합니다.
        assert_eq!(waiting.state, SessionState::WaitingInput);
    }

    #[test]
    fn display_state_sort_rank_follows_the_m1_screen_order() {
        let order = [
            DisplayState::NeedsApproval,
            DisplayState::Errored,
            DisplayState::Dead,
            DisplayState::Working,
            DisplayState::WaitingInput,
            DisplayState::Idle,
            DisplayState::Starting,
            DisplayState::Unknown,
            DisplayState::Ended,
        ];
        let mut sorted = order;
        sorted.sort_by_key(|state| state.sort_rank());
        assert_eq!(sorted, order);
        for state in order {
            assert_eq!(
                serde_json::to_value(state).expect("serializable"),
                json!(state.as_str())
            );
        }
        assert_eq!(DisplayState::Unknown.to_string(), "unknown");
        // 일곱 상태는 빠짐없이 화면 상태로 옮겨집니다.
        for state in [
            SessionState::Starting,
            SessionState::Working,
            SessionState::NeedsApproval,
            SessionState::WaitingInput,
            SessionState::Idle,
            SessionState::Errored,
            SessionState::Ended,
            SessionState::Dead,
        ] {
            assert_eq!(DisplayState::from_session(state).as_str(), state.as_str());
        }
    }
}

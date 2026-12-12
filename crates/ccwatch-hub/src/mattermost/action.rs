//! Mattermost 버튼·대화상자 끝점의 모양과 글 (docs/tasks/m5-3.md §3·§4).
//!
//! 어느 함수도 저장소나 네트워크를 모릅니다. 서명은 [`super::signed`]가 하고,
//! Mattermost API 호출은 [`super::status_api`]가 합니다.
//!
//! - [`Target`]·[`session_buttons`]·[`alert_button`]·[`button`]: 글에 다는 버튼 (§3)
//! - [`parse_action`]·[`parse_dialog`]: 요청 본문 해석 (§4)
//! - [`dialog_open`]: Mattermost에 보내는 대화상자 (§4.1-5)
//! - [`ephemeral`]·[`dialog_error`]·[`confirm_error`]·[`accepted`]: 200 응답

use ccwatch_core::wire::ActionKind;
use ccwatch_core::wire::short_id;
use serde::Deserialize;
use serde_json::Value;
use serde_json::json;

use crate::error::AppError;
use crate::mattermost::format as md;
use crate::notify::AlertKind;

/// 버튼이 부르는 끝점의 경로입니다.
pub(crate) const ACTION_PATH: &str = "/api/v1/mattermost/action";

/// 대화상자가 제출을 보내는 끝점의 경로입니다.
pub(crate) const DIALOG_PATH: &str = "/api/v1/mattermost/dialog";

/// 대화상자의 `callback_id`입니다.
const CALLBACK_ID: &str = "ccwatch-action";

/// 본문을 해석하지 못했을 때의 응답 글입니다. 본문을 되풀이하지 않습니다.
const BODY_ERROR: &str = "the request body is not a JSON object in the shape Mattermost sends";

/// 서명·만료·모양 검사에 실패했을 때의 글입니다 (§2).
pub(crate) const EXPIRED: &str =
    "버튼이 만료됐거나 올바르지 않습니다. /ccw show <id>로 다시 여세요.";

/// `trigger_id`가 없을 때의 글입니다 (§4.1-4).
pub(crate) const NO_TRIGGER: &str = "대화상자를 열 수 없습니다.";

/// `confirm` 칸이 세션 id 앞 8자와 다를 때의 글입니다 (§4.2-5).
const CONFIRM_ERROR: &str = "세션 id의 앞 8자를 정확히 입력해야 합니다.";

/// 버튼이 가리키는 원격 조작의 대상입니다: 종류와 세션 id 전체.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Target {
    /// 조작의 종류입니다.
    pub kind: ActionKind,
    /// 세션 id 전체입니다.
    pub session_id: String,
}

/// 세션 행(`sessions_json`이 준 것)에 달 버튼의 대상들입니다 (§3.1). 달 것이 없으면
/// 빈 목록입니다.
///
/// 살아 있는 세션에는 `kill`, 죽었거나 끝난 세션에는 `resume`입니다. 허브가 resume을
/// 받는 세션은 `dead`·`ended`뿐입니다(`Store::request_action`, M3 §2). `errored`는
/// 프로세스가 살아 있어 끝낼 수는 있지만 다시 열 수는 없으므로 `kill`만 닙니다. 달 수
/// 없는 버튼을 달면 눌렀을 때 거절 글만 나옵니다.
///
/// 진행 중인 원격 조작이 있으면 달지 않습니다. `unknown`과 모르는 상태, 세션 id가 없는
/// 행에도 달지 않습니다.
pub(crate) fn session_buttons(row: &Value) -> Vec<Target> {
    if !row["pending_action"].is_null() {
        return Vec::new();
    }
    let kinds: &[ActionKind] = match row["display_state"].as_str().unwrap_or_default() {
        "needs_approval" | "working" | "waiting_input" | "idle" | "starting" | "errored" => {
            &[ActionKind::Kill]
        }
        "dead" | "ended" => &[ActionKind::Resume],
        _ => &[],
    };
    let Some(session_id) = row["session_id"].as_str().filter(|id| !id.is_empty()) else {
        return Vec::new();
    };
    kinds
        .iter()
        .map(|&kind| Target {
            kind,
            session_id: session_id.to_owned(),
        })
        .collect()
}

/// 알림 하나에 달 버튼의 대상입니다 (§3.2). 달 것이 없으면 `None`입니다.
///
/// 죽음 알림에는 `resume`, 오류·승인 대기 알림에는 `kill`입니다. 허브가 resume을 받는
/// 세션은 `dead`·`ended`뿐이어서 오류 알림에는 `kill`입니다([`session_buttons`]와 같은
/// 규칙). 기기 알림·요약·원격 조작 실패 알림에는 달지 않습니다. 알림이 세션과 묶여
/// 있지 않으면(세션 id가 없으면) 달지 않습니다.
pub(crate) fn alert_button(kind: AlertKind, session_id: &str) -> Option<Target> {
    let kind = match kind {
        AlertKind::Dead => ActionKind::Resume,
        AlertKind::Errored | AlertKind::Approval => ActionKind::Kill,
        AlertKind::Offline | AlertKind::Online | AlertKind::Summary | AlertKind::ActionFailed => {
            return None;
        }
    };
    (!session_id.is_empty()).then(|| Target {
        kind,
        session_id: session_id.to_owned(),
    })
}

/// 글에 다는 버튼 하나입니다 (§3). `id`는 영숫자만입니다. `kill`은 `danger`,
/// `resume`은 `primary`입니다. `context`는 서명된 값입니다.
pub(crate) fn button(url: &str, context: &Value, kind: ActionKind) -> Value {
    json!({
        "id": kind.as_str(),
        "name": kind.as_str(),
        "type": "button",
        "style": if kind == ActionKind::Kill { "danger" } else { "primary" },
        "integration": { "url": url, "context": context },
    })
}

/// 버튼들을 담은 attachment 하나입니다: `{"actions":[…]}`.
pub(crate) fn attachment(actions: &[Value]) -> Value {
    json!({ "actions": actions })
}

// ---- 요청 본문 (§4) ----

/// Mattermost가 버튼 누름으로 보내는 본문입니다 (§4.1). 쓰는 세 필드만 읽습니다.
///
/// 세 필드 모두 "없을 수 있는" 값입니다. 빠진 필드는 그 다음 검사에서 거절됩니다
/// (사용자 id 없음 → 권한 없음, `context` 없음 → 만료·올바르지 않음, `trigger_id`
/// 없음 → 열 수 없음).
#[derive(Deserialize)]
pub(crate) struct ButtonRequest {
    /// 버튼을 누른 사용자의 Mattermost id입니다.
    pub user_id: Option<String>,
    /// 대화상자를 여는 데 쓰는 값입니다.
    pub trigger_id: Option<String>,
    /// 버튼에 적어 둔 서명된 값입니다. 없으면 `Null`이고, 검사에서 거절됩니다.
    #[serde(default)]
    pub context: Value,
}

/// Mattermost가 대화상자 제출로 보내는 본문입니다 (§4.2). 쓰는 필드만 읽습니다.
///
/// 같은 내용이 `data` 아래에도 한 번 더 들어 있습니다. 위쪽의 것만 읽습니다.
#[derive(Deserialize)]
pub(crate) struct DialogRequest {
    /// 요청의 종류입니다. 제출은 `dialog_submission`입니다.
    #[serde(rename = "type")]
    kind: Option<String>,
    /// 제출한 사용자의 Mattermost id입니다.
    pub user_id: Option<String>,
    /// 같은 사용자의 이름입니다. 대화상자 제출에는 보통 없습니다.
    pub user_name: Option<String>,
    /// 대화상자를 열 때 적어 둔 서명된 값입니다.
    pub state: Option<String>,
    /// 사용자가 칸에 적은 값들입니다.
    submission: Option<DialogSubmission>,
    /// 사용자가 취소했는지입니다. `notify_on_cancel`을 켠 때만 참이 옵니다.
    #[serde(default)]
    cancelled: bool,
}

/// 대화상자의 칸들입니다.
#[derive(Deserialize)]
struct DialogSubmission {
    /// 세션 id 앞 8자를 적는 칸입니다. 글이 아니어도 읽습니다(틀린 것으로 봅니다).
    #[serde(default)]
    confirm: Option<Value>,
}

impl DialogRequest {
    /// 할 일이 없는 요청인지입니다: 제출이 아니거나(`dialog_cancelled` 등) 사용자가
    /// 취소했습니다.
    pub fn is_cancelled(&self) -> bool {
        self.kind.as_deref() != Some("dialog_submission") || self.cancelled
    }

    /// `confirm` 칸에 적은 글입니다. 글이 아니거나 비어 있으면 `None`입니다.
    pub fn confirm(&self) -> Option<&str> {
        self.submission
            .as_ref()
            .and_then(|submission| submission.confirm.as_ref())
            .and_then(Value::as_str)
            .filter(|confirm| !confirm.is_empty())
    }
}

/// 버튼 요청 본문을 해석합니다. 못 읽으면 400이 될 오류입니다.
pub(crate) fn parse_action(body: &[u8]) -> Result<ButtonRequest, AppError> {
    serde_json::from_slice(body).map_err(|_| AppError::BadRequest(BODY_ERROR.to_owned()))
}

/// 대화상자 제출 본문을 해석합니다. 못 읽으면 400이 될 오류입니다.
pub(crate) fn parse_dialog(body: &[u8]) -> Result<DialogRequest, AppError> {
    serde_json::from_slice(body).map_err(|_| AppError::BadRequest(BODY_ERROR.to_owned()))
}

// ---- Mattermost에 보내는 것 (§4.1-5, §4.2) ----

/// 대화상자를 열기 위해 `POST /api/v4/actions/dialogs/open`에 보내는 본문입니다
/// (§4.1-5).
///
/// `target`은 버튼이 가리키는 대상이고 `row`는 그 세션의 지금 행입니다. 소개 글의
/// 기기·프로젝트가 행에서 나오고 1단계의 이스케이프를 씁니다. `state`는 검사를 마친
/// 버튼의 값입니다.
pub(crate) fn dialog_open(
    trigger_id: &str,
    url: &str,
    state: &str,
    target: &Target,
    row: &Value,
) -> Value {
    json!({
        "trigger_id": trigger_id,
        "url": url,
        "dialog": {
            "callback_id": CALLBACK_ID,
            "title": format!("{} 확인", target.kind),
            "submit_label": target.kind.as_str(),
            "introduction_text": md::dialog_introduction(target.kind, row),
            "elements": [{
                "display_name": "세션 id 앞 8자",
                "name": "confirm",
                "type": "text",
                "min_length": 8,
                "max_length": 8,
                "placeholder": short_id(&target.session_id),
            }],
            "state": state,
        }
    })
}

// ---- 응답 (§4) ----

/// 버튼에 대한 답입니다: 누른 사람에게만 보이는 글.
pub(crate) fn ephemeral(text: impl Into<String>) -> Value {
    json!({ "ephemeral_text": text.into() })
}

/// 대화상자 전체에 보이는 오류 글입니다.
pub(crate) fn dialog_error(text: impl Into<String>) -> Value {
    json!({ "error": text.into() })
}

/// `confirm` 칸에 보이는 오류 글입니다. 이 응답에서는 대화상자가 닫히지 않습니다.
pub(crate) fn confirm_error() -> Value {
    json!({ "errors": { "confirm": CONFIRM_ERROR } })
}

/// 할 일이 없거나 다 받았다는 뜻의 빈 객체입니다.
pub(crate) fn accepted() -> Value {
    json!({})
}

/// 대화상자를 열지 못했을 때의 글입니다. `kind`는 실패의 종류입니다(`HTTP 403`,
/// `timeout`…).
pub(crate) fn not_opened(kind: &str) -> String {
    format!("대화상자를 열지 못했습니다({kind}).")
}

#[cfg(test)]
mod tests {
    use super::*;

    const SESSION: &str = "0b1d96c1-2222-4333-8444-555566667777";
    const URL: &str = "http://100.64.0.10:7878/api/v1/mattermost/action";

    fn target(kind: ActionKind, session_id: &str) -> Target {
        Target {
            kind,
            session_id: session_id.to_owned(),
        }
    }

    /// 쓰는 열만 든 세션 행입니다.
    fn row(state: &str, extra: Value) -> Value {
        let mut row = json!({
            "session_id": SESSION,
            "host": "mac-b",
            "project": "ccwatch",
            "cwd": "/opt/repos/ccwatch",
            "display_state": state,
            "pending_action": null,
        });
        for (key, value) in extra.as_object().expect("an object") {
            row[key] = value.clone();
        }
        row
    }

    // ---- §3.1 세션 행의 버튼 ----

    #[test]
    fn a_session_gets_the_buttons_its_display_state_allows() {
        // 살아 있는 세션은 `kill`입니다. 오류 세션도 프로세스가 살아 있어 끝낼 수 있지만,
        // 허브가 resume은 죽었거나 끝난 세션에만 받으므로 `kill` 하나뿐입니다.
        for state in [
            "needs_approval",
            "working",
            "waiting_input",
            "idle",
            "starting",
            "errored",
        ] {
            assert_eq!(
                session_buttons(&row(state, json!({}))),
                vec![target(ActionKind::Kill, SESSION)],
                "{state}"
            );
        }
        for state in ["dead", "ended"] {
            assert_eq!(
                session_buttons(&row(state, json!({}))),
                vec![target(ActionKind::Resume, SESSION)],
                "{state}"
            );
        }
        // 모르는 상태에는 달지 않습니다. 확인한 죽음·오류도 같은 버튼입니다.
        for state in ["unknown", "something-new", ""] {
            assert!(
                session_buttons(&row(state, json!({}))).is_empty(),
                "{state}"
            );
        }
        assert_eq!(
            session_buttons(&row("dead", json!({"acked": true}))),
            vec![target(ActionKind::Resume, SESSION)]
        );
    }

    #[test]
    fn a_session_with_a_pending_action_or_without_an_id_gets_no_button() {
        for status in ["pending", "delivered"] {
            let pending =
                json!({"pending_action": {"action_id": "a", "kind": "kill", "status": status}});
            for state in ["working", "dead", "errored"] {
                assert!(
                    session_buttons(&row(state, pending.clone())).is_empty(),
                    "{state} · {status}"
                );
            }
        }
        // 진행 중인 조작이 없으면(`null`) 달 수 있습니다.
        assert_eq!(
            session_buttons(&row("working", json!({"pending_action": null}))),
            vec![target(ActionKind::Kill, SESSION)]
        );
        // 세션 id가 없거나 빈 행에는 달지 않습니다.
        for session_id in [Value::Null, json!(""), json!(5)] {
            let mut row = row("working", json!({}));
            row["session_id"] = session_id.clone();
            assert!(session_buttons(&row).is_empty(), "{session_id}");
        }
        // `pending_action` 열이 없는 행에는 달 수 있습니다.
        let mut no_pending = row("working", json!({}));
        no_pending
            .as_object_mut()
            .expect("an object")
            .remove("pending_action");
        assert_eq!(
            session_buttons(&no_pending),
            vec![target(ActionKind::Kill, SESSION)],
            "a missing pending_action is no pending action"
        );
    }

    // ---- §3.2 알림의 버튼 ----

    #[test]
    fn only_session_alerts_that_call_for_an_action_get_a_button() {
        // 죽은 세션만 다시 열 수 있습니다.
        assert_eq!(
            alert_button(AlertKind::Dead, SESSION),
            Some(target(ActionKind::Resume, SESSION))
        );
        // 오류 세션은 끝낼 수만 있고 승인 대기 세션은 살아 있습니다. 둘 다 `kill`입니다.
        for kind in [AlertKind::Errored, AlertKind::Approval] {
            assert_eq!(
                alert_button(kind, SESSION),
                Some(target(ActionKind::Kill, SESSION)),
                "{kind:?}"
            );
        }
        for kind in [
            AlertKind::Offline,
            AlertKind::Online,
            AlertKind::Summary,
            AlertKind::ActionFailed,
        ] {
            assert_eq!(alert_button(kind, SESSION), None, "{kind:?}");
        }
        // 알림이 세션과 묶여 있지 않으면(빈 세션 id) 달지 않습니다.
        for kind in [AlertKind::Dead, AlertKind::Errored, AlertKind::Approval] {
            assert_eq!(alert_button(kind, ""), None, "{kind:?}");
        }
    }

    // ---- §3 버튼의 모양 ----

    #[test]
    fn a_button_is_a_button_with_a_signed_context_and_an_alphanumeric_id() {
        let context = json!({"a": "kill", "s": SESSION, "exp": 1, "sig": "ab"});
        assert_eq!(
            button(URL, &context, ActionKind::Kill),
            json!({
                "id": "kill",
                "name": "kill",
                "type": "button",
                "style": "danger",
                "integration": { "url": URL, "context": context },
            })
        );
        assert_eq!(
            button(URL, &context, ActionKind::Resume),
            json!({
                "id": "resume",
                "name": "resume",
                "type": "button",
                "style": "primary",
                "integration": { "url": URL, "context": context },
            })
        );
        assert_eq!(
            attachment(&[
                button(URL, &context, ActionKind::Kill),
                button(URL, &context, ActionKind::Resume),
            ]),
            json!({
                "actions": [
                    {
                        "id": "kill",
                        "name": "kill",
                        "type": "button",
                        "style": "danger",
                        "integration": { "url": URL, "context": context },
                    },
                    {
                        "id": "resume",
                        "name": "resume",
                        "type": "button",
                        "style": "primary",
                        "integration": { "url": URL, "context": context },
                    },
                ],
            })
        );
        assert_eq!(attachment(&[]), json!({ "actions": [] }));
        assert_eq!(ACTION_PATH, "/api/v1/mattermost/action");
        assert_eq!(DIALOG_PATH, "/api/v1/mattermost/dialog");
    }

    // ---- §4.1-5 대화상자 ----

    #[test]
    fn the_dialog_asks_for_the_first_eight_characters() {
        let row = row("working", json!({"host": "my|mac", "project": "cc_watch"}));
        let state = format!("kill.{SESSION}.1796860800.abcd");
        let dialog = dialog_open(
            "tr-1",
            "http://100.64.0.10:7878/api/v1/mattermost/dialog",
            &state,
            &target(ActionKind::Kill, SESSION),
            &row,
        );
        assert_eq!(
            dialog,
            json!({
                "trigger_id": "tr-1",
                "url": "http://100.64.0.10:7878/api/v1/mattermost/dialog",
                "dialog": {
                    "callback_id": "ccwatch-action",
                    "title": "kill 확인",
                    "submit_label": "kill",
                    "introduction_text": "my\\|mac · cc\\_watch · `0b1d96c1`\n이 세션을 kill합니다. 세션 id 앞 8자를 적으세요.",
                    "elements": [{
                        "display_name": "세션 id 앞 8자",
                        "name": "confirm",
                        "type": "text",
                        "min_length": 8,
                        "max_length": 8,
                        "placeholder": "0b1d96c1",
                    }],
                    "state": state,
                },
            })
        );
        // 세션 id가 8글자보다 짧으면 그 길이 전체가 "앞 8자"입니다.
        let short = dialog_open(
            "tr",
            "http://h/d",
            "s",
            &target(ActionKind::Resume, "s1"),
            &row,
        );
        assert_eq!(short["dialog"]["elements"][0]["placeholder"], "s1");
        assert_eq!(short["dialog"]["submit_label"], "resume");
        assert_eq!(short["dialog"]["title"], "resume 확인");
        assert_eq!(CALLBACK_ID, "ccwatch-action");
    }

    // ---- §4 응답 ----

    #[test]
    fn the_replies_are_the_ones_in_the_spec() {
        assert_eq!(
            serde_json::to_string(&ephemeral("글")).expect("serializable"),
            r#"{"ephemeral_text":"글"}"#
        );
        assert_eq!(
            serde_json::to_string(&dialog_error("오류")).expect("serializable"),
            r#"{"error":"오류"}"#
        );
        assert_eq!(
            serde_json::to_string(&confirm_error()).expect("serializable"),
            r#"{"errors":{"confirm":"세션 id의 앞 8자를 정확히 입력해야 합니다."}}"#
        );
        assert_eq!(
            serde_json::to_string(&accepted()).expect("serializable"),
            "{}"
        );
        assert_eq!(
            not_opened("HTTP 403"),
            "대화상자를 열지 못했습니다(HTTP 403)."
        );
        assert_eq!(
            not_opened("timeout"),
            "대화상자를 열지 못했습니다(timeout)."
        );
        assert_eq!(
            EXPIRED,
            "버튼이 만료됐거나 올바르지 않습니다. /ccw show <id>로 다시 여세요."
        );
        assert_eq!(NO_TRIGGER, "대화상자를 열 수 없습니다.");
        assert_eq!(CONFIRM_ERROR, "세션 id의 앞 8자를 정확히 입력해야 합니다.");
    }

    // ---- §4 요청 본문 ----

    /// 오류는 글자로 바꿉니다(`AppError`는 `PartialEq`가 아닙니다).
    fn action(body: &[u8]) -> Result<ButtonRequest, String> {
        parse_action(body).map_err(|err| err.to_string())
    }

    fn dialog(body: &[u8]) -> Result<DialogRequest, String> {
        parse_dialog(body).map_err(|err| err.to_string())
    }

    #[test]
    fn a_button_request_is_read_from_its_three_fields_and_the_rest_is_ignored() {
        // Mattermost가 보내는 모양입니다. 쓰지 않는 필드가 섞여 있습니다.
        let request = action(
            br#"{"user_id":"u-1","user_name":"ops","post_id":"p1","channel_id":"c1",
                 "team_id":"t1","trigger_id":"tr-1","type":"button","data_source":"",
                 "context":{"a":"kill","s":"s1","exp":1796860800,"sig":"ab"}}"#,
        )
        .expect("a request");
        assert_eq!(request.user_id.as_deref(), Some("u-1"));
        assert_eq!(request.trigger_id.as_deref(), Some("tr-1"));
        assert_eq!(request.context["a"], "kill");
        // 빠진 필드는 `None`입니다. `context`은 `Null`입니다.
        let empty = action(b"{}").expect("an empty object");
        assert_eq!(empty.user_id, None);
        assert_eq!(empty.trigger_id, None);
        assert!(empty.context.is_null());
    }

    #[test]
    fn a_dialog_submission_is_read_and_a_cancellation_is_told_apart() {
        // Mattermost가 보내는 모양입니다. 같은 내용이 `data` 아래에도 있습니다.
        let request = dialog(
            br#"{"type":"dialog_submission","url":"http://h/d",
                 "data":{"url":"http://h/d","callback_id":"ccwatch-action","state":"st",
                          "user_id":"u-1","channel_id":"c1","team_id":"t1",
                          "submission":{"confirm":"0b1d96c1"},"cancelled":false},
                 "user_id":"u-1","channel_id":"c1","team_id":"t1",
                 "submission":{"confirm":"0b1d96c1"},"file_ids":[],
                 "callback_id":"ccwatch-action","state":"st","cancelled":false}"#,
        )
        .expect("a submission");
        assert!(!request.is_cancelled());
        assert_eq!(request.user_id.as_deref(), Some("u-1"));
        assert_eq!(request.user_name.as_deref(), None);
        assert_eq!(request.state.as_deref(), Some("st"));
        assert_eq!(request.confirm(), Some("0b1d96c1"));
        // `user_name`이 오면 읽습니다.
        let named = dialog(
            br#"{"type":"dialog_submission","user_id":"u","user_name":"ops","submission":{}}"#,
        )
        .expect("a submission");
        assert_eq!(named.user_name.as_deref(), Some("ops"));
        assert_eq!(named.confirm(), None);
        // 제출이 아닌 종류와 사용자가 취소한 제출은 할 일이 없습니다.
        for body in [
            r#"{"type":"dialog_cancelled","user_id":"u-1","state":"st","cancelled":true}"#,
            r#"{"type":"dialog_submission","user_id":"u-1","state":"st","cancelled":true}"#,
            r#"{"type":"dialog_submission","user_id":"u-1","state":"st","cancelled":true,"submission":{"confirm":"0b1d96c1"}}"#,
            r#"{"user_id":"u-1","state":"st"}"#,
            r#"{"type":"something_else","user_id":"u-1"}"#,
        ] {
            let request = dialog(body.as_bytes()).expect("readable");
            assert!(request.is_cancelled(), "{body}");
        }
        assert!(
            !dialog(br#"{"type":"dialog_submission","user_id":"u"}"#)
                .expect("readable")
                .is_cancelled()
        );
    }

    #[test]
    fn a_confirm_that_is_not_text_simply_does_not_match() {
        for confirm in [json!(1234), json!(null), json!(""), json!(["0b1d96c1"])] {
            let body =
                format!(r#"{{"type":"dialog_submission","submission":{{"confirm":{confirm}}}}}"#);
            assert_eq!(
                dialog(body.as_bytes()).expect("readable").confirm(),
                None,
                "{confirm}"
            );
        }
        for submission in [json!({}), json!({"other": "x"})] {
            let body = format!(r#"{{"type":"dialog_submission","submission":{submission}}}"#);
            assert_eq!(dialog(body.as_bytes()).expect("readable").confirm(), None);
        }
        // 칸이 아예 없어도 읽습니다. 제출이 비어 있다는 뜻입니다.
        assert_eq!(
            dialog(br#"{"type":"dialog_submission"}"#)
                .expect("readable")
                .confirm(),
            None
        );
    }

    #[test]
    fn a_body_that_cannot_be_read_is_a_400_without_its_content() {
        for body in [
            &b""[..],
            b"not json",
            b"[]",
            b"null",
            b"5",
            b"\"a string\"",
            // 글이 와야 할 자리에 다른 자료형이 있습니다.
            br#"{"user_id":5,"trigger_id":"t"}"#,
            br#"{"user_id":"u","trigger_id":["t"]}"#,
            // 같은 필드가 두 번 있습니다.
            br#"{"user_id":"SECRET-ONE","user_id":"SECRET-TWO"}"#,
        ] {
            let Err(err) = action(body) else {
                panic!("must be rejected: {body:?}");
            };
            assert_eq!(err, BODY_ERROR, "{body:?}");
        }
        for body in [
            &b""[..],
            b"{",
            b"[]",
            br#"{"type":"dialog_submission","user_id":5}"#,
            br#"{"type":"dialog_submission","state":{"a":"kill"}}"#,
            br#"{"type":"dialog_submission","type":"dialog_submission"}"#,
            br#"{"type":"dialog_submission","submission":"SECRET-ONE"}"#,
            br#"{"type":"dialog_submission","cancelled":"SECRET-ONE"}"#,
            br#"{"type":7}"#,
            br#"{"user_name":"u","user_name":"SECRET-ONE"}"#,
        ] {
            let Err(err) = dialog(body) else {
                panic!("must be rejected: {body:?}");
            };
            assert_eq!(err, BODY_ERROR, "{body:?}");
        }
        assert_eq!(
            BODY_ERROR,
            "the request body is not a JSON object in the shape Mattermost sends"
        );
    }
}

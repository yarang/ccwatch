//! Mattermost 끝점 (docs/tasks/m5.md §2, docs/tasks/m5-3.md §4).
//!
//! ```text
//! POST /api/v1/mattermost/command   `/ccw` 슬래시 명령 (명령 토큰 필요, 본문 8 KiB)
//! POST /api/v1/mattermost/action    글의 버튼          (서명된 context, 본문 8 KiB)
//! POST /api/v1/mattermost/dialog    대화상자 제출       (서명된 state, 본문 8 KiB)
//! ```
//!
//! # 보호 (슬래시 명령)
//!
//! 이 끝점에는 `X-Requested-With` 머리글을 요구하지 않습니다. 요청은 브라우저가 아니라
//! Mattermost 서버가 보내고, 토큰과 사용자 id가 대신하기 때문입니다.
//!
//! - `hub.toml`에 `[mattermost]` 표가 없으면 **404**입니다. 본문은 읽지 않습니다.
//! - 본문을 폼으로 읽지 못하면 **400**입니다. 오류 메시지에 본문을 되풀이하지
//!   않습니다(토큰이 들어 있습니다).
//! - `token`이 설정 토큰과 다르면 **401**입니다. 본문은 없는 것으로 두거나 짧은
//!   영문뿐이며, 토큰 값은 어디에도 쓰지 않습니다.
//! - 토큰은 맞지만 `user_id`가 `allowed_user_ids`에 없으면 200과 "권한이 없습니다"
//!   글입니다.
//! - 원격 조작은 웹 화면과 같은 길을 탑니다(`actions`). 허브 전체로 1분에 10건이고,
//!   세션 id 앞 8자를 직접 적어야 하고, 기기가 다시 검증합니다. 누가 요청했는지는
//!   조작마다 `requested_by`(`mattermost@<사용자 이름>`)로 이력에 남습니다.
//!
//! # 버튼과 대화상자 (M5 3단계)
//!
//! `/ccw show <접두사>`의 응답과 webhook 알림에 kill·resume 버튼이 달립니다.
//! `hub.toml`에 `[mattermost.actions]` 표가 없으면 버튼을 달지 않고 두 버튼 끝점은
//! **404**입니다.
//!
//! - 두 끝점에도 `X-Requested-With` 머리글을 요구하지 않습니다. 명령 토큰도 없습니다.
//!   버튼이 담긴 글을 본 사람이 아니면 Mattermost 서버로 하여금 이 끝점을 부르게 할
//!   수 없고, 요청의 `context`·`state`는 허브의 **서명**으로 검증되며 만료되면
//!   거절됩니다([`crate::mattermost::signed`]). 사용자는 1단계의 `allowed_user_ids`로
//!   검사합니다. 권한이 없어도 200이고 글로 알립니다.
//! - 버튼을 누르면 대화상자가 열리고 세션 id 앞 8자를 적어야 요청이 나갑니다(웹 화면과
//!   같은 오클릭 방지). 그다음은 `/ccw kill <id8>`과 같은 길입니다: 속도 제한 →
//!   `request_action` → 기기가 깨어 가져감 → 채널에 "요청" 글.
//! - 거절·속도 제한·틀린 확인 글은 모두 200이고 Mattermost가 사용자에게 보여 주는
//!   글(`error` 또는 `errors.confirm`)로 알립니다. `errors.confirm`에서는 대화상자가
//!   닫히지 않습니다.
//!
//! # 명령 오류도 200입니다
//!
//! 검사(404·400·401)를 지난 요청에 대한 응답은 늘 `200`과
//! `{"response_type":"ephemeral","text":"<마크다운>"}`입니다. 모르는 명령·틀린 id·
//! 거절도 글로 알립니다. Mattermost는 200이 아니면 사용자에게 뜻 없는 일반 오류만
//! 보여 주기 때문입니다. 글은 본인에게만 보입니다(ephemeral).
//!
//! # 시각은 읽는 사람의 시간대입니다 (M5 4단계)
//!
//! `/ccw show`의 시작 시각과 원격 조작 시각은 명령을 친 사용자의 시간대로 적습니다.
//! 시간대는 봇 토큰으로 그 사용자의 Mattermost 프로필에서 읽고 결과는 사용자별로
//! 캐시됩니다([`crate::mattermost::timezone`]). 봇 토큰이 없거나 읽지 못하면
//! `[mattermost] timezone`입니다. 조회는 토큰과 사용자 검사를 지난 뒤에만 하므로
//! `allowed_user_ids`에 든 사용자의 프로필만 읽습니다.
//!
//! 핸들러는 추출·검증·응답만 합니다. 폼과 명령의 해석은 [`crate::mattermost::command`],
//! 응답 글은 [`crate::mattermost::format`]의 순수 함수가 만들고, 버튼·대화상자의
//! 모양은 [`crate::mattermost::action`]이 만듭니다. Mattermost API 호출은 trait 뒤에
//! 있습니다([`MattermostActions::api`]).
//!
//! # `/ccw map`의 링크 (M6 4단계)
//!
//! `/ccw map`은 `GET /api/v1/map`과 같은 포함 규칙의 지금 구조를 기기별 상태 개수로
//! 적고, 웹 UI의 `#/map`·`#/timeline`으로 건 링크를 답니다. 그림은 넣지 않습니다.
//! Mattermost 서버가 tailnet 주소의 그림을 가져오지 못할 수 있어서입니다. 링크의 기본
//! 주소는 `[mattermost.actions]`의 `hub_url`이고, 그 표가 없으면 `[dist]`의
//! `public_url`입니다([`web_base_url`]). 둘 다 없으면 링크를 빼고 그 사실을 적습니다.
//! 검사와 권한은 다른 하위 명령과 같은 길입니다(토큰 → `allowed_user_ids` → 읽기).

use std::sync::Arc;
use std::time::Duration;

use axum::Json;
use axum::Router;
use axum::body::Bytes;
use axum::extract::State;
use axum::extract::rejection::BytesRejection;
use axum::http::StatusCode;
use axum::response::IntoResponse;
use axum::response::Response;
use axum::routing::post;
use ccwatch_core::envelope::Timestamp;
use ccwatch_core::wire::ActionRequest;
use ccwatch_core::wire::OperatorAction;
use ccwatch_core::wire::short_id;
use serde::Serialize;
use serde_json::Value;
use tower::ServiceBuilder;
use tower_http::limit::RequestBodyLimitLayer;
use tower_http::timeout::TimeoutLayer;

use crate::error::AppError;
use crate::error::HubError;
use crate::http::actions::RATE_LIMITED_MESSAGE;
use crate::http::actions::refusal_message;
use crate::mattermost::Failure;
use crate::mattermost::Mattermost;
use crate::mattermost::MattermostActions;
use crate::mattermost::StatusApi;
use crate::mattermost::action::ACTION_PATH;
use crate::mattermost::action::DIALOG_PATH;
use crate::mattermost::action::EXPIRED;
use crate::mattermost::action::NO_TRIGGER;
use crate::mattermost::action::Target;
use crate::mattermost::action::accepted;
use crate::mattermost::action::attachment;
use crate::mattermost::action::button;
use crate::mattermost::action::confirm_error;
use crate::mattermost::action::dialog_error;
use crate::mattermost::action::dialog_open;
use crate::mattermost::action::ephemeral;
use crate::mattermost::action::not_opened;
use crate::mattermost::action::parse_action;
use crate::mattermost::action::parse_dialog;
use crate::mattermost::action::session_buttons;
use crate::mattermost::command::Command;
use crate::mattermost::command::CommandForm;
use crate::mattermost::command::dialog_user;
use crate::mattermost::command::parse_command;
use crate::mattermost::command::parse_form;
use crate::mattermost::command::requested_by;
use crate::mattermost::format as md;
use crate::mattermost::format::Match;
use crate::notify::sink::SendFailure;
use crate::state::AppState;
use crate::store::actions::RequestOutcome;

/// 슬래시 명령 끝점의 경로입니다.
const COMMAND_PATH: &str = "/api/v1/mattermost/command";

/// Mattermost 끝점의 요청 본문 상한입니다(명세: 8 KiB).
const MAX_BODY_BYTES: usize = 8 * 1024;

/// Mattermost 끝점의 요청 하나가 끝나야 하는 시간입니다(명세: 10초).
const REQUEST_TIMEOUT: Duration = Duration::from_secs(10);

/// 받은 원격 조작을 채널에 알리는 글을 올리며 기다리는 상한입니다. 끝점의 상한 안에
/// 응답을 마칠 수 있게 [`REQUEST_TIMEOUT`]보다 짧습니다.
const ANNOUNCE_TIMEOUT: Duration = Duration::from_secs(5);

/// `[mattermost]` 표가 없을 때의 404입니다.
const COMMAND_DISABLED: &str = "no Mattermost slash command is configured";

/// `[mattermost.actions]` 표가 없을 때의 404입니다.
const ACTIONS_DISABLED: &str = "no Mattermost buttons are configured";

/// Mattermost 끝점의 라우터입니다. 세 끝점에 같은 상한(본문 8 KiB, 요청 10초)을
/// 겁니다.
pub(crate) fn router() -> Router<AppState> {
    Router::new()
        .route(COMMAND_PATH, post(command))
        .route(ACTION_PATH, post(action))
        .route(DIALOG_PATH, post(dialog))
        .layer(
            ServiceBuilder::new()
                .layer(RequestBodyLimitLayer::new(MAX_BODY_BYTES))
                .layer(TimeoutLayer::with_status_code(
                    StatusCode::REQUEST_TIMEOUT,
                    REQUEST_TIMEOUT,
                )),
        )
}

/// 슬래시 명령의 응답 본문입니다. `ephemeral`은 명령을 친 사람에게만 보이는 뜻입니다.
#[derive(Serialize)]
struct SlashResponse {
    response_type: &'static str,
    text: String,
    /// 세션 상세에 다는 버튼입니다(M5 3단계 §3.1). 달 것이 없을 때는 키 자체가 없어서
    /// 응답은 버튼이 생기기 전과 같은 두 키뿐입니다.
    #[serde(skip_serializing_if = "Option::is_none")]
    attachments: Option<[Value; 1]>,
}

/// 명령의 결과입니다: 응답 글과, 달 것이 있으면 버튼의 대상들입니다.
struct Reply {
    /// 사용자에게 보이는 마크다운 글입니다.
    text: String,
    /// 글에 달 버튼의 대상들입니다 (§3.1). 비어 있으면 달지 않습니다.
    buttons: Vec<Target>,
}

impl Reply {
    /// 버튼 없는 글입니다.
    fn plain(text: String) -> Self {
        Self {
            text,
            buttons: Vec::new(),
        }
    }
}

/// 지금의 유닉스 초입니다. 서명된 값의 만료를 셀 때 씁니다.
fn unix_now() -> i64 {
    Timestamp::now().unix_timestamp()
}

/// 명령에 대한 응답입니다: 200과 본인에게만 보이는 마크다운 글. 버튼은
/// `[mattermost.actions]`가 있고 달 것이 있을 때만 붙습니다. 서명은 응답을 만드는
/// 때부터 유효합니다.
fn respond(reply: Reply, actions: Option<&Arc<MattermostActions>>) -> Response {
    let attachments = actions
        .filter(|_| !reply.buttons.is_empty())
        .map(|actions| attachment_of(actions, &reply.buttons));
    (
        StatusCode::OK,
        Json(SlashResponse {
            response_type: "ephemeral",
            text: reply.text,
            attachments,
        }),
    )
        .into_response()
}

/// 버튼들을 담은 attachment 하나입니다: `{"actions":[…]}`.
fn attachment_of(actions: &MattermostActions, buttons: &[Target]) -> [Value; 1] {
    let now = unix_now();
    [attachment(
        &buttons
            .iter()
            .map(|target| {
                button(
                    &actions.action_url(),
                    &actions.context(target, now),
                    target.kind,
                )
            })
            .collect::<Vec<_>>(),
    )]
}

/// 검사를 지난 요청에 대한 200 응답입니다. 본문은 [`crate::mattermost::action`]의
/// 순수 함수가 만든 JSON입니다.
fn json_reply(body: Value) -> Response {
    (StatusCode::OK, Json(body)).into_response()
}

/// 버튼 설정과 그것이 속한 Mattermost 설정입니다. `[mattermost.actions]` 표가 없으면
/// `None`입니다(두 버튼 끝점은 404).
fn buttons_of(state: &AppState) -> Option<(&Mattermost, &Arc<MattermostActions>)> {
    state
        .mattermost()
        .and_then(|mattermost| Some((mattermost, mattermost.actions()?)))
}

/// `session_id`인 세션의 지금 행입니다(끝난 세션 포함). 없으면 `None`입니다. 대화상자의
/// 소개 글에 적을 기기·프로젝트를 읽는 데 씁니다.
async fn session_row(state: &AppState, session_id: String) -> Result<Option<Value>, AppError> {
    state
        .blocking(move |store| {
            let rows = store.sessions_json(Timestamp::now(), true)?;
            Ok::<_, HubError>(md::find_by_id(&rows, &session_id).cloned())
        })
        .await
}

/// `/ccw map`이 웹 UI로 건 링크의 기본 주소입니다 (M6 4단계, docs/tasks/m6.md §4).
///
/// `[mattermost.actions]`의 `hub_url`이 있으면 그것이고, 없으면 `[dist]`의
/// `public_url`입니다. 둘 다 없으면 `None`이고 그때는 링크를 걸지 않습니다. 어느
/// 쪽이든 시작할 때 `http://`·`https://`의 절대 주소인지 검사한 값입니다
/// (`[notify] ui_base_url`은 `ls`가 넘칠 때 쓰는 별도의 키라 여기서는 보지 않습니다).
fn web_base_url<'a>(state: &'a AppState, mattermost: &'a Mattermost) -> Option<&'a str> {
    mattermost
        .actions()
        .map(|actions| actions.hub_url())
        .or_else(|| state.dist().map(|dist| dist.public_url.as_str()))
}

/// `POST /api/v1/mattermost/command`: Mattermost가 보내는 `/ccw` 슬래시 명령입니다.
///
/// 순서는 명세 §2입니다. 기능 켜짐(404) → 본문(400) → 토큰(401) → 사용자(권한 없음
/// 글) → 명령 실행.
async fn command(
    State(state): State<AppState>,
    body: Result<Bytes, BytesRejection>,
) -> Result<Response, AppError> {
    // 1. 기능이 꺼져 있으면 404입니다. 본문은 읽지 않습니다.
    let Some(mattermost) = state.mattermost() else {
        return Err(AppError::NotFound(COMMAND_DISABLED.to_owned()));
    };
    // 2. 본문(상한 8 KiB)을 읽어 폼으로 해석합니다.
    let body = body?;
    let form = parse_form(&body)?;
    // 3. 토큰입니다. 없거나 달라도 같은 401이고, 토큰 값은 응답에 쓰지 않습니다.
    if !form
        .token
        .as_deref()
        .is_some_and(|token| mattermost.token_matches(token))
    {
        return Err(AppError::UnknownToken);
    }
    // 4. 쓸 수 있는 사용자인지입니다. 권한이 없어도 200입니다(아래 글로 알립니다).
    if !form
        .user_id
        .as_deref()
        .is_some_and(|user_id| mattermost.allows(user_id))
    {
        return Ok(respond(Reply::plain(md::not_allowed()), None));
    }
    // 5. 명령을 실행합니다. 버튼은 `show`의 세션 상세에만, `[mattermost.actions]`가
    //    있을 때만 달립니다.
    let reply = run(&state, mattermost, &form).await?;
    Ok(respond(reply, mattermost.actions()))
}

/// 원격 조작 요청 하나의 결과입니다.
enum Outcome {
    /// 글로 알리는 결과입니다(세션이 없음·거절·여럿).
    Text(String),
    /// 요청을 받았습니다. 그 기기를 기다리는 long-poll을 깨워야 합니다.
    Sent { text: String, host: String },
}

/// 세션 행의 `session_id`입니다. 없으면 빈 글입니다.
fn id_of(row: &Value) -> &str {
    row["session_id"].as_str().unwrap_or_default()
}

/// 명령을 실행하고 응답을 만듭니다. 저장소 읽기는 블로킹 풀에서 합니다.
async fn run(
    state: &AppState,
    mattermost: &Mattermost,
    form: &CommandForm,
) -> Result<Reply, AppError> {
    let text = form.text.as_deref().unwrap_or_default();
    match parse_command(text) {
        Command::Help => Ok(Reply::plain(md::help())),
        Command::Unknown { word } => Ok(Reply::plain(md::unknown(&word))),
        Command::List { all } => {
            // 행은 `sessions_json`이 준 그대로입니다. 표의 순서(`needs_approval` →
            // `working` → `starting` → 나머지)는 `md::list`가 정합니다.
            let now = Timestamp::now();
            let rows = state
                .blocking(move |store| store.sessions_json(now, all))
                .await?;
            Ok(Reply::plain(md::list(
                &rows,
                all,
                now,
                mattermost.ui_base_url(),
            )))
        }
        Command::Map => {
            // `GET /api/v1/map`과 같은 길입니다. `at`이 없으므로 지금의 구조이고, 끝난
            // 세션과 24시간 넘게 죽은 세션은 모델이 뺍니다. 기록 시작보다 이른 시점의
            // 오류는 `at`이 없으면 나지 않지만 다른 읽기와 같이 400으로 옮깁니다.
            //
            // 임시 실행을 접으려면(M9 2단계) 어느 세션이 누구를 띄웠는지가 있어야 하고,
            // 그것은 끝난 세션을 뺀 목록에만 있습니다. 같은 `now`로 같은 호출 안에서
            // 둘을 읽습니다. 각자 잠금을 잡아 그 사이에 상태가 바뀔 수 있지만, 그때는
            // 방금 바뀐 세션 하나가 접히지 않고 개수에 남을 뿐입니다.
            let now = Timestamp::now();
            let (snapshot, rows) = state
                .blocking(move |store| {
                    // `/ccw map`은 `md::map`이 자체 접기(`fold`)로 전체 수와 `+N`을 셉니다.
                    // 텍스트 요약에는 엣지가 쓰이지 않으므로 링크 조회는 생략합니다.
                    let snapshot = store.map_snapshot_with_links(now, None, false, true, false)?;
                    let rows = store.sessions_json(now, false)?;
                    Ok::<_, HubError>((snapshot, rows))
                })
                .await?;
            let snapshot = snapshot.map_err(AppError::from)?;
            Ok(Reply::plain(md::map(
                &snapshot,
                web_base_url(state, mattermost),
                &rows,
            )))
        }
        Command::Show { prefix } => {
            if !md::check_prefix(&prefix) {
                return Ok(Reply::plain(md::prefix_hint()));
            }
            // 시각은 명령을 친 사용자의 시간대로 적습니다(M5 4단계 §4). 프로필을 읽는 데
            // 시간이 걸릴 수 있어서, 그 뒤에 `now`를 재야 지속 시간이 맞습니다. 사용자의
            // 시간대를 알 수 없으면 대체 시간대입니다.
            let zone = mattermost.timezone_of(form.user_id.as_deref()).await;
            let now = Timestamp::now();
            // 끝난 세션을 포함한 모든 세션에서 찾습니다.
            state
                .blocking(move |store| {
                    let rows = store.sessions_json(now, true)?;
                    Ok::<_, HubError>(match md::find_by_prefix(&rows, &prefix) {
                        Match::None => Reply::plain(md::no_session()),
                        Match::Many(ids) => Reply::plain(md::ambiguous_prefix(&ids)),
                        // 버튼은 세션 상태가 허락하는 것만입니다(진행 중인 조작이 있으면
                        // 없습니다). 달지 않을 때는 응답에서 빠집니다.
                        Match::One(row) => Reply {
                            text: md::detail(row, &store.session_actions(id_of(row))?, now, &zone),
                            buttons: session_buttons(row),
                        },
                    })
                })
                .await
        }
        Command::Act { kind, id8 } => {
            // 웹 화면 요청과 같은 길과 순서입니다: 속도 제한 → 세션 찾기 → 요청.
            if !state.action_rate().admit() {
                return Ok(Reply::plain(RATE_LIMITED_MESSAGE.to_owned()));
            }
            let requested_by = requested_by(form.user_name.as_deref());
            let outcome = state
                .blocking(move |store| {
                    let now = Timestamp::now();
                    let rows = store.sessions_json(now, true)?;
                    // 인자가 세션 id의 앞 8자와 글자까지 같아야 합니다. 인자를 적는 일이
                    // 곧 웹 화면의 "앞 8자 입력" 확인입니다.
                    let row = match md::find_by_id8(&rows, &id8) {
                        Match::None => return Ok(Outcome::Text(md::no_session())),
                        Match::Many(_) => return Ok(Outcome::Text(md::ambiguous_id8())),
                        Match::One(row) => row,
                    };
                    let request = ActionRequest {
                        kind,
                        confirm: id8.clone(),
                    };
                    let outcome =
                        match store.request_action(id_of(row), &request, &requested_by, now)? {
                            RequestOutcome::NotFound => Outcome::Text(md::no_session()),
                            RequestOutcome::Refused(reason) => {
                                Outcome::Text(refusal_message(&reason, kind))
                            }
                            RequestOutcome::Created(action) => Outcome::Sent {
                                text: md::action_sent(kind, &id8, &action.host),
                                host: action.host,
                            },
                        };
                    Ok::<_, HubError>(outcome)
                })
                .await?;
            match outcome {
                Outcome::Text(text) => Ok(Reply::plain(text)),
                // 그 기기를 기다리는 long-poll을 깨워 바로 가져가게 합니다.
                Outcome::Sent { text, host } => {
                    state.wake_actions(&host);
                    Ok(Reply::plain(text))
                }
            }
        }
    }
}

/// `POST /api/v1/mattermost/action`: 글의 버튼입니다 (M5 3단계 §4.1).
///
/// 순서는 명세 §4.1입니다. 기능 켜짐(404) → 본문(400) → 사용자(권한 없음 글) →
/// `context`(거절 글) → `trigger_id` → 세션 행 → 대화상자 열기.
async fn action(
    State(state): State<AppState>,
    body: Result<Bytes, BytesRejection>,
) -> Result<Response, AppError> {
    // 1. `[mattermost.actions]` 표가 없으면 404입니다. 본문은 읽지 않습니다.
    let Some((mattermost, actions)) = buttons_of(&state) else {
        return Err(AppError::NotFound(ACTIONS_DISABLED.to_owned()));
    };
    // 2. 본문(상한 8 KiB)을 읽어 해석합니다.
    let body = body?;
    let request = parse_action(&body)?;
    // 3. 쓸 수 있는 사용자인지입니다. 권한이 없어도 200입니다.
    if !request
        .user_id
        .as_deref()
        .is_some_and(|user_id| mattermost.allows(user_id))
    {
        return Ok(json_reply(ephemeral(md::not_allowed())));
    }
    // 4. 버튼에 적어 둔 값입니다. 서명·만료·모양 어느 것이 어긋나도 같은 거절입니다.
    let Some(claim) = actions.verify_context(&request.context, unix_now()) else {
        return Ok(json_reply(ephemeral(EXPIRED)));
    };
    // 5. 대화상자를 여는 데 쓰는 값입니다.
    let Some(trigger_id) = request.trigger_id.as_deref().filter(|id| !id.is_empty()) else {
        return Ok(json_reply(ephemeral(NO_TRIGGER)));
    };
    // 6. 소개 글의 기기·프로젝트는 지금의 세션 행에서 읽습니다.
    let Some(row) = session_row(&state, claim.session_id.clone()).await? else {
        return Ok(json_reply(ephemeral(md::no_session())));
    };
    // 대화상자의 `state`는 검사한 버튼의 값입니다. 만료 시각과 서명이 같습니다.
    let request = dialog_open(
        trigger_id,
        &actions.dialog_url(),
        &actions.state(&claim),
        &claim.target(),
        &row,
    );
    match actions.api().open_dialog(&request).await {
        Ok(()) => Ok(json_reply(accepted())),
        Err(failure) => {
            // 주소·토큰이 들어가지 않는 종류만 남깁니다.
            tracing::warn!(error = %failure.describe(), "cannot open a Mattermost dialog");
            Ok(json_reply(ephemeral(not_opened(&failure.kind()))))
        }
    }
}

/// `POST /api/v1/mattermost/dialog`: 대화상자 제출입니다 (M5 3단계 §4.2).
///
/// 순서는 명세 §4.2입니다. 기능 켜짐(404) → 본문(400) → 종류(취소·다른 종류는 `{}`) →
/// 사용자 → `state` → `confirm` → 속도 제한 → 원격 조작 요청.
async fn dialog(
    State(state): State<AppState>,
    body: Result<Bytes, BytesRejection>,
) -> Result<Response, AppError> {
    // 1. `[mattermost.actions]` 표가 없으면 404입니다. 본문은 읽지 않습니다.
    let Some((mattermost, actions)) = buttons_of(&state) else {
        return Err(AppError::NotFound(ACTIONS_DISABLED.to_owned()));
    };
    // 2. 본문(상한 8 KiB)을 읽어 해석합니다.
    let body = body?;
    let request = parse_dialog(&body)?;
    // 제출이 아니거나(`dialog_cancelled` 등) 사용자가 취소했으면 할 일이 없습니다.
    if request.is_cancelled() {
        return Ok(json_reply(accepted()));
    }
    // 3. 쓸 수 있는 사용자인지입니다. 권한이 없어도 200입니다.
    if !request
        .user_id
        .as_deref()
        .is_some_and(|user_id| mattermost.allows(user_id))
    {
        return Ok(json_reply(dialog_error(md::not_allowed())));
    }
    // 4. 대화상자에 적어 둔 값입니다. 버튼과 같은 검사입니다.
    let Some(claim) =
        actions.verify_state(request.state.as_deref().unwrap_or_default(), unix_now())
    else {
        return Ok(json_reply(dialog_error(EXPIRED)));
    };
    // 5. 적은 확인 글이 세션 id의 앞 8자와 글자까지 같아야 합니다. 다르면 대화상자가
    //    닫히지 않고 칸 아래에 글이 보입니다.
    if request.confirm() != Some(short_id(&claim.session_id)) {
        return Ok(json_reply(confirm_error()));
    }
    // 6. 웹 화면과 같은 길입니다: 속도 제한 → 요청.
    if !state.action_rate().admit() {
        return Ok(json_reply(dialog_error(RATE_LIMITED_MESSAGE)));
    }
    let kind = claim.kind;
    // 대화상자 제출에는 사용자 이름이 없어 `user_id`를 정리해 씁니다. 이력과 채널 글이
    // 같은 이름을 씁니다.
    let user = dialog_user(request.user_name.as_deref(), request.user_id.as_deref());
    let requested_by = requested_by(Some(user.as_str()));
    let confirm = short_id(&claim.session_id).to_owned();
    let session_id = claim.session_id;
    let outcome = state
        .blocking(move |store| {
            store.request_action(
                &session_id,
                &ActionRequest { kind, confirm },
                &requested_by,
                Timestamp::now(),
            )
        })
        .await?;
    match outcome {
        RequestOutcome::NotFound => Ok(json_reply(dialog_error(md::no_session()))),
        RequestOutcome::Refused(reason) => {
            Ok(json_reply(dialog_error(refusal_message(&reason, kind))))
        }
        RequestOutcome::Created(action) => {
            // 그 기기를 기다리는 long-poll을 깨워 바로 가져가게 합니다.
            state.wake_actions(&action.host);
            // 조작은 이미 만들어졌습니다. 알리는 글이 실패해도 응답은 `{}` 그대로입니다.
            if let Err(failure) =
                announce(actions.api(), actions.channel_id(), &action, &user).await
            {
                tracing::warn!(
                    error = %failure.describe(),
                    "cannot announce a remote action request on the Mattermost channel"
                );
            }
            Ok(json_reply(accepted()))
        }
    }
}

/// 받은 원격 조작을 채널에 알립니다 (§4.2): `{kind} 요청: `{id8}` · {host} · {user}`.
///
/// 봇 토큰으로 일반 글을 올립니다. [`ANNOUNCE_TIMEOUT`]안에 끝나지 않으면 시간 초과로
/// 실패입니다. 실패의 종류만 돌려주고 로그는 부르는 쪽이 남깁니다(주소와 토큰이
/// 들어가지 않게).
async fn announce(
    api: &dyn StatusApi,
    channel_id: &str,
    action: &OperatorAction,
    user: &str,
) -> Result<(), Failure> {
    let message = md::action_requested(
        action.kind,
        short_id(&action.session_id),
        &action.host,
        user,
    );
    tokio::time::timeout(ANNOUNCE_TIMEOUT, api.create(channel_id, &message))
        .await
        .map_err(|_| Failure::Http(SendFailure::Timeout))?
        .map(|_post_id| ())
}

#[cfg(test)]
mod tests {
    use super::*;
    use ccwatch_core::wire::ActionKind;
    use futures_util::future::BoxFuture;
    use serde_json::json;
    use std::sync::Arc;
    use std::sync::Mutex;
    use std::sync::PoisonError;

    /// 시험용 조작 하나입니다.
    fn action() -> OperatorAction {
        OperatorAction {
            action_id: "0f0f0f0f-1111-4222-8333-444444444444".to_owned(),
            session_id: "0b1d96c1-2222-4333-8444-555566667777".to_owned(),
            host: "mac-b".to_owned(),
            kind: ActionKind::Kill,
            status: ccwatch_core::wire::ActionStatus::Pending,
            requested_at: Timestamp::from_unix_secs(1_796_774_400).expect("a time"),
            requested_by: "mattermost@ops.user_1".to_owned(),
            expires_at: Timestamp::from_unix_secs(1_796_774_460).expect("a time"),
            completed_at: None,
            result_detail: None,
            tmux_session: None,
        }
    }

    /// 가짜 API가 글 만들기에 내는 답입니다.
    #[derive(Debug, Clone, Copy)]
    enum Reply {
        /// 올렸습니다.
        Posted,
        /// 403으로 거절합니다.
        Refused,
        /// 영원히 답하지 않습니다(멈춘 서버).
        Silent,
    }

    /// 받은 글 만들기 요청을 기록하고 정해진 대로 답하는 가짜 API입니다.
    struct FakeApi {
        posts: Mutex<Vec<(String, String)>>,
        reply: Reply,
    }

    impl FakeApi {
        fn new(reply: Reply) -> Self {
            Self {
                posts: Mutex::new(Vec::new()),
                reply,
            }
        }

        /// 받은 글 만들기 요청 `(채널 id, 글)`입니다.
        fn posts(&self) -> Vec<(String, String)> {
            self.posts
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .clone()
        }
    }

    impl StatusApi for FakeApi {
        fn patch<'a>(
            &'a self,
            _post_id: &'a str,
            _message: &'a str,
        ) -> BoxFuture<'a, Result<crate::mattermost::Patch, Failure>> {
            Box::pin(async { Err(Failure::Unreadable("not used")) })
        }

        fn create<'a>(
            &'a self,
            channel_id: &'a str,
            message: &'a str,
        ) -> BoxFuture<'a, Result<String, Failure>> {
            self.posts
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .push((channel_id.to_owned(), message.to_owned()));
            Box::pin(async move {
                match self.reply {
                    Reply::Posted => Ok("post1".to_owned()),
                    Reply::Refused => Err(Failure::Http(SendFailure::Status(
                        reqwest::StatusCode::FORBIDDEN,
                    ))),
                    Reply::Silent => std::future::pending().await,
                }
            })
        }

        fn pin<'a>(&'a self, _post_id: &'a str) -> BoxFuture<'a, Result<(), Failure>> {
            Box::pin(async { Err(Failure::Unreadable("not used")) })
        }

        fn open_dialog<'a>(&'a self, _request: &'a Value) -> BoxFuture<'a, Result<(), Failure>> {
            Box::pin(async { Err(Failure::Unreadable("not used")) })
        }

        fn user_timezone<'a>(
            &'a self,
            _user_id: &'a str,
        ) -> BoxFuture<'a, Result<Option<String>, Failure>> {
            // 대화상자 시험은 사용자의 시간대를 쓰지 않습니다(`tests/mattermost_timezone.rs`).
            Box::pin(async { Err(Failure::Unreadable("not used")) })
        }
    }

    #[tokio::test(start_paused = true)]
    async fn announcing_a_remote_action_posts_to_the_channel_or_reports_the_failure() {
        // 올리면 채널 id와 글만 API로 넘어갑니다. 사용자 이름의 `_`는 이스케이프되지만
        // (`\_`) Mattermost 화면에는 `_`로 보입니다.
        let api = Arc::new(FakeApi::new(Reply::Posted));
        announce(
            api.as_ref(),
            "chan01example0000000000001",
            &action(),
            "ops.user_1",
        )
        .await
        .expect("posted");
        assert_eq!(
            api.posts(),
            [(
                "chan01example0000000000001".to_owned(),
                "kill 요청: `0b1d96c1` · mac-b · ops.user\\_1".to_owned()
            )]
        );

        // Mattermost가 거절하면 그 상태 코드의 실패입니다.
        let api = Arc::new(FakeApi::new(Reply::Refused));
        let failure = announce(api.as_ref(), "c", &action(), "u")
            .await
            .expect_err("refused");
        assert!(
            matches!(
                failure,
                Failure::Http(SendFailure::Status(reqwest::StatusCode::FORBIDDEN))
            ),
            "{failure:?}"
        );
        assert_eq!(failure.kind(), "HTTP 403");

        // 답하지 않는 서버를 끝점의 상한까지 기다리다 시간 초과로 끝냅니다.
        let action = action();
        let api = Arc::new(FakeApi::new(Reply::Silent));
        let announcing = announce(api.as_ref(), "c", &action, "u");
        tokio::pin!(announcing);
        assert!(
            tokio::time::timeout(
                ANNOUNCE_TIMEOUT - Duration::from_secs(1),
                announcing.as_mut()
            )
            .await
            .is_err(),
            "still waiting one second before the cap"
        );
        let failure = tokio::time::timeout(ANNOUNCE_TIMEOUT, announcing)
            .await
            .expect("the announcement gives up at the cap")
            .expect_err("timed out");
        assert!(
            matches!(failure, Failure::Http(SendFailure::Timeout)),
            "{failure:?}"
        );
        assert_eq!(failure.kind(), "timeout");
        assert_eq!(api.posts().len(), 1, "the request was made once");
    }

    #[test]
    fn the_limits_follow_the_spec() {
        assert_eq!(MAX_BODY_BYTES, 8 * 1024);
        assert_eq!(REQUEST_TIMEOUT, Duration::from_secs(10));
        assert!(
            ANNOUNCE_TIMEOUT < REQUEST_TIMEOUT,
            "the announcement must not outlast the request"
        );
        // 응답 본문은 버튼이 없을 때 명세의 두 키만 담고 늘 `ephemeral`입니다.
        let body = serde_json::to_string(&SlashResponse {
            response_type: "ephemeral",
            text: "진행 중인 세션이 없습니다.".to_owned(),
            attachments: None,
        })
        .expect("serializable");
        assert_eq!(
            body,
            r#"{"response_type":"ephemeral","text":"진행 중인 세션이 없습니다."}"#
        );
        // 버튼이 있으면 `attachments`가 셋째 키입니다.
        let body = serde_json::to_string(&SlashResponse {
            response_type: "ephemeral",
            text: "- 상태: 🔵 작업 중".to_owned(),
            attachments: Some([json!({ "actions": [{ "id": "kill" }] })]),
        })
        .expect("serializable");
        assert_eq!(
            body,
            r#"{"response_type":"ephemeral","text":"- 상태: 🔵 작업 중","attachments":[{"actions":[{"id":"kill"}]}]}"#
        );
        assert_eq!(
            RATE_LIMITED_MESSAGE,
            "원격 조작 요청이 너무 잦습니다. 1분 뒤 다시 시도해 주세요."
        );
    }
}

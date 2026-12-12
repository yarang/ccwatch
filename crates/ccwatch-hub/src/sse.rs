//! 서버에서 보내는 이벤트(SSE) 스트림 (M1 명세 4번).
//!
//! `GET /api/v1/stream`은 `tokio::sync::broadcast` 채널을 그대로 흘려 보냅니다.
//!
//! - 이벤트 `host`, `session`: data는 목록 엔드포인트의 한 행과 같은 JSON입니다.
//! - 이벤트 `action`: 원격 조작의 상태가 바뀌었습니다(M3). data는 세션 상세의
//!   `actions[]` 한 항목과 같은 JSON이고 nonce는 없습니다.
//! - 이벤트 `activity`: 흐름 보기의 항목 하나가 생겼습니다(M7 §1.2). data는 항목에
//!   그 세션의 현재 제목과 프로젝트를 더한 JSON입니다. ingest가 봉투를 저장해
//!   커밋한 뒤에 봉투(=`seq`) 차례로 나갑니다. 화면은 `GET /api/v1/activity`로 읽은
//!   것과 같은 항목으로 그립니다.
//! - 이벤트 `ready`: 접속하면 바로 한 번. data는 `{"server_time": …}`입니다.
//! - 이벤트 `reset`: 클라이언트가 뒤처져 메시지를 놓쳤거나, 보관 기간이 지나
//!   무언가 지워졌습니다. data는 `{"reason": …}`입니다. 목록을 다시 읽어야 합니다.
//! - 15초마다 주석(`: keep-alive`)을 보내 연결이 죽지 않게 합니다.
//!
//! 뒤처진 클라이언트는 **버립니다.** 채널은 고정된 크기라, 읽는 속도가 느린
//! 클라이언트 때문에 모든 이벤트를 무한히 쌓아 둘 수는 없습니다. 놓친 클라이언트는
//! `reset`을 받고 접속이 끊기며, 다시 접속해서 목록을 다시 읽습니다.

use std::convert::Infallible;
use std::time::Duration;

use axum::response::IntoResponse;
use axum::response::sse::Event;
use axum::response::sse::KeepAlive;
use axum::response::sse::Sse;
use ccwatch_core::envelope::Timestamp;
use futures_util::stream::unfold;

use crate::activity::ActivityEvent;
use serde_json::Value;
use tokio::sync::broadcast;
use tokio::sync::watch;

/// 기기 행이 바뀌었다는 이벤트의 이름입니다.
pub const EVENT_HOST: &str = "host";

/// 세션 행이 바뀌었다는 이벤트의 이름입니다.
pub const EVENT_SESSION: &str = "session";

/// 원격 조작의 상태가 바뀌었다는 이벤트의 이름입니다(M3).
pub const EVENT_ACTION: &str = "action";

/// 흐름 보기의 항목이 생겼다는 이벤트의 이름입니다(M7 §1.2).
pub const EVENT_ACTIVITY: &str = "activity";

/// 접속 직후 허브의 시각을 알리는 이벤트의 이름입니다.
pub const EVENT_READY: &str = "ready";

/// 목록을 다시 읽어야 한다는 이벤트의 이름입니다.
pub const EVENT_RESET: &str = "reset";

/// keep-alive 주석의 주기입니다(명세: 15초).
pub const KEEP_ALIVE: Duration = Duration::from_secs(15);

/// 채널이 한 번에 담아 두는 메시지 수입니다.
///
/// 이벤트 묶음 하나가 수백 개 세션을 바꿀 수 있으니 한 묶음쯤은 담깁니다.
pub const CHANNEL_CAPACITY: usize = 1024;

/// SSE로 보내는 메시지 하나입니다.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SseMessage {
    /// 브라우저의 `addEventListener`에 쓰는 이름입니다.
    pub event: &'static str,
    /// JSON 문자열입니다.
    pub data: String,
}

impl SseMessage {
    /// 이벤트 이름과 JSON 데이터로 메시지를 만듭니다.
    pub fn new(event: &'static str, data: Value) -> Self {
        Self {
            event,
            data: data.to_string(),
        }
    }

    /// `host` 이벤트입니다. `json`은 `GET /api/v1/hosts`의 한 행입니다.
    pub fn host(json: &Value) -> Self {
        Self::new(EVENT_HOST, json.clone())
    }

    /// `session` 이벤트입니다. `json`은 `GET /api/v1/sessions`의 한 행입니다.
    pub fn session(json: &Value) -> Self {
        Self::new(EVENT_SESSION, json.clone())
    }

    /// `action` 이벤트입니다(M3). `action`은 화면용 조작 JSON입니다(nonce 없음).
    pub fn action(action: &ccwatch_core::wire::OperatorAction) -> Self {
        Self {
            event: EVENT_ACTION,
            data: serde_json::to_string(action).unwrap_or_else(|_| {
                // `OperatorAction`은 문자열·시각·열거형만 들어 있어 직렬화에 실패할 수
                // 없습니다. 실패하면 빈 객체를 보내 화면이 다시 읽게 합니다.
                "{}".to_owned()
            }),
        }
    }

    /// `activity` 이벤트입니다(M7 §1.2). data는 [`ActivityEvent::to_json`] 그대로입니다.
    pub fn activity(event: &ActivityEvent) -> Self {
        Self {
            event: EVENT_ACTIVITY,
            data: event.to_json().to_string(),
        }
    }

    /// 접속 직후에 보내는 `ready` 이벤트입니다. 허브의 시각을 싣습니다.
    pub fn ready(server_time: Timestamp) -> Self {
        Self::new(
            EVENT_READY,
            serde_json::json!({ "server_time": server_time.to_string() }),
        )
    }

    /// 뒤처진 클라이언트에게 보내는 `reset` 이벤트입니다. 이것을 보낸 뒤 접속을
    /// 끊습니다.
    pub fn lagged(skipped: u64) -> Self {
        Self::new(
            EVENT_RESET,
            serde_json::json!({ "reason": "lagged", "skipped": skipped }),
        )
    }

    /// 보관 기간이 지나 무언가 지워졌음을 알리는 `reset` 이벤트입니다.
    pub fn retained() -> Self {
        Self::new(EVENT_RESET, serde_json::json!({ "reason": "retained" }))
    }

    /// SSE 이벤트로 바꿉니다. JSON에는 줄바꿈이 없으므로 `data:` 한 줄입니다.
    fn into_event(self) -> Event {
        Event::default().event(self.event).data(self.data)
    }
}

/// 스트림의 한 단계가 남기는 상태입니다.
struct StreamState {
    receiver: broadcast::Receiver<SseMessage>,
    shutdown: watch::Receiver<bool>,
    /// 접속 직후에 딱 한 번 보내는 이벤트입니다.
    first: Option<SseMessage>,
    /// 끝내기로 했는지입니다. `reset`을 보낸 뒤 참입니다.
    done: bool,
}

/// 브로드캐스트 채널을 SSE 응답으로 바꿉니다.
///
/// `shutdown`이 신호를 보내면(또는 송신자가 사라지면) 스트림을 끝냅니다. 허브를
/// 내릴 때 SSE 연결이 열려 있어도 우아한 종료가 끝나야 하기 때문입니다.
pub(crate) fn response(
    receiver: broadcast::Receiver<SseMessage>,
    shutdown: watch::Receiver<bool>,
    now: Timestamp,
) -> impl IntoResponse {
    let state = StreamState {
        receiver,
        shutdown,
        first: Some(SseMessage::ready(now)),
        done: false,
    };
    Sse::new(unfold(state, next_event))
        .keep_alive(KeepAlive::new().interval(KEEP_ALIVE).text("keep-alive"))
}

/// 스트림의 한 단계입니다. 다음 이벤트와 남은 상태를 돌려줍니다. `None`이면
/// 스트림이 끝납니다.
///
/// 종료 신호를 먼저 봅니다(`biased`). 종료 뒤에 채널에 남은 메시지를 마저 흘려
/// 보내지 않습니다. 클라이언트는 다시 접속해서 목록을 읽습니다.
async fn next_event(mut state: StreamState) -> Option<(Result<Event, Infallible>, StreamState)> {
    if let Some(first) = state.first.take() {
        return Some((Ok(first.into_event()), state));
    }
    if state.done {
        return None;
    }
    tokio::select! {
        biased;
        _ = state.shutdown.changed() => None,
        received = state.receiver.recv() => match received {
            Ok(message) => Some((Ok(message.into_event()), state)),
            Err(broadcast::error::RecvError::Lagged(skipped)) => {
                // 놓친 메시지가 있습니다. 사실을 알리고 스트림을 끝냅니다.
                state.done = true;
                Some((Ok(SseMessage::lagged(skipped).into_event()), state))
            }
            Err(broadcast::error::RecvError::Closed) => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use futures_util::StreamExt;
    use futures_util::stream::Stream;
    use tokio::sync::broadcast;

    /// 이벤트의 Debug 출력은 SSE 선 포맷의 **바이트 문자열**입니다.
    ///
    /// 바이트 문자열에서 따옴표는 `\"`로, 줄바꿈은 `\n`(글자 두 개)으로
    /// 표시됩니다. 그래서 기대하는 조각도 같은 규칙으로 감쌉니다([`escaped`]).
    fn render(event: Result<Event, Infallible>) -> String {
        match event {
            Ok(event) => format!("{event:?}"),
            Err(never) => match never {},
        }
    }

    /// 바이트 문자열의 Debug 표기에서 찾을 조각을 만듭니다.
    fn escaped(text: &str) -> String {
        text.replace('\\', "\\\\").replace('"', "\\\"")
    }

    /// `render` 결과가 `event: <name>`과 `data: <json>`을 담는지 확인합니다.
    fn assert_event(rendered: &str, event: &str, json: serde_json::Value) {
        assert!(rendered.contains(&format!("event: {event}")), "{rendered}");
        let needle = escaped(&format!("data: {}", json));
        assert!(rendered.contains(&needle), "want {needle} in {rendered}");
    }

    type Item = Result<Event, Infallible>;

    /// 테스트용 스트림입니다. `response`와 같은 상태에서 시작합니다.
    /// `unfold` 스트림은 `Unpin`이 아니라 부르는 쪽에서 고정(`pin!`)합니다.
    fn stream(
        receiver: broadcast::Receiver<SseMessage>,
        shutdown: watch::Receiver<bool>,
    ) -> impl Stream<Item = Item> {
        unfold(
            StreamState {
                receiver,
                shutdown,
                first: Some(SseMessage::ready(Timestamp::UNIX_EPOCH)),
                done: false,
            },
            next_event,
        )
    }

    /// 다음 이벤트를 기다립니다. 스트림이 끝났으면 `None`입니다.
    async fn next<S: Stream<Item = Item>>(stream: &mut std::pin::Pin<&mut S>) -> Option<Item> {
        StreamExt::next(stream).await
    }

    /// 채널에 아무것도 없을 때 스트림이 기다리는지 확인합니다.
    ///
    /// `start_paused` 런타임에서는 모든 작업이 쉬고 있으면 시계가 바로 흘러,
    /// 50밀리초를 기다리지 않습니다.
    async fn expect_pending<S: Stream<Item = Item>>(stream: &mut std::pin::Pin<&mut S>) {
        assert!(
            tokio::time::timeout(Duration::from_millis(50), stream.next())
                .await
                .is_err(),
            "the stream must wait for a message"
        );
    }

    #[test]
    fn messages_carry_the_list_row_json() {
        let row = serde_json::json!({"session_id": "s", "state": "working"});
        assert_eq!(
            SseMessage::session(&row),
            SseMessage {
                event: "session",
                data: r#"{"session_id":"s","state":"working"}"#.to_owned()
            }
        );
        assert_eq!(SseMessage::host(&row).event, "host");
        // 흐름 보기의 항목(M7)은 항목에 제목·프로젝트를 더한 JSON 한 줄입니다.
        let item = crate::activity::activity_item(crate::activity::EventRef {
            at: Timestamp::UNIX_EPOCH,
            seq: 812,
            session_id: "caafa479-2eb5-46ea-a355-7cb7625fe2e2",
            host: "mac-a",
            event: "UserPromptSubmit",
            data: None,
        })
        .expect("an item");
        let activity = SseMessage::activity(&ActivityEvent::new(
            item,
            Some("타임라인 제목 표시"),
            None,
            Some("~/working/tools/ccwatch"),
        ));
        assert_eq!(activity.event, EVENT_ACTIVITY);
        assert_eq!(
            activity.data,
            r#"{"at":"1970-01-01T00:00:00.000Z","seq":812,"session_id":"caafa479-2eb5-46ea-a355-7cb7625fe2e2","host":"mac-a","kind":"user","title":"타임라인 제목 표시","project":"~/working/tools/ccwatch"}"#
        );
        assert_eq!(
            SseMessage::ready(Timestamp::UNIX_EPOCH).data,
            r#"{"server_time":"1970-01-01T00:00:00.000Z"}"#
        );
        assert_eq!(
            SseMessage::lagged(3).data,
            r#"{"reason":"lagged","skipped":3}"#
        );
        assert_eq!(SseMessage::retained().data, r#"{"reason":"retained"}"#);
        assert_eq!(KEEP_ALIVE, Duration::from_secs(15));
    }

    #[tokio::test(start_paused = true)]
    async fn the_stream_relays_messages_then_ends_on_shutdown() {
        let (tx, rx) = broadcast::channel(CHANNEL_CAPACITY);
        let (shutdown_tx, shutdown_rx) = watch::channel(false);
        let mut stream = std::pin::pin!(stream(rx, shutdown_rx));

        // 접속하면 먼저 `ready`가 SSE 포맷으로 나갑니다.
        let first = render(next(&mut stream).await.expect("an event"));
        assert_event(
            &first,
            "ready",
            serde_json::json!({ "server_time": "1970-01-01T00:00:00.000Z" }),
        );
        expect_pending(&mut stream).await;

        tx.send(SseMessage::session(&serde_json::json!({"seq": 1})))
            .expect("a receiver");
        tx.send(SseMessage::host(&serde_json::json!({"name": "mac-b"})))
            .expect("a receiver");
        let second = render(next(&mut stream).await.expect("an event"));
        assert_event(&second, "session", serde_json::json!({"seq": 1}));
        let third = render(next(&mut stream).await.expect("an event"));
        assert_event(&third, "host", serde_json::json!({"name": "mac-b"}));
        expect_pending(&mut stream).await;

        // 종료 신호가 오면 스트림이 끝납니다. (`unfold`는 끝난 뒤 다시 폴링하지
        // 않는 계약이라, 끝났음을 한 번만 확인합니다.)
        shutdown_tx.send(true).expect("send");
        assert!(next(&mut stream).await.is_none(), "the stream must end");
    }

    #[tokio::test]
    async fn a_dropped_shutdown_sender_also_ends_the_stream() {
        let (_tx, rx) = broadcast::channel(4);
        let (shutdown_tx, shutdown_rx) = watch::channel(false);
        let mut stream = std::pin::pin!(stream(rx, shutdown_rx));
        let _ = next(&mut stream).await;
        drop(shutdown_tx);
        assert!(next(&mut stream).await.is_none());
    }

    #[tokio::test]
    async fn shutdown_wins_over_a_message_that_is_already_queued() {
        let (tx, rx) = broadcast::channel(4);
        let (shutdown_tx, shutdown_rx) = watch::channel(false);
        let mut stream = std::pin::pin!(stream(rx, shutdown_rx));
        let _ = next(&mut stream).await;
        tx.send(SseMessage::retained()).expect("a receiver");
        shutdown_tx.send(true).expect("send");
        assert!(
            next(&mut stream).await.is_none(),
            "no message is delivered after shutdown"
        );
    }

    #[tokio::test]
    async fn a_lagged_receiver_gets_reset_once_and_then_the_stream_ends() {
        let (tx, rx) = broadcast::channel(2);
        let (_shutdown_tx, shutdown_rx) = watch::channel(false);
        let mut stream = std::pin::pin!(stream(rx, shutdown_rx));
        let _ = next(&mut stream).await;

        // 수신자가 읽지 않는 사이 채널을 넘치게 합니다.
        for index in 0..5 {
            tx.send(SseMessage::session(&serde_json::json!({ "i": index })))
                .expect("a receiver");
        }
        let reset = render(next(&mut stream).await.expect("the reset event"));
        // 채널 크기가 2라 다섯 개 중 세 개를 놓쳤습니다.
        assert_event(
            &reset,
            "reset",
            serde_json::json!({ "reason": "lagged", "skipped": 3 }),
        );
        assert!(
            next(&mut stream).await.is_none(),
            "the stream ends right after reset"
        );
    }

    #[tokio::test]
    async fn a_closed_channel_ends_the_stream() {
        let (tx, rx) = broadcast::channel(2);
        let (_shutdown_tx, shutdown_rx) = watch::channel(false);
        let mut stream = std::pin::pin!(stream(rx, shutdown_rx));
        let _ = next(&mut stream).await;
        drop(tx);
        assert!(next(&mut stream).await.is_none());
    }
}

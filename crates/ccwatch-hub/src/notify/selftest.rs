//! `ccwatch hub notify-test`: 모든 sink에 시험 메시지를 한 건씩 보냅니다.
//!
//! 설정이 맞는지 설치 자리에서 확인하는 명령입니다. 알림 기록(`notifications`표)에는
//! 아무것도 넣지 않습니다. 결과는 sink마다 한 줄이며 주소는 쓰지 않습니다.

use futures_util::future::join_all;

use crate::config::HubConfig;
use crate::error::HubConfigError;
use crate::notify::config::Notify;
use crate::notify::sink::Outgoing;
use crate::notify::sink::Priority;
use crate::notify::sink::SEND_TIMEOUT;
use crate::notify::sink::SendFailure;

/// 시험 메시지의 제목(= 첫 줄)입니다.
pub const TEST_TITLE: &str = "ccwatch 알림 시험";

/// sink 하나의 시험 결과입니다. 주소와 토큰은 들어 있지 않습니다.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SinkReport {
    /// 몇 번째 sink인지(1부터)입니다.
    pub index: usize,
    /// 종류입니다(`ntfy` 또는 `webhook`).
    pub kind: &'static str,
    /// 보내기 결과입니다.
    pub result: Result<(), SendFailure>,
}

impl SinkReport {
    /// 보냈으면 참입니다.
    pub fn is_ok(&self) -> bool {
        self.result.is_ok()
    }

    /// 주소 없이 쓴 한 줄입니다. 예: `sink 1 (ntfy): OK`.
    pub fn line(&self) -> String {
        match &self.result {
            Ok(()) => format!("sink {} ({}): OK", self.index, self.kind),
            Err(failure) => format!(
                "sink {} ({}): failed — {}",
                self.index,
                self.kind,
                failure.describe()
            ),
        }
    }
}

/// `ccwatch hub notify-test`의 끝점입니다.
///
/// 설정의 `[notify]`를 읽고(비밀 파일의 권한도 여기서 확인합니다) 모든 sink로 시험
/// 메시지를 한 건씩 보낸 뒤 sink마다 결과를 돌려줍니다. 알림이 꺼져 있거나 sink가
/// 없으면 오류입니다.
///
/// 짧게 끝나는 명령이라 자신의 현재 스레드 런타임을 만들어 씁니다.
pub fn run_test(config: &HubConfig) -> Result<Vec<SinkReport>, HubConfigError> {
    let Some(notify_config) = config.notify.as_ref() else {
        return Err(HubConfigError::Notify(
            "there is no [notify] table; notifications are off, so there is nothing to test"
                .to_owned(),
        ));
    };
    let notify = notify_config.resolve()?;
    if notify.sinks.is_empty() {
        return Err(HubConfigError::Notify(
            "there are no [[notify.sinks]] entries; there is nothing to test with".to_owned(),
        ));
    }
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(|_| HubConfigError::Notify("cannot start the async runtime".to_owned()))?;
    Ok(runtime.block_on(send_test(&notify)))
}

/// 시험 메시지의 글입니다.
fn test_text() -> String {
    format!("{TEST_TITLE}\n이 메시지는 `ccwatch hub notify-test`가 보냈습니다.")
}

/// 모든 sink에 시험 메시지를 한 건씩 동시에 보내고 sink마다 결과를 돌려줍니다.
///
/// 한 sink가 늦어도 다른 sink를 기다리지 않습니다. 각 보내기는 [`SEND_TIMEOUT`] 안에
/// 끝납니다.
pub async fn send_test(notify: &Notify) -> Vec<SinkReport> {
    let text = test_text();
    let message = Outgoing {
        title: TEST_TITLE,
        text: &text,
        priority: Priority::Default,
        tags: None,
        click: None,
        // 시험 메시지에는 버튼이 없습니다.
        actions: None,
    };
    let http = match reqwest::Client::builder().timeout(SEND_TIMEOUT).build() {
        Ok(http) => Some(http),
        Err(err) => {
            tracing::error!(
                error = %SendFailure::from(err).describe(),
                "cannot build the HTTP client for the notification test"
            );
            None
        }
    };
    let message_ref = &message;
    let sends = notify.sinks.iter().enumerate().map(|(index, sink)| {
        // 클라이언트는 sink마다 복제해 씁니다. `reqwest::Client`은 복제해도 연결을
        // 함께 씁니다.
        let http = http.clone();
        async move {
            let result = match &http {
                Some(http) => sink.send(http, message_ref).await,
                // 클라이언트를 만들지 못했으면 모든 sink가 같은 이유로 실패합니다.
                None => Err(SendFailure::Builder),
            };
            SinkReport {
                index: index + 1,
                kind: sink.kind(),
                result,
            }
        }
    });
    join_all(sends).await
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    use crate::notify::sink::Sink;

    #[test]
    fn report_lines_name_the_sink_but_never_a_url() {
        let ok = SinkReport {
            index: 1,
            kind: "ntfy",
            result: Ok(()),
        };
        assert!(ok.is_ok());
        assert_eq!(ok.line(), "sink 1 (ntfy): OK");
        let failed = SinkReport {
            index: 2,
            kind: "webhook",
            result: Err(SendFailure::Status(
                reqwest::StatusCode::INTERNAL_SERVER_ERROR,
            )),
        };
        assert!(!failed.is_ok());
        assert_eq!(
            failed.line(),
            "sink 2 (webhook): failed — HTTP 500 Internal Server Error"
        );
        assert_eq!(SEND_TIMEOUT, Duration::from_secs(10));
    }

    #[tokio::test]
    async fn no_sinks_means_nothing_to_report() {
        let notify = Notify {
            ui_base_url: None,
            approval_after: time::Duration::seconds(300),
            recovery: false,
            max_per_10m: 20,
            headless: false,
            sinks: Vec::new(),
        };
        assert!(send_test(&notify).await.is_empty());
    }

    #[tokio::test]
    async fn an_unreachable_sink_is_reported_as_a_connection_failure() {
        // 포트 1은 버려진 서비스 포트라 루프백에서도 연결이 거절됩니다. 다른 네트워크는
        // 쓰지 않습니다.
        let notify = Notify {
            ui_base_url: None,
            approval_after: time::Duration::seconds(300),
            recovery: false,
            max_per_10m: 20,
            headless: false,
            sinks: vec![Sink::webhook(
                reqwest::Url::parse("http://127.0.0.1:1/hooks/SECRET-PATH").expect("url"),
                "ccwatch".to_owned(),
                false,
            )],
        };
        let reports = send_test(&notify).await;
        assert_eq!(reports.len(), 1);
        assert_eq!(reports[0].index, 1);
        assert_eq!(reports[0].kind, "webhook");
        // 아무도 듣지 않는 포트라 연결이 거절됩니다. 사막에서 연결이 매달리면
        // 시간 초과로 끝나는데, 어느 쪽이든 주소는 새지 않습니다.
        assert!(
            matches!(
                reports[0].result,
                Err(SendFailure::Connect | SendFailure::Timeout)
            ),
            "{reports:?}"
        );
        let line = reports[0].line();
        assert!(line.starts_with("sink 1 (webhook): failed — "), "{line}");
        assert!(!line.contains("SECRET"), "{line}");
        assert!(!line.contains("127.0.0.1"), "{line}");
    }
}

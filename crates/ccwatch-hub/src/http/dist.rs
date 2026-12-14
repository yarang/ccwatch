//! 설치 스크립트와 실행 파일을 내보내는 끝점 (docs/tasks/m4.md §2).
//!
//! ```text
//! GET /install.sh            설치 스크립트   text/x-shellscript
//! GET /dist/SHA256SUMS       체크섬 파일     application/octet-stream
//! GET /dist/ccwatch-<대상>   실행 파일       application/octet-stream
//! ```
//!
//! - `hub.toml`에 `[dist]` 표가 없으면 셋 다 **404**입니다.
//! - 이름은 [`crate::dist::file_path`]가 허용 목록과 맞춰 본 뒤에만 경로가 됩니다.
//!   그 밖의 이름은 무엇이든 404입니다(디렉터리 순회 시도 포함).
//! - 실행 파일은 **스트리밍**합니다. 파일 크기에 상한을 두지 않습니다. 체크섬
//!   파일과 스크립트는 작아서 한 번에 만듭니다.
//! - 인증은 없습니다. 첫 설치의 한 줄은 토큰이 없는 상태에서 시작하고, 내보내는
//!   것에는 비밀이 없습니다. 화면과 같은 이유로 허브는 tailnet 안에서만 공개합니다.
//!
//! 이 경로에는 읽기 시간 상한을 걸지 않습니다. tailnet을 건너 큰 실행 파일을
//! 받는 데 몇 분이 걸릴 수 있기 때문입니다.

use std::io;
use std::path::PathBuf;

use axum::body::Body;
use axum::body::Bytes;
use axum::extract::Path;
use axum::extract::State;
use axum::extract::rejection::PathRejection;
use axum::http::StatusCode;
use axum::http::header;
use axum::response::IntoResponse;
use axum::response::Response;
use axum::routing::get;
use futures_util::stream::unfold;
use tokio::io::AsyncReadExt;

use crate::dist;
use crate::error::AppError;
use crate::error::HubError;
use crate::state::AppState;

/// 실행 파일과 체크섬 파일의 MIME 형식입니다. 브라우저는 받아서 저장하기만
/// 하면 되니 범용 형식입니다.
const OCTET_STREAM: &str = "application/octet-stream";

/// 설치 스크립트의 MIME 형식입니다. `curl … | sh` 에는 내용만 중요합니다.
const SHELLSCRIPT: &str = "text/x-shellscript; charset=utf-8";

/// 한 번에 읽어 보내는 바이트 수입니다.
const CHUNK: usize = 64 * 1024;

/// 내보내기 끝점의 라우터입니다. 인증도 본문 상한도 없습니다(GET만 있습니다).
pub(crate) fn router() -> axum::Router<AppState> {
    axum::Router::new()
        .route(dist::INSTALL_PATH, get(install_script))
        .route(dist::DIST_FILE_PATH, get(dist_file))
}

/// `[dist]` 표가 없거나 이름이 허용 목록에 없을 때의 404입니다.
///
/// 요청받은 이름을 되풀이하지 않습니다. 그 글자는 요청자가 마음대로 넣은
/// 것이고, 돌려줄 이유도 없습니다.
fn not_distributed() -> AppError {
    AppError::NotFound("nothing is distributed at this path".to_owned())
}

/// `GET /install.sh`: 설치 스크립트입니다. 자리표시자 하나만 `public_url`로
/// 바꿉니다([`dist::installer`]).
async fn install_script(State(state): State<AppState>) -> Response {
    let Some(dist) = state.dist() else {
        return not_distributed().into_response();
    };
    (
        StatusCode::OK,
        [
            (header::CONTENT_TYPE, SHELLSCRIPT),
            // 스크립트는 허브를 다시 시작하면 바뀔 수 있습니다. 캐시하지 않습니다.
            (header::CACHE_CONTROL, "no-cache"),
            (header::X_CONTENT_TYPE_OPTIONS, "nosniff"),
        ],
        dist::installer(dist),
    )
        .into_response()
}

/// `GET /dist/<이름>`: 체크섬 파일 또는 실행 파일 하나입니다.
///
/// 이름은 percent 표기가 풀린 뒤 비교됩니다(`..%2Fhub.toml` 은 `../hub.toml` 로
/// 풀려 목록에 없고, 404입니다). percent 표기 자체가 깨진 요청도 같은 404입니다.
async fn dist_file(
    State(state): State<AppState>,
    name: Result<Path<String>, PathRejection>,
) -> Result<Response, AppError> {
    let Ok(Path(name)) = name else {
        return Err(not_distributed());
    };
    let Some(dist) = state.dist() else {
        return Err(not_distributed());
    };
    // 경로를 만드는 곳은 `dist::file_path` 하나입니다. 여기서 이름을 다루지 않습니다.
    let Some(path) = dist::file_path(dist, &name) else {
        return Err(not_distributed());
    };
    serve(path).await
}

/// `path`의 파일을 스트리밍 응답으로 돌려줍니다.
///
/// 없거나(`NotFound`) 보통 파일이 아니면(디렉터리·장치 파일) 404입니다. 그 밖의
/// 읽기 오류는 500이고 자세한 내용은 로그에만 남깁니다.
async fn serve(path: PathBuf) -> Result<Response, AppError> {
    let file = match tokio::fs::File::open(&path).await {
        Ok(file) => file,
        Err(err) if err.kind() == io::ErrorKind::NotFound => return Err(not_distributed()),
        Err(source) => {
            return Err(AppError::Internal(HubError::DistFile {
                path: path.clone(),
                source,
            }));
        }
    };
    // 크기는 **연 파일 그 손잡이**에서 읽습니다. 그 사이에 파일이 바뀌어도 본문과
    // `Content-Length` 는 같은 파일을 봅니다.
    let meta = file.metadata().await.map_err(|source| {
        AppError::Internal(HubError::DistFile {
            path: path.clone(),
            source,
        })
    })?;
    if !meta.is_file() {
        return Err(not_distributed());
    }
    let len = meta.len();
    let mut response = (
        StatusCode::OK,
        [(header::CONTENT_TYPE, OCTET_STREAM)],
        file_body(file, len),
    )
        .into_response();
    // 받는 쪽(curl)이 진행률과 크기를 알 수 있게 길이를 적습니다. 열어 둔 그
    // 파일의 크기이고 본문도 정확히 그만큼 보냅니다.
    if let Ok(value) = header::HeaderValue::from_str(&len.to_string()) {
        response.headers_mut().insert(header::CONTENT_LENGTH, value);
    }
    Ok(response)
}

/// 파일을 [`CHUNK`] 바이트씩 읽어 보내는 본문입니다. 정확히 `len` 바이트입니다.
///
/// 전체를 메모리에 읽지 않습니다. 실행 파일은 수십 메가바이트일 수 있고, 동시에
/// 받는 기기가 여럿일 수 있습니다.
fn file_body(file: tokio::fs::File, len: u64) -> Body {
    Body::from_stream(unfold(
        Reader {
            file,
            remaining: len,
        },
        |mut state| async move {
            if state.remaining == 0 {
                return None;
            }
            let want = usize::try_from(state.remaining).unwrap_or(CHUNK);
            let mut chunk = vec![0_u8; want.min(CHUNK)];
            match state.file.read(&mut chunk).await {
                // 파일이 그 사이 짧아졌습니다(운영자가 덮어쓰는 중). 더 보낼 것이
                // 없으므로 끝냅니다. 길이가 맞지 않는 다운로드는 받는 쪽의
                // 검사합 확인에서 걸립니다.
                Ok(0) => None,
                Ok(read) => {
                    chunk.truncate(read);
                    state.remaining = state.remaining.saturating_sub(read as u64);
                    Some((Ok(Bytes::from(chunk)), state))
                }
                Err(err) => {
                    // 오류를 보낸 뒤 다음 번에는 끝납니다.
                    state.remaining = 0;
                    Some((Err(err), state))
                }
            }
        },
    ))
}

/// 스트림의 한 단계가 들고 있는 상태입니다.
struct Reader {
    file: tokio::fs::File,
    /// 아직 보내지 않은 바이트 수입니다.
    remaining: u64,
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::body::to_bytes;
    use tokio::io::AsyncWriteExt;

    /// `bytes` 가 든 임시 파일입니다. (임시 디렉터리, 파일 경로)
    async fn temp_file(bytes: &[u8]) -> (tempfile::TempDir, PathBuf) {
        let dir = tempfile::tempdir().expect("temp dir");
        let path = dir.path().join("artifact");
        let mut file = tokio::fs::File::create(&path)
            .await
            .expect("create the temp file");
        file.write_all(bytes).await.expect("write the temp file");
        // `write_all` 은 쓰기를 차단 풀에 맡긴 뒤 **작업이 끝나기 전에** 돌아옵니다.
        // 토키오 `fs::File` 의 `poll_write` 는 백그라운드 쓰기를 시작해 두고 곧바로
        // `Ok` 를 돌려주므로(본문 2 MiB 이하는 한 번에 넘어갑니다), 바로 이어서 여는
        // `metadata` 가 아직 빈 파일을 볼 수 있습니다. `flush` 만 진행 중인 쓰기가
        // 끝나기를 기다립니다.
        file.flush().await.expect("flush the temp file");
        (dir, path)
    }

    async fn collect(body: Body) -> Vec<u8> {
        to_bytes(body, 16 * 1024 * 1024)
            .await
            .expect("a body")
            .to_vec()
    }

    #[tokio::test]
    async fn a_file_streams_back_byte_for_byte_in_chunks() {
        // 청크 세 개와 조금 more: 경계에서 잘리는지 봅니다.
        let bytes: Vec<u8> = (0..3 * CHUNK as u32 + 17)
            .map(|n| (n % 251) as u8)
            .collect();
        let (dir, path) = temp_file(&bytes).await;
        let file = tokio::fs::File::open(&path).await.expect("open");
        let len = tokio::fs::metadata(&path).await.expect("stat").len();
        assert_eq!(len, bytes.len() as u64);
        assert_eq!(collect(file_body(file, len)).await, bytes);
        drop(dir);
    }

    #[tokio::test]
    async fn an_empty_file_is_an_empty_body() {
        let (dir, path) = temp_file(&[]).await;
        let file = tokio::fs::File::open(&path).await.expect("open");
        assert!(collect(file_body(file, 0)).await.is_empty());
        drop(dir);
    }

    #[tokio::test]
    async fn a_file_that_shrank_midway_ends_instead_of_hanging() {
        let (dir, path) = temp_file(b"abc").await;
        let file = tokio::fs::File::open(&path).await.expect("open");
        // 크기는 더 크다고 해 둡니다(그 사이 덮어 쓰인 경우). 본문은 있는 만큼만
        // 보내고 멈춥니다. 영원히 기다리지 않습니다.
        assert_eq!(collect(file_body(file, 1_000)).await, b"abc");
        drop(dir);
    }

    #[tokio::test]
    async fn the_whitelisted_content_types_and_paths_are_the_spec_ones() {
        assert_eq!(SHELLSCRIPT, "text/x-shellscript; charset=utf-8");
        assert_eq!(OCTET_STREAM, "application/octet-stream");
        assert_eq!(dist::INSTALL_PATH, "/install.sh");
        assert_eq!(dist::DIST_FILE_PATH, "/dist/{name}");
        assert_eq!(dist::SUMS_NAME, "SHA256SUMS");
    }

    #[test]
    fn a_missing_or_unlisted_path_is_a_plain_404() {
        let err = not_distributed();
        let text = err.to_string();
        assert_eq!(
            text, "nothing is distributed at this path",
            "the request is not echoed"
        );
    }
}

#!/bin/sh
# ccwatch 배포용 실행 파일을 만듭니다 (docs/deploy.md 참고). 빌드 Mac에서 돌립니다.
#
#   sh scripts/build-dist.sh
#
# 세 대상을 만들어 dist/ 에 모으고 dist/SHA256SUMS 을 씁니다(shasum -a 256 형식).
#
#   aarch64-apple-darwin         cargo build      Apple Silicon Mac
#   x86_64-unknown-linux-musl    cargo zigbuild   WSL2 따위 x86_64 Linux (정적 실행 파일)
#   aarch64-unknown-linux-musl   cargo zigbuild   arm64 Linux (정적 실행 파일)
#
# Intel Mac(x86_64-apple-darwin)은 만들지 않습니다. 올리지도 않습니다. dist/ 의
# 파일을 허브 VM 의 [dist] dir 로 복사하는 일은 운영자가 합니다(docs/deploy.md).
#
# 필요한 것: cargo, rustc, zig, cargo-zigbuild(cargo install cargo-zigbuild),
# shasum. musl 두 대상은 표준 라이브러리도 있어야 합니다
# (rustup target add x86_64-unknown-linux-musl aarch64-unknown-linux-musl).

set -eu

cd "$(dirname "$0")/.."

MAC_TARGET=aarch64-apple-darwin
LINUX_X86_64=x86_64-unknown-linux-musl
LINUX_AARCH64=aarch64-unknown-linux-musl

for tool in cargo rustc cargo-zigbuild zig shasum; do
    if ! command -v "$tool" >/dev/null 2>&1; then
        printf '오류: %s 을(를) 찾지 못했습니다. 설치한 뒤 다시 실행하십시오.\n' "$tool" >&2
        exit 1
    fi
done

# 대상의 표준 라이브러리(rust-std)가 설치돼 있는지 봅니다. rustup 없이 설치한
# 도구에서도 쓸 수 있게 라이브러리 디렉터리가 있는지로 가립니다.
have_std() {
    target_dir=$(rustc --print target-libdir --target "$1") || return 1
    [ -d "$target_dir" ]
}

need_std() {
    if ! have_std "$1"; then
        printf '오류: %s 용 표준 라이브러리가 없습니다. 먼저 설치하십시오.\n' "$1" >&2
        printf '  rustup target add %s\n' "$1" >&2
        exit 1
    fi
}

build_mac() {
    need_std "$MAC_TARGET"
    printf '== cargo build --release --locked --target %s\n' "$MAC_TARGET"
    cargo build --release --locked --target "$MAC_TARGET"
    cp "target/$MAC_TARGET/release/ccwatch" "dist/ccwatch-$MAC_TARGET"
}

# cargo-zigbuild 이 zig 의 C 컴파일러와 링커를 씁니다. SQLite(rusqlite bundled)의 C
# 코드까지 정적으로 들어간 실행 파일이 생깁니다.
build_musl() {
    need_std "$1"
    printf '== cargo zigbuild --release --locked --target %s\n' "$1"
    cargo zigbuild --release --locked --target "$1"
    cp "target/$1/release/ccwatch" "dist/ccwatch-$1"
}

mkdir -p dist
# 앞서 만든 파일을 지웁니다. 실패했을 때 옛 실행 파일이 새 것처럼 남지 않게요.
rm -f "dist/ccwatch-$MAC_TARGET" "dist/ccwatch-$LINUX_X86_64" "dist/ccwatch-$LINUX_AARCH64" dist/SHA256SUMS

build_mac
build_musl "$LINUX_X86_64"
build_musl "$LINUX_AARCH64"

# 체크섬 파일에는 세 파일의 줄이 있습니다. 설치 스크립트가 여기서 자기 실행
# 파일의 줄만 골라 검사합니다.
(
    cd dist
    shasum -a 256 "ccwatch-$MAC_TARGET" "ccwatch-$LINUX_X86_64" "ccwatch-$LINUX_AARCH64" > SHA256SUMS
)

printf '\n만듦:\n'
cat dist/SHA256SUMS
printf '\n다음: dist/ 의 네 파일을 허브 VM 의 [dist] dir 로 복사하십시오(docs/deploy.md).\n'

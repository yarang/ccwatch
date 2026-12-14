# ccwatch 허브 일일 백업

`deploy/backup/`은 실행 중인 `ccwatch` 허브의 SQLite(WAL 모드) 데이터베이스와 `hub.toml` 설정을 매일 안전하게 스냅샷으로 저장·검증·정리하는 범용 도구 모음입니다.

## 1. 동작 개요

`ccwatch-backup.py`는 Python 3 표준 라이브러리와 `zstd` CLI만 사용하며 다음 순서로 스냅샷을 생성합니다.

1. SQLite 온라인 백업 API(`Connection.backup`)로 원본 DB(`/var/lib/ccwatch/hub.db`)를 출력 디렉터리(같은 파일시스템) 안의 임시 디렉터리(`.tmp-*`)로 복사합니다. 페이지 단위(`pages=256`, `sleep=0.05`)로 나누어 복사하므로 실행 중인 허브의 쓰기를 오래 막지 않습니다.
2. 복사된 DB에 `PRAGMA integrity_check`를 실행해 `'ok'`를 확인합니다. 실패하면 임시 디렉터리를 지우고 종료 코드 `1`을 반환합니다.
3. DB 크기(`page_count * page_size`), 주요 테이블(`hosts`, `sessions`, `events`) 행 수, `events` 테이블의 최신 시각(`received_at` 또는 `ts`)을 수집합니다. 없는 테이블·컬럼은 오류 없이 건너뜁니다.
4. 복사된 DB를 `zstd -q -<level> --rm`으로 압축해 `hub.db.zst`를 만듭니다.
5. 설정 파일(`/etc/ccwatch/hub.toml`)이 읽기 가능하면 `hub.toml`로 복사합니다. 없거나 읽지 못하면 표준 오류에 경고를 남기고 `manifest.json`의 `"config"`를 `null`로 기록한 뒤 계속 진행합니다.
6. `manifest.json`과 `SHA256SUMS`를 작성합니다.
7. 임시 디렉터리를 `<out>/<YYYYMMDD-HHMMSS>Z`로 원자적 이름 변경(`os.rename`)하고, `<out>/latest` 심볼릭 링크를 원자적 교체(`os.replace`)합니다.
8. 보관 개수(`--keep`, 기본 7개)를 초과한 오래된 스냅샷과 1일 지난 `.tmp-*` 잔여물을 정리합니다.

## 2. 스냅샷 디렉터리 구조

```text
/var/lib/ccwatch/snapshots/          (ccwatch:ccwatch, 0700)
├── 20261211-041002Z/                (0700)
│   ├── hub.db.zst                   (0600)
│   ├── hub.toml                     (0600, 설정 파일이 있는 경우)
│   ├── manifest.json                (0600)
│   └── SHA256SUMS                   (0600)
├── 20261212-041005Z/
└── latest -> 20261212-041005Z
```

- `hub.toml`에는 토큰 해시나 알림 설정 등 민감한 경로가 포함될 수 있으므로, 모든 디렉터리는 `0700`, 모든 파일은 `0600`(`umask 077`)으로 생성됩니다.
- 로그에는 비밀값을 출력하지 않습니다.

## 3. 설치 방법 (허브 VM)

사전 요구 사항: `python3`, `zstd`, 시스템 계정 `ccwatch`(허브 설치 시 생성).

```bash
# 1) 실행 계획만 먼저 확인합니다.
sudo bash deploy/backup/install-backup.sh --dry-run

# 2) 설치하고 타이머를 활성화한 뒤 즉시 1회 테스트 실행합니다.
sudo bash deploy/backup/install-backup.sh --run-now
```

설치되는 항목:

- `/usr/local/lib/ccwatch/ccwatch-backup.py` (`0755`)
- `/etc/systemd/system/ccwatch-backup.service` (`0644`)
- `/etc/systemd/system/ccwatch-backup.timer` (`0644`, 매일 `04:10` + 최대 5분 무작위 지연, `Persistent=true`)
- `/var/lib/ccwatch/snapshots` (`ccwatch:ccwatch`, `0700`)

타이머 상태는 다음 명령으로 확인합니다.

```bash
systemctl list-timers ccwatch-backup.timer
```

## 4. 수동 실행 및 검증

### systemd로 수동 1회 실행

```bash
sudo systemctl start ccwatch-backup.service
sudo journalctl -u ccwatch-backup.service -n 30 --no-pager
```

### 스크립트 직접 실행

```bash
# 실행 계획만 확인합니다.
sudo -u ccwatch python3 /usr/local/lib/ccwatch/ccwatch-backup.py --dry-run

# 기본 경로로 백업을 수행합니다.
sudo -u ccwatch python3 /usr/local/lib/ccwatch/ccwatch-backup.py

# 주요 옵션 예시
sudo -u ccwatch python3 /usr/local/lib/ccwatch/ccwatch-backup.py \
  --db /var/lib/ccwatch/hub.db \
  --config /etc/ccwatch/hub.toml \
  --out /var/lib/ccwatch/snapshots \
  --keep 7 \
  --zstd-level 10
```

### 스냅샷 무결성 검증 (`--verify`)

`SHA256SUMS` 재계산, `hub.db.zst` 임시 압축 해제, `PRAGMA integrity_check`를 한 번에 검사합니다. 통과하면 종료 코드 `0`, 실패하면 `1`을 반환합니다.

```bash
sudo -u ccwatch python3 /usr/local/lib/ccwatch/ccwatch-backup.py \
  --verify /var/lib/ccwatch/snapshots/latest
```

## 5. 보관 정책

- 이름 형식 `YYYYMMDD-HHMMSSZ`에 정확히 일치하는 일반 디렉터리(심볼릭 링크 제외)만 보관 정리 대상이 됩니다.
- 이름순 정렬 기준 최신 `--keep`개(기본 7개)를 남기고 이전 스냅샷만 삭제합니다. 패턴에 맞지 않는 파일·디렉터리나 `latest` 링크는 건드리지 않습니다.
- 실패하거나 중단되어 1일(86400초) 이상 남은 `.tmp-*` 항목은 자동으로 정리합니다.

## 6. 오프사이트 풀(PULL) 백업 방법

허브 VM이 외부로 비밀이나 스냅샷을 푸시(PUSH)하지 않고, 별도의 백업 기기가 SSH로 최신 스냅샷을 당겨(PULL) 가는 구조를 권장합니다.

```bash
ssh <hub> sudo tar -C /var/lib/ccwatch/snapshots -cf - --dereference latest \
  | tar -C /path/to/staging -xf -
```

- `--dereference` 옵션으로 `latest` 심볼릭 링크가 가리키는 실제 스냅샷 디렉터리 내용을 tar 스트림으로 전송합니다.
- 내려받은 뒤에는 `manifest.json`의 `created_at`으로 스냅샷 이름을 확인하고, `sha256sum -c SHA256SUMS`(macOS에서는 `shasum -a 256 -c SHA256SUMS`)로 전송 무결성을 반드시 검증합니다.
- 비대화형 풀을 위해 백업 전용 계정에 아래 한 명령만 `NOPASSWD`로 허용하는 최소 권한 sudoers 설정을 권장합니다.

```text
<backup-user> ALL=(root) NOPASSWD: /usr/bin/tar -C /var/lib/ccwatch/snapshots -cf - --dereference latest
```

## 7. 일반 복구 절차

복구 전 대상 스냅샷에 `--verify` 또는 `sha256sum -c SHA256SUMS`를 먼저 실행합니다.

```bash
SNAP=/var/lib/ccwatch/snapshots/<YYYYMMDD-HHMMSSZ>

# 1) 스냅샷 검증
sudo -u ccwatch python3 /usr/local/lib/ccwatch/ccwatch-backup.py --verify "$SNAP"

# 2) 허브 서비스 중지
sudo systemctl stop ccwatch-hub

# 3) 기존 DB 및 WAL/SHM 파일을 대피(반드시 -wal/-shm도 함께 이동합니다)
TS=$(date -u +%Y%m%d-%H%M%SZ)
for f in /var/lib/ccwatch/hub.db /var/lib/ccwatch/hub.db-wal /var/lib/ccwatch/hub.db-shm; do
  [ -e "$f" ] && sudo mv "$f" "${f}.pre-restore-${TS}"
done

# 4) 스냅샷 DB 압축 해제 및 소유자·권한 설정
sudo zstd -d -o /var/lib/ccwatch/hub.db "${SNAP}/hub.db.zst"
sudo chown ccwatch:ccwatch /var/lib/ccwatch/hub.db
sudo chmod 0600 /var/lib/ccwatch/hub.db

# 5) (선택) hub.toml을 분실한 경우에만 복구합니다.
#    외부 토큰 파일(/etc/ccwatch/*-token 등)은 hub.toml에 들어 있지 않으므로 별도로 확인합니다.
# sudo install -o root -g ccwatch -m 0640 "${SNAP}/hub.toml" /etc/ccwatch/hub.toml

# 6) 허브 서비스 시작 및 상태 확인
sudo systemctl start ccwatch-hub
sudo systemctl status --no-pager ccwatch-hub
curl -fsS http://127.0.0.1:7878/healthz
```

## 8. 설계 메모 (WAL `mode=ro`와 `-shm` 처리)

- WAL 모드의 SQLite 데이터베이스를 `file:...?mode=ro` URI로 열더라도, `-shm` 파일이 없거나 공유 메모리 인덱스를 새로 매핑해야 하는 경우에는 DB 디렉터리에 쓰기 권한이 없으면 열기가 실패할 수 있습니다.
- `ccwatch-backup.py`는 우선 `mode=ro`로 백업을 시도하고, 해당 `OperationalError`가 발생하면 일반 연결을 연 직후 `PRAGMA query_only = ON`을 설정해 읽기 전용 의도를 유지한 채 백업을 재시도합니다.
- 이에 맞춰 `ccwatch-backup.service`는 `/var/lib/ccwatch` 전체를 `ReadWritePaths`로 지정해 WAL `-shm` 접근 실패를 방지하고, `/etc/ccwatch`는 `ReadOnlyPaths`로 제한합니다.

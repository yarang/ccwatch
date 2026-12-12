// ccwatch 내장 UI 시험용 가짜 허브 API입니다 (node).
//
// 페이지 스크립트가 부르는 끝점을 메모리로 흉내 내고, 부른 것을 모두 기록합니다.
// 응답 모양은 허브의 `http` 계층과 같습니다. 네트워크는 쓰지 않습니다.
//
// 쓰는 쪽은 harness.js·scenarios.js입니다.

'use strict';

const MINUTE = 60 * 1000;
const HOUR = 60 * MINUTE;
const DAY = 24 * HOUR;

// 화면 상태의 정렬 순서입니다(허브의 `list_rank`와 같습니다).
const RANK = {
  needs_approval: 0,
  errored: 1,
  dead: 2,
  working: 3,
  waiting_input: 4,
  idle: 5,
  starting: 6,
  unknown: 7,
  ended: 8,
};

// `startAt`(밀리초)을 "지금"으로 삼는 가짜 API입니다.
function makeApi(startAt) {
  const now = startAt || Date.now();
  const iso = (ms) => new Date(ms).toISOString();

  const server = {
    hosts: [
      {
        host_id: 1,
        name: 'mac-b',
        display_name: null,
        os: 'macos',
        agent_version: '0.1.0',
        capabilities: { remote_actions: [], tmux: false },
        last_heartbeat_at: iso(now - 5 * SECOND),
        status: 'online',
        live_sessions: 8,
      },
      {
        host_id: 2,
        name: 'mac-c',
        display_name: null,
        os: 'macos',
        agent_version: '0.1.0',
        capabilities: { remote_actions: [], tmux: false },
        last_heartbeat_at: iso(now - 5 * SECOND),
        status: 'online',
        live_sessions: 1,
      },
    ],
    sessions: new Map(),
    events: new Map(),
    lineage: new Map(),
    notifications: [],
    // 세션별 원격 조작 이력입니다(상세 응답의 `actions`). 새 것이 앞에 옵니다.
    actions: new Map(),
    // 세션별 붙기 명령입니다(성공한 resume이 있을 때만).
    attach: new Map(),
    // 세션별 "확인함"이 돌려주는 상태 코드입니다. 없으면 200입니다.
    ackStatus: new Map(),
    // 세션별 원격 조작 요청이 돌려주는 `{status, error, message}`입니다. 없으면 201입니다.
    actionStatus: new Map(),
    // 받아들여진 원격 조작 요청의 본문입니다.
    actionBodies: [],
    // 만든 원격 조작의 일련 번호입니다.
    actionSeq: 0,
    failDetail: false,
    failHistory: false,
    // 세션 상세 응답을 미루는 시간입니다(읽는 중 화면을 보려고 씁니다).
    detailDelayMs: 0,
    // 구조 맵(M6 2단계)입니다. `mapSvg`가 `null`이면 `mapSvg()`로 그림을 만듭니다.
    // 글이면 그대로, `{status, body, type}`이면 그 응답, 함수이면 질의를 받아 그 중
    // 하나를 돌려줍니다(오류·다른 형식·어긋난 그림을 흉내 냄).
    mapSvg: null,
    // 지금의 구조(JSON)가 말하는 기록 시작 시각입니다.
    mapRecordedSince: iso(now - 3 * DAY),
    // 맵·타임라인 그림 응답을 미루는 시간입니다(받는 중에 일어나는 일을 보려고 씁니다).
    mapDelayMs: 0,
    // 타임라인(M6 3단계)입니다. `timelineSvg`의 뜻은 `mapSvg`와 같습니다.
    timelineSvg: null,
    // 활동 데이터(M7)입니다. `activity.sessions`는 응답의 `sessions[]`, `activity.items`는
    // `items[]`입니다(`activityItem`·`activitySession`으로 만듭니다). 응답은 허브처럼
    // 창 `(from, to]`와 세션·기기·프로젝트로 거릅니다. `activityFail`이면 500, `activityDelayMs`면
    // 그만큼 늦게 답하고, `activitySkewMs`는 허브 시계가 실제 시각보다 앞선 양입니다
    // (시계 보정 시험). `activitySeq`는 항목에 붙이는 기본 `seq`입니다.
    // 허브와 같이 기간을 검사합니다(24시간 초과·거꾸로). `activityRefusal`에
    // `{status, body}`를 두면 그 응답을 그대로 냅니다(400의 이유를 화면에 적는 시험).
    activity: { sessions: [], items: [], truncated: false },
    activityFail: false,
    activityDelayMs: 0,
    activitySkewMs: 0,
    activitySeq: 0,
    activityRefusal: null,
    // 세션 사이 메시지 링크(M9)입니다. `GET /api/v1/links`의 `links[]` 행 모양
    // (`{id, ts, receiver_session, receiver_name, receiver_host, sender_session, sender_name,
    // sender_host, sender_label, sender_kind, sender_ref, matched_by}`, `link`으로 만듭니다).
    // 응답은 허브처럼 기간과 `session`(받는 쪽·보낸 쪽 어느 한쪽)으로 거르고 최신순입니다.
    // `linksFail`이면 500, `linksDelayMs`면 그만큼 늦게 답합니다.
    links: [],
    linksFail: false,
    linksDelayMs: 0,
    // 토큰 사용량(M8)입니다. `usageRows`는 기기가 보낸 묶음별 누계(허브 `usage` 표의
    // 행)입니다. 응답은 허브처럼 창 `from <= bucket < to`와 기기·모델·제공자·세션으로
    // 거릅니다. 제공자는 모델 이름의 접두사로 정합니다(허브 `usage::provider_of`와 같은
    // 기본 규칙, `usageProviders`로 더하거나 덮을 수 있습니다). 모델 `<synthetic>`은
    // 저장은 돼 있지만 읽기에서 빠집니다. `usageFail`이면 JSON과 그림 모두 500,
    // `usageSvgFail`이면 그림만 500, `usageDelayMs`면 그만큼 늦게 답합니다.
    usageRows: [],
    usageProviders: [],
    usageFail: false,
    usageSvgFail: false,
    usageDelayMs: 0,
    // 날짜를 접는 시간대의 이름입니다(허브 `[mattermost] timezone`, 없으면 `UTC`).
    usageTimezone: 'UTC',
    // 사용량 그림입니다. `null`이면 `usageSvg()`로 만듭니다. 글이면 그대로,
    // `{status, body, type}`이면 그 응답, 함수이면 질의를 받아 그 중 하나를 돌려줍니다.
    usageSvg: null,
    // 세션 JSON의 `usage`는 행(`row()`의 `extra`)에 직접 넣습니다.
  };
  const calls = [];

  // `GET /api/v1/sessions`의 한 행입니다. `extra`가 기본값을 덮어씁니다.
  function row(id, extra) {
    return Object.assign({
      session_id: id,
      host_id: 1,
      host: 'mac-b',
      project: '~/working/apps/project-a',
      entrypoint: null,
      kind: 'interactive',
      parent_session_id: null,
      lineage_kind: null,
      display_state: 'working',
      state: 'working',
      name: null,
      cwd: '/Users/alice/working/apps/project-a',
      model: null,
      last_tool: null,
      last_prompt_excerpt: null,
      subagents_active: 0,
      state_since: iso(now - MINUTE),
      end_reason: null,
      claude_pid: 4242,
      proc_start: '2024-12-01T16:24:02Z',
      permission_mode: null,
      missing_beats: 0,
      started_at: iso(now - HOUR),
      ended_at: null,
      acked_at: null,
      acked: false,
      origin: 'events',
      last_event_at: iso(now - MINUTE),
      // 진행 중인 원격 조작(`{action_id, kind, status}`)입니다. 없으면 `null`입니다.
      pending_action: null,
    }, extra);
  }

  // 원격 조작 한 건입니다(허브의 운영자 JSON). `extra`가 기본값을 덮어씁니다.
  function action(extra) {
    return Object.assign({
      action_id: '0f0f0f0f-1111-4222-8333-444444444444',
      session_id: 's-wait',
      host: 'mac-b',
      kind: 'kill',
      status: 'pending',
      requested_at: iso(now - 2 * MINUTE),
      requested_by: 'ui@100.64.0.11',
      expires_at: iso(now - MINUTE),
      completed_at: null,
      result_detail: null,
      tmux_session: null,
    }, extra);
  }

  // 이벤트 쪽의 한 행입니다(허브가 내보내는 필드만 있습니다).
  function event(seq, event, extra) {
    return Object.assign({
      seq,
      ts: iso(now - 10 * MINUTE + seq * 1000),
      received_at: iso(now - 10 * MINUTE + seq * 1000),
      event,
      tool_name: null,
      notification_type: null,
      agent_type: null,
      source: null,
      reason: null,
      error: null,
      prompt_excerpt: null,
      prompt_kind: null,
    }, extra);
  }

  const response = (status, body, type) => ({
    ok: status >= 200 && status < 300,
    status,
    // 응답 머리글입니다. 페이지는 `Content-Type`만 읽습니다(그림인지 확인합니다).
    headers: {
      get: (name) => (String(name).toLowerCase() === 'content-type'
        ? type || 'application/json' : null),
    },
    json: async () => JSON.parse(JSON.stringify(body)),
    text: async () => (typeof body === 'string' ? body : JSON.stringify(body)),
  });

  // XML 이스케이프입니다(그림 본보기를 만들 때 씁니다).
  const esc = (text) => String(text)
    .replace(/&/g, '&amp;').replace(/</g, '&lt;').replace(/>/g, '&gt;')
    .replace(/"/g, '&quot;').replace(/'/g, '&apos;');

  // `GET /api/v1/map.svg`의 그림입니다. 허브의 렌더러와 같은 꼴(기기 열 없이 세션
  // 카드만)에서 기기·세션·링크를 따라가는 짧은 본보기입니다. 글자를 맞추는 시험은
  // Rust 쪽(`map::svg`)에 있고, 여기서는 페이지가 그림을 **어떻게 다루는지**를 봅니다.
  // 받은 질의를 그림에 적어 두어 어느 요청의 응답인지 알 수 있게 합니다.
  function mapSvg(query) {
    const rows = [...server.sessions.values()]
      .filter((item) => item.display_state !== 'ended')
      .sort((a, b) => a.host.localeCompare(b.host) || a.session_id.localeCompare(b.session_id));
    const hosts = [...new Set(rows.map((item) => item.host))];
    const cards = hosts.map((host) => `<g class="cm-host"><text class="cm-hostname">${esc(host)}</text>${
      rows.filter((item) => item.host === host).map((item) =>
        `<a class="cm-link" href="#/s/${encodeURIComponent(item.session_id)}"><title>${esc(item.name || '')}</title>` +
        `<g class="cm-session cm-s-${item.display_state}"><rect class="cm-card" width="304" height="52" rx="6"/>` +
        `<text class="cm-name">${esc(item.name || '이름 없는 세션')}</text>` +
        `<text class="cm-state">${item.display_state}</text></g></a>`).join('')}</g>`);
    return `<svg xmlns="http://www.w3.org/2000/svg" class="ccwmap" width="372" height="300" ` +
      `viewBox="0 0 372 300"><title>ccwatch 세션 맵</title><style>.ccwmap{}</style>` +
      `${cards.join('')}<text class="cm-stamp">at=${esc(query || 'live')}</text></svg>`;
  }

  // 세션의 제목입니다. 허브(`map::session_title`)와 같은 규칙입니다: 이름, 없으면
  // 마지막 프롬프트의 첫 줄, 그것도 없으면 `프로젝트 · id8`.
  function title(item) {
    const name = String(item.name || '').trim();
    if (name) return name;
    const first = String(item.last_prompt_excerpt || '').split(/\r?\n/)
      .map((line) => line.trim()).find(Boolean);
    if (first) return first;
    const piece = String(item.project || '').trim().replace(/\/+$/, '').split('/').pop();
    const id8 = item.session_id.slice(0, 8);
    return piece ? `${piece} · ${id8}` : id8;
  }

  // 활동 항목의 종류마다 값이 드는 키입니다(허브 `activity::ItemKind::value_key`와
  // 같습니다). 그 밖의 종류는 항목이 아닙니다.
  const ITEM_KEYS = {
    session_start: 'source', session_end: 'reason', user: 'text', notice: 'text', error: 'text',
    approval: 'tool', tool: 'tool', subagent_start: 'agent_type', subagent_stop: 'agent_type',
  };

  // 활동 항목 한 줄입니다(`GET /api/v1/activity`의 `items[]`, SSE `activity`의 본문).
  // `at`은 밀리초입니다. 값은 종류의 키(`text`·`tool`·`agent_type`·`source`·`reason`)로
  // 들어가고, 그 밖의 `extra`는 그대로 붙습니다(`title`·`project`·`seq`·`host`).
  function activityItem(session, kind, at, extra) {
    const more = Object.assign({}, extra);
    const item = {
      at: iso(at),
      seq: more.seq === undefined ? (server.activitySeq += 1) : more.seq,
      session_id: session,
      host: more.host === undefined ? 'mac-b' : more.host,
      kind,
    };
    delete more.seq;
    delete more.host;
    if (more.value !== undefined && ITEM_KEYS[kind]) {
      item[ITEM_KEYS[kind]] = more.value;
    }
    delete more.value;
    return Object.assign(item, more);
  }

  // 응답의 세션 행 하나입니다(`GET /api/v1/activity`의 `sessions[]`). `extra`가 기본값을
  // 덮어씁니다.
  function activitySession(id, extra) {
    return Object.assign({
      session_id: id,
      id8: id.slice(0, 8),
      host: 'mac-b',
      project: '~/working/apps/project-a',
      title: id,
      state: 'working',
      state_since: iso(now - HOUR),
      started_at: iso(now - 3 * HOUR),
      ended_at: null,
    }, extra);
  }

  // 메시지 표시 하나입니다. 허브와 같은 꼴(설명 → 누르기 자리 → 모양)입니다.
  function mark(kind, shape, tip) {
    return `<g class="ct-msg"><title>${esc(tip)}</title>` +
      '<rect class="ct-hit" x="700" y="61" width="8" height="7"/>' +
      `<${shape} class="ct-mark ${kind}"/></g>`;
  }

  // 세션 사이 메시지 링크 한 행입니다(`GET /api/v1/links`의 `links[]`, M9). `at`은 받은
  // 시각(밀리초)입니다. 보낸 쪽은 `sender`(세션 id)·`senderName`이고 외부 노드면
  // `sender`가 null입니다(`senderKind`·`senderRef`도 함께 둡니다). 받는 쪽은 `receiver`·
  // `receiverName`입니다. `matchedBy`는 `name+tool`·`name`·`tool`·`none` 가운데 하나로
  // 적지 않으면 외부 노드는 `none`, 세션은 `name+tool`입니다.
  function link(id, at, receiver, options) {
    const opts = options || {};
    const sender = opts.sender === undefined ? null : opts.sender;
    const external = !sender;
    const senderName = !external && opts.senderName !== undefined ? opts.senderName : null;
    const senderLabel = external
      ? (opts.senderLabel || '외부 세션')
      : (opts.senderLabel || opts.senderName || sender.slice(0, 8));
    return {
      id,
      ts: iso(at),
      receiver_session: receiver,
      receiver_name: opts.receiverName === undefined ? null : opts.receiverName,
      receiver_host: 'mac-b',
      sender_session: sender,
      sender_name: senderName,
      sender_host: external ? null : 'mac-b',
      sender_label: senderLabel,
      sender_kind: external ? (opts.senderKind || 'local') : 'session',
      sender_ref: opts.senderRef || (external ? 'local_external' : 'local_' + sender.slice(0, 8)),
      matched_by: opts.matchedBy || (external ? 'none' : 'name+tool'),
    };
  }

  // 토큰 사용량 묶음 한 행입니다(허브 `usage` 표의 행). `at`은 묶음 시각(밀리초,
  // UTC 정시)이고 누계는 `counters`입니다.
  function usageRow(session, model, atMs, counters) {
    return {
      session_id: session,
      model,
      source: counters.source || 'main',
      bucket: iso(Math.floor(atMs / HOUR) * HOUR),
      host: counters.host || 'mac-b',
      input: counters.input || 0,
      output: counters.output || 0,
      cache_creation: counters.cache_creation || 0,
      cache_read: counters.cache_read || 0,
      thinking: counters.thinking || 0,
      messages: counters.messages === undefined ? 1 : counters.messages,
    };
  }

  // 사용량 누계의 합입니다(허브 `UsageCounters`). `total`은 입력+캐시 생성+캐시
  // 읽기+출력입니다(사고 토큰은 출력의 일부라 더하지 않습니다).
  function usageSum(rows) {
    const sum = rows.reduce((total, row) => ({
      input: total.input + row.input,
      output: total.output + row.output,
      cache_creation: total.cache_creation + row.cache_creation,
      cache_read: total.cache_read + row.cache_read,
      thinking: total.thinking + row.thinking,
      messages: total.messages + row.messages,
    }), { input: 0, output: 0, cache_creation: 0, cache_read: 0, thinking: 0, messages: 0 });
    sum.total = sum.input + sum.cache_creation + sum.cache_read + sum.output;
    return sum;
  }

  // 세션 JSON의 `usage` 객체입니다(모델별 합계와 그 합, 모델마다 제공자). 같은 모델의
  // 묶음이 여럿이면 한 모델로 합칩니다. 모델은 이름순입니다(허브와 같습니다).
  function usageOf(list) {
    const merged = new Map();
    for (const [modelName, counters] of list) {
      const soFar = merged.get(modelName) || { input: 0, output: 0, cache_creation: 0, cache_read: 0, thinking: 0, messages: 0 };
      merged.set(modelName, usageSum([soFar, counters]));
    }
    const models = Array.from(merged.keys()).sort()
      .map((modelName) => Object.assign({ model: modelName, provider: usageProvider(modelName) }, merged.get(modelName)));
    return Object.assign({ models }, usageSum(Array.from(merged.values())));
  }

  // 모델 이름의 제공자입니다. 허브의 기본 규칙(`usage::provider_of`)과 같고,
  // `server.usageProviders`의 `[접두사, 이름]`이 기본 규칙보다 먼저 맞습니다.
  const DEFAULT_PROVIDERS = [
    ['claude-', 'Anthropic'], ['glm-', 'Z.ai'], ['gemini-', 'Google'],
    ['gemma-', 'Google (Gemma)'], ['qwen', 'Qwen'], ['gpt-', 'OpenAI'], ['o1', 'OpenAI'],
    ['o3', 'OpenAI'], ['o4', 'OpenAI'], ['deepseek', 'DeepSeek'], ['llama', 'Meta (Llama)'],
  ];

  function usageProvider(model) {
    const name = String(model).trim();
    const rules = server.usageProviders.map(([prefix, name2]) => [prefix, name2])
      .concat(DEFAULT_PROVIDERS);
    const found = rules.find(([prefix]) => name.startsWith(prefix));
    return found ? found[1] : '기타';
  }

  // `GET /api/v1/usage.svg`의 그림입니다. 허브의 렌더러와 같은 꼴(틀, 머리줄, 막대마다
  // 설명과 누르기 자리·네 부분, 범례)에서 기간·걸러냄·깃발을 따라가는 짧은 본보기입니다.
  // 글자를 맞추는 시험은 Rust 쪽(`map::svg_usage`)에 있고, 여기서는 페이지가 그림을
  // **어떻게 다루는지**를 봅니다. 받은 질의를 머리줄에 적어 두어 어느 요청의 응답인지
  // 알 수 있게 합니다.
  // 사용량 그림의 기간입니다(밀리초). 기간을 적으면 그대로이고, 세션만 적으면(세션
  // 상세의 그림) 허브처럼 그 세션의 처음 묶음부터 마지막 묶음의 한 시간 뒤까지입니다
  // (400일 상한). 묶음이 없으면 끝에서 30일입니다.
  function usageSpan(query) {
    const params = new URLSearchParams(query);
    const asked = (key) => Boolean(params.get(key));
    let from = asked('from') ? Date.parse(params.get('from')) : NaN;
    let to = asked('to') ? Date.parse(params.get('to')) : NaN;
    const session = params.get('session') || '';
    if (session && !asked('from') && !asked('to')) {
      const own = server.usageRows
        .filter((row) => row.session_id === session && row.model !== '<synthetic>')
        .map((row) => Date.parse(row.bucket));
      if (own.length > 0) {
        to = Math.max(...own) + HOUR;
        from = Math.max(Math.min(...own), to - 400 * DAY);
      }
    }
    if (!Number.isFinite(to)) to = now;
    if (!Number.isFinite(from)) from = now - 30 * DAY;
    return { from, to };
  }

  function usageSvg(query) {
    const params = new URLSearchParams(query);
    const hide = params.get('hide_cache_read') === '1';
    const parts = hide ? ['input', 'cache_creation', 'output']
      : ['input', 'cache_creation', 'cache_read', 'output'];
    const span = usageSpan(query);
    // 허브처럼 `hourly`를 적지 않으면 세션 그림에서 48시간 이하일 때 1시간 막대입니다.
    const hourly = params.has('hourly') ? params.get('hourly') === '1'
      : (span.to - span.from <= 48 * HOUR);
    const rows = usageWindow(query);
    const stamps = rows.map((row) => row.bucket.slice(0, hourly ? 13 : 10));
    const days = Array.from(new Set(stamps));
    return '<svg xmlns="http://www.w3.org/2000/svg" class="ccwus" width="1088" height="200" ' +
      `viewBox="0 0 1088 200"><title>ccwatch 토큰 사용량</title><style>.ccwus{}</style>` +
      `<text class="cu-head">query=${esc(query)}</text>` +
      days.map((day) => `<g class="cu-bar"><title>${esc(day)}</title>` +
        '<rect class="cu-hit" width="96" height="200"/>' +
        parts.map((part) => `<rect class="cu-seg cu-k-${part}" width="24" height="4"/>`).join('') +
        '</g>').join('') +
      parts.map((part) => `<text class="cu-legend-label">${esc(part)}</text>`).join('') +
      '</svg>';
  }

  // 창과 걸러내기에 맞는 사용량 행들입니다. `group`은 보지 않습니다(그림과 선택 상자는
  // 걸러내기 없이도 읽습니다). 기간은 [`usageSpan`]과 같습니다.
  function usageWindow(query) {
    const params = new URLSearchParams(query);
    const span = usageSpan(query);
    const host = params.get('host') || '';
    const model = params.get('model') || '';
    const provider = params.get('provider') || '';
    const session = params.get('session') || '';
    return server.usageRows.filter((row) => row.model !== '<synthetic>' &&
      Date.parse(row.bucket) >= span.from && Date.parse(row.bucket) < span.to &&
      (!host || row.host === host) && (!model || row.model === model) &&
      (!provider || usageProvider(row.model) === provider) && (!session || row.session_id === session));
  }

  // `GET /api/v1/usage`의 JSON 응답입니다(허브 `usage::report`와 같은 모양).
  function usageReport(query) {
    const params = new URLSearchParams(query);
    const group = params.get('group') || 'host';
    const key = { host: 'host', model: 'model', provider: 'provider', day: 'day', session: 'session_id' }[group];
    if (!key) return { status: 400, body: { error: 'invalid_group' } };
    const rows = usageWindow(query);
    const groups = new Map();
    for (const row of rows) {
      const id = group === 'provider' ? usageProvider(row.model) : row[key];
      const date = new Date(Date.parse(row.bucket) + 30 * MINUTE);
      const name = group === 'day' ? date.toISOString().slice(0, 10) : id;
      const total = groups.get(name) || [];
      total.push(row);
      groups.set(name, total);
    }
    const listed = [...groups.entries()].map(([name, list]) => {
      const row = { [key]: name };
      if (group === 'model') row.provider = usageProvider(name);
      if (group === 'session') {
        row.host = list[0].host;
        row.known = [...server.sessions.keys()].includes(name);
      }
      return Object.assign(row, usageSum(list));
    });
    if (group === 'session') {
      listed.sort((a, b) => b.total - a.total || String(a.session_id).localeCompare(String(b.session_id)));
    } else {
      // 허브는 이름순(코드 점 차례)으로 돌려줍니다. `기타`는 한글이라 늘 마지막입니다.
      listed.sort((a, b) => (a[key] < b[key] ? -1 : (a[key] > b[key] ? 1 : 0)));
    }
    return {
      server_time: iso(Date.now()),
      from: params.get('from') || iso(now - 30 * DAY),
      to: params.get('to') || iso(now),
      group,
      timezone: server.usageTimezone,
      groups: listed,
      total: usageSum(rows),
    };
  }

  // `GET /api/v1/timeline.svg`의 그림입니다. 허브의 렌더러와 같은 꼴(한 줄에 링크
  // 하나와 그 안의 줄 이름·막대·메시지 표시, 지금으로 끝나면 "지금" 선, 기간 줄)에서
  // 기간·걸러냄을 따라가는 짧은 본보기입니다. 줄 이름은 `기기 · 제목`이고 줄 링크의
  // 설명은 두 줄(제목 전체, 기기 · 프로젝트 경로 · id8)이며 표시마다 설명이 있습니다
  // (M6 후속). 받은 질의를 그림에 적어 두어 어느 요청의 응답인지 알 수 있게
  // 합니다. `to`가 없으면 지금이고, 지금으로부터 1분 안이면 지금으로 끝나는
  // 기간입니다(허브와 같습니다).
  function timelineSvg(query) {
    const params = new URLSearchParams(query);
    const to = params.get('to') ? Date.parse(params.get('to')) : Date.now();
    const live = to >= Date.now() - MINUTE;
    const host = params.get('host') || '';
    const project = params.get('project') || '';
    const rows = [...server.sessions.values()]
      .filter((item) => item.display_state !== 'ended')
      .filter((item) => (!host || item.host === host) && (!project || item.project === project))
      .sort((a, b) => a.host.localeCompare(b.host) || a.session_id.localeCompare(b.session_id));
    const lanes = rows.map((item) => {
      const name = title(item);
      const id8 = item.session_id.slice(0, 8);
      return `<a class="ct-link" href="#/s/${encodeURIComponent(item.session_id)}">` +
        `<title>${esc(name)}&#10;${esc(item.host)} · ${esc(item.project || '(프로젝트 없음)')} · ${esc(id8)}</title>` +
        `<text class="ct-label">${esc(item.host)} · ${esc(name)}</text>` +
        `<g class="ct-seg ct-s-${item.display_state}"><rect class="ct-bar" x="366" y="60" width="400" height="16"/></g>` +
        mark('ct-k-user', 'polygon', '사용자 메시지 · 2026-12-10 01:02:03 UTC\n' +
          String(item.last_prompt_excerpt || '')) +
        mark('ct-k-assistant', 'circle', 'Claude 응답 완료 · 2026-12-10 01:10:00 UTC') +
        mark('ct-k-notice', 'polygon', '알림 · 2026-12-10 01:11:00 UTC\nClaude needs your permission to use Bash') +
        mark('ct-cluster', 'circle', '메시지 2개 (01:20–01:21)\n사용자 메시지: 이어서 해 줘\nClaude 응답 완료') +
        '</a>';
    });
    return '<svg xmlns="http://www.w3.org/2000/svg" class="ccwtl" width="1088" height="200" ' +
      `viewBox="0 0 1088 200"><title>ccwatch 타임라인</title><style>.ccwtl{}</style>` +
      `${lanes.join('')}` +
      (live ? '<line class="ct-now" x1="1062" y1="44" x2="1062" y2="120"/>' +
        '<text class="ct-now-label">지금</text>' : '') +
      `<text class="ct-stamp">query=${esc(query)}</text></svg>`;
  }

  const rankOf = (item) => (
    item.acked && (item.display_state === 'dead' || item.display_state === 'errored')
      ? 4.5
      : RANK[item.display_state]
  );

  async function fetch(url, init) {
    calls.push({
      url,
      method: (init && init.method) || 'GET',
      headers: (init && init.headers) || {},
    });
    // 네트워크처럼 한 틱 뒤에 답합니다.
    await new Promise((resolve) => setTimeout(resolve, server.detailDelayMs || 0));
    let found;

    if (url === '/api/v1/hosts') {
      return response(200, { server_time: iso(Date.now()), hosts: server.hosts });
    }

    if (url === '/api/v1/sessions' || url.startsWith('/api/v1/sessions?')) {
      const params = new URLSearchParams(url.split('?')[1] || '');
      const all = params.get('all') === '1' || params.get('all') === 'true';
      const parent = params.get('parent') || '';
      const sessions = [...server.sessions.values()]
        .filter((item) => all || item.display_state !== 'ended')
        .filter((item) => !parent || item.parent_session_id === parent)
        .sort((a, b) => rankOf(a) - rankOf(b)
          || (Date.parse(b.last_event_at) || 0) - (Date.parse(a.last_event_at) || 0)
          || a.session_id.localeCompare(b.session_id));
      const projects = [...new Set(
        [...server.sessions.values()].map((item) => item.project).filter(Boolean),
      )].sort();
      return response(200, {
        server_time: iso(Date.now()),
        idle_after_secs: 1800,
        sessions,
        projects,
      });
    }

    if ((found = /^\/api\/v1\/notifications\?limit=(\d+)$/.exec(url))) {
      if (server.failHistory) return response(500, { error: 'internal error' });
      const limit = Number(found[1]);
      return response(200, {
        server_time: iso(Date.now()),
        notifications: server.notifications.slice(0, limit),
      });
    }

    if (url.startsWith('/api/v1/map.svg')) {
      // 그림 하나를 만드는 데 걸리는 시간입니다(받는 중의 일을 보는 시험).
      if (server.mapDelayMs) {
        await new Promise((resolve) => setTimeout(resolve, server.mapDelayMs));
      }
      const query = url.slice('/api/v1/map.svg'.length).replace(/^\?/, '');
      let answer = server.mapSvg;
      if (typeof answer === 'function') answer = answer(query);
      if (answer && typeof answer === 'object') {
        return response(answer.status || 200, answer.body, answer.type);
      }
      return response(200, answer === null ? mapSvg(query) : answer, 'image/svg+xml; charset=utf-8');
    }

    if (url.startsWith('/api/v1/timeline.svg')) {
      if (server.mapDelayMs) {
        await new Promise((resolve) => setTimeout(resolve, server.mapDelayMs));
      }
      const query = url.slice('/api/v1/timeline.svg'.length).replace(/^\?/, '');
      let answer = server.timelineSvg;
      if (typeof answer === 'function') answer = answer(query);
      if (answer && typeof answer === 'object') {
        return response(answer.status || 200, answer.body, answer.type);
      }
      return response(200, answer === null ? timelineSvg(query) : answer, 'image/svg+xml; charset=utf-8');
    }

    // 활동 데이터(M7)입니다. 허브와 같이 `to`가 없으면 허브의 지금이고 창은
    // `(from, to]`(from은 빼고 to는 넣습니다)입니다. 기기·프로젝트는 글자까지 같은
    // 것만 남깁니다.
    if (url.startsWith('/api/v1/usage.svg')) {
      if (server.usageDelayMs) {
        await new Promise((resolve) => setTimeout(resolve, server.usageDelayMs));
      }
      if (server.usageFail || server.usageSvgFail) {
        return response(500, { error: 'internal error' });
      }
      const query = url.slice('/api/v1/usage.svg'.length).replace(/^\?/, '');
      let answer = server.usageSvg;
      if (typeof answer === 'function') answer = answer(query);
      if (answer && typeof answer === 'object') {
        return response(answer.status || 200, answer.body, answer.type);
      }
      return response(200, answer === null ? usageSvg(query) : answer, 'image/svg+xml; charset=utf-8');
    }

    if (url.startsWith('/api/v1/usage?')) {
      if (server.usageDelayMs) {
        await new Promise((resolve) => setTimeout(resolve, server.usageDelayMs));
      }
      if (server.usageFail) return response(500, { error: 'internal error' });
      const answer = usageReport(url.slice('/api/v1/usage?'.length));
      if (answer.status) return response(answer.status, answer.body);
      return response(200, answer);
    }

    if (url.startsWith('/api/v1/links')) {
      if (server.linksDelayMs) {
        await new Promise((resolve) => setTimeout(resolve, server.linksDelayMs));
      }
      if (server.linksFail) return response(500, { error: 'internal error' });
      // 허브와 같은 검사입니다(http/links.rs). 끝이 없으면 허브의 지금, 시작이 없으면 끝에서
      // 24시간입니다. 거꾸로면 `inverted_range`, 7일을 넘으면 `range_too_long`입니다.
      const params = new URLSearchParams(url.split('?')[1] || '');
      const read = (key) => {
        if (!params.has(key)) return null;
        const ms = Date.parse(params.get(key));
        return Number.isFinite(ms) ? ms : NaN;
      };
      const to = read('to') === null ? Date.now() + server.activitySkewMs : read('to');
      const from = read('from') === null ? to - DAY : read('from');
      if (Number.isNaN(to)) return response(400, { error: 'invalid_to' });
      if (Number.isNaN(from)) return response(400, { error: 'invalid_from' });
      if (from > to) return response(400, { error: 'inverted_range' });
      if (to - from > 7 * DAY) return response(400, { error: 'range_too_long' });
      const session = params.get('session') || '';
      const rows = server.links
        .filter((link) => Date.parse(link.ts) >= from && Date.parse(link.ts) <= to)
        .filter((link) => !session || link.receiver_session === session ||
          link.sender_session === session)
        .sort((a, b) => Date.parse(b.ts) - Date.parse(a.ts) || b.id - a.id);
      return response(200, {
        from: iso(from),
        to: iso(to),
        server_time: iso(Date.now() + server.activitySkewMs),
        links: rows,
        truncated: false,
      });
    }

    if (url.startsWith('/api/v1/activity')) {
      if (server.activityDelayMs) {
        await new Promise((resolve) => setTimeout(resolve, server.activityDelayMs));
      }
      if (server.activityFail) return response(500, { error: 'internal error' });
      if (server.activityRefusal) {
        const refusal = server.activityRefusal;
        return response(refusal.status || 400, refusal.body);
      }
      const params = new URLSearchParams(url.split('?')[1] || '');
      const to = params.get('to') ? Date.parse(params.get('to')) : Date.now() + server.activitySkewMs;
      const from = params.get('from') ? Date.parse(params.get('from')) : to - 10 * MINUTE;
      // 허브와 같은 검사입니다(http/activity.rs). 끝 → 시작 차례로 읽고(읽을 수 없는
      // 시각), 거꾸로면 `inverted_range`, 24시간을 넘으면 `range_too_long`입니다. 허브의
      // 400 본문은 코드뿐입니다(`{"error": "<코드>"}`).
      if (!Number.isFinite(to)) return response(400, { error: 'invalid_to' });
      if (!Number.isFinite(from)) return response(400, { error: 'invalid_from' });
      if (from > to) return response(400, { error: 'inverted_range' });
      if (to - from > 24 * HOUR) return response(400, { error: 'range_too_long' });
      const host = params.get('host') || '';
      const project = params.get('project') || '';
      // `session`은 글자까지 같은 세션만 남깁니다(대화 흐름, M7 4단계). 항목과 세션 행
      // 둘 다 거릅니다.
      const session = params.get('session') || '';
      const keeps = (row) => (!session || row.session_id === session)
        && (!host || row.host === host)
        && (!project || (row.project || '') === project);
      const items = server.activity.items
        .filter((item) => Date.parse(item.at) > from && Date.parse(item.at) <= to && keeps(item));
      return response(200, {
        from: iso(from),
        to: iso(to),
        server_time: iso(Date.now() + server.activitySkewMs),
        sessions: server.activity.sessions.filter(keeps),
        items,
        truncated: server.activity.truncated,
      });
    }

    if (url === '/api/v1/map' || url.startsWith('/api/v1/map?')) {
      // 지금의 구조에서 기록 시작만 씁니다(안내에 쓰입니다).
      return response(200, {
        at: iso(Date.now()),
        server_time: iso(Date.now()),
        recorded_since: server.mapRecordedSince,
        live: true,
        hosts: [],
      });
    }

    if ((found = /^\/api\/v1\/sessions\/([^/?]+)\/events\?(limit=\d+)(?:&(before_seq=\d+))?$/.exec(url))) {
      const id = decodeURIComponent(found[1]);
      const limit = Number(/limit=(\d+)/.exec(found[2])[1]);
      const before = found[3] ? Number(/before_seq=(\d+)/.exec(found[3])[1]) : null;
      const every = server.events.get(id) || [];
      const older = before === null ? every : every.filter((item) => item.seq < before);
      const page = older.slice(0, limit);
      return response(200, {
        server_time: iso(Date.now()),
        session_id: id,
        events: page,
        next_before_seq: older.length > limit ? page[page.length - 1].seq : null,
      });
    }

    if ((found = /^\/api\/v1\/sessions\/([^/?]+)\/ack$/.exec(url))) {
      const id = decodeURIComponent(found[1]);
      const item = server.sessions.get(id);
      const headers = (init && init.headers) || {};
      if (headers['X-Requested-With'] !== 'ccwatch') {
        return response(403, { error: 'missing header' });
      }
      if (!item) return response(404, { error: 'unknown session' });
      const status = server.ackStatus.get(id) || 200;
      if (status !== 200) return response(status, { error: 'not now' });
      item.acked = true;
      item.acked_at = iso(Date.now());
      return response(200, item);
    }

    if ((found = /^\/api\/v1\/sessions\/([^/?]+)\/actions$/.exec(url)) && init && init.method === 'POST') {
      const id = decodeURIComponent(found[1]);
      const headers = (init && init.headers) || {};
      if (headers['X-Requested-With'] !== 'ccwatch') {
        return response(403, { error: 'missing header `X-Requested-With: ccwatch`' });
      }
      const item = server.sessions.get(id);
      if (!item) return response(404, { error: `session ${id} is not known` });
      let body = {};
      try {
        body = JSON.parse(init.body);
      } catch (err) {
        return response(400, { error: 'the request body does not match the expected shape' });
      }
      if (body.confirm !== id.slice(0, 8)) {
        return response(400, { error: 'confirm', message: '세션 id의 앞 8자를 정확히 입력해야 합니다.' });
      }
      const refusal = server.actionStatus.get(id);
      if (refusal) return response(refusal.status, { error: refusal.error, message: refusal.message });
      // 거절되지 않은 요청의 본문을 남깁니다(시험이 보낸 글자를 확인합니다).
      server.actionBodies.push(body);
      const made = action({
        action_id: 'aaaaaaaa-' + String(server.actionSeq += 1).padStart(4, '0') + '-4222-8333-444444444444',
        session_id: id,
        host: item.host,
        kind: body.kind,
        status: 'pending',
        requested_at: iso(Date.now()),
        expires_at: iso(Date.now() + 60 * 1000),
      });
      const history = server.actions.get(id) || [];
      history.unshift(made);
      server.actions.set(id, history);
      item.pending_action = { action_id: made.action_id, kind: made.kind, status: 'pending' };
      return response(201, made);
    }

    if ((found = /^\/api\/v1\/sessions\/([^/?]+)$/.exec(url))) {
      const id = decodeURIComponent(found[1]);
      if (server.failDetail) return response(500, { error: 'internal error' });
      const item = server.sessions.get(id);
      if (!item) return response(404, { error: 'unknown session' });
      return response(200, Object.assign({}, item, {
        lineage: server.lineage.get(id) || [lineageItem(item)],
        host_info: server.hosts.find((host) => host.name === item.host),
        resume_command: "ssh " + item.host + " 'claude --resume " + id + "'",
        actions: server.actions.get(id) || [],
        attach_command: server.attach.get(id),
      }));
    }

    return response(404, { error: 'no such route' });
  }

  function lineageItem(item) {
    return {
      session_id: item.session_id,
      name: item.name,
      state: item.state,
      lineage_kind: item.lineage_kind,
      started_at: item.started_at,
      ended_at: item.ended_at,
    };
  }

  return {
    server, calls, fetch, row, event, lineageItem, action, activityItem, activitySession, link,
    now, iso,
    usageRow, usageSum, usageOf, usageProvider, usageSpan,
  };
}

const SECOND = 1000;

module.exports = { makeApi, MINUTE, HOUR };

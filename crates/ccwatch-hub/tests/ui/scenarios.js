// ccwatch 내장 UI의 확인 목록입니다 (node). harness.js가 부릅니다.
//
// 명세(docs/tasks/m2.md)의 화면 동작을 봅니다.
// - §2 확인함: 요약 숫자는 확인하지 않은 죽음·오류만 세고, 확인한 행은 입력 대기 뒤로
//   정렬되며, 단추는 `X-Requested-With` 머리글로 허브에 알립니다.
// - §3 상세 화면: 같은 페이지에서 열리고, 머리글·명령·계보·타임라인·"더 보기"가
//   있으며, 실시간 신호를 받습니다.
// - §4 필터: 프로젝트·진입점 필터가 주소 조각에 남습니다. "발견됨" 표시.
// - §5 알림 기록이 목록 아래에 표시됩니다.
// - M7 2단계 흐름 보기: 순수 모형(`FlowModel`)의 규칙과 `#/flow` 화면(라우팅·그리기·
//   실시간·숨김·일시정지)을 봅니다.
// - M7 3단계 다시보기: 순수 블록(`FlowReplay`: 가상 시계·대본·재생기)의 규칙과
//   `#/flow?from=&to=` 화면(조판·진행 막대·배속·등장 효과·거절·실시간 무시·"지금으로")를
//   봅니다.
// - M7 4단계 대화 흐름: 순수 블록(`SeqModel`: 행으로 묶기·좌표·mermaid 글)의 규칙과 세션
//   상세의 "대화 흐름" 부분(읽기·"이전 더 보기"·실시간·따라 내려가기·실패·내려받기)을
//   봅니다.

'use strict';

const assert = require('node:assert/strict');
const { MINUTE, HOUR } = require('./api');

function settle(ms) {
  return new Promise((resolve) => setTimeout(resolve, ms === undefined ? 40 : ms));
}

// 목록·상세 시험용 세션들입니다.
function seed(api) {
  const { server, row, now, iso } = api;
  const put = (id, extra) => server.sessions.set(id, row(id, extra));
  put('s-dead-1', {
    display_state: 'dead', state: 'dead', name: '죽은 세션 하나', claude_pid: 4412,
    last_event_at: iso(now - 2 * HOUR),
  });
  put('s-dead-2', {
    display_state: 'dead', state: 'dead', name: '죽은 세션 둘', last_event_at: iso(now - 3 * HOUR),
  });
  put('s-dead-3', {
    display_state: 'dead', state: 'dead', name: '확인한 죽음', acked: true,
    acked_at: iso(now - HOUR), last_event_at: iso(now - 4 * HOUR),
  });
  put('s-err-1', {
    display_state: 'errored', state: 'errored', name: '오류 하나', last_event_at: iso(now - 5 * MINUTE),
  });
  put('s-err-2', {
    display_state: 'errored', state: 'errored', name: '확인한 오류', acked: true,
    acked_at: iso(now - 2 * MINUTE), last_event_at: iso(now - 6 * MINUTE),
  });
  put('s-wait', {
    display_state: 'waiting_input', state: 'waiting_input', name: '입력 대기 세션',
    entrypoint: 'cli', model: 'claude-sonnet-5-5', permission_mode: 'default',
    last_event_at: iso(now - 7 * MINUTE),
  });
  put('s-idle', {
    display_state: 'idle', state: 'waiting_input', name: '오래 기다린 세션',
    state_since: iso(now - 60 * MINUTE), last_event_at: iso(now - 8 * MINUTE),
  });
  put('s-found', {
    origin: 'heartbeat', last_event_at: null, name: '발견된 세션', entrypoint: 'claude-desktop',
  });
  // 하트비트로 찾았지만 이미 이벤트를 받은 세션입니다. "발견됨"이 붙지 않습니다.
  put('s-former', { origin: 'heartbeat', name: '옛날에 발견된 세션' });
  put('s-cli', {
    name: 'CLI 세션', entrypoint: 'cli', project: '~/working/tools/ccwatch',
    last_event_at: iso(now - 9 * MINUTE),
  });
  put('s-sdk', {
    name: 'SDK 세션', entrypoint: 'sdk-cli', project: '~/Documents/Notes',
    last_event_at: iso(now - 10 * MINUTE),
  });
  put('s-mac-c', {
    host: 'mac-c', host_id: 2, name: '미니 세션', entrypoint: 'claude-vscode',
    last_event_at: iso(now - 11 * MINUTE),
  });
  put('s-ended', {
    display_state: 'ended', state: 'ended', name: '끝난 세션', end_reason: 'other',
    ended_at: iso(now - MINUTE),
  });
  server.events.set('s-wait', [
    api.event(5, 'PostToolUse', { tool_name: 'Read' }),
    api.event(4, 'PreToolUse', { tool_name: 'Read' }),
    api.event(3, 'UserPromptSubmit', { prompt_kind: 'system' }),
    api.event(2, 'Stop'),
    api.event(1, 'UserPromptSubmit', { prompt_excerpt: '빌드해 줘' }),
  ]);
  server.lineage.set('s-wait', [
    {
      session_id: 's-old', name: '옛 세션', state: 'ended', lineage_kind: 'clear',
      started_at: iso(now - 2 * HOUR), ended_at: iso(now - HOUR),
    },
    {
      session_id: 's-wait', name: '입력 대기 세션', state: 'waiting_input', lineage_kind: 'clear',
      started_at: iso(now - HOUR), ended_at: null,
    },
    {
      session_id: 's-child', name: '새 세션', state: 'working', lineage_kind: 'compact',
      started_at: iso(now - MINUTE), ended_at: null,
    },
  ]);
}

// 페이지를 읽는 도구들입니다.
function readers(page) {
  const doc = page.document;
  const element = (id) => doc.getElementById(id);
  const kids = (node) => node.childNodes.filter((child) => child.nodeType === 1);
  const text = (node) => (node ? node.textContent : null);
  return {
    element,
    kids,
    text,
    change: (node, value) => {
      node.value = value;
      node.dispatch('change');
    },
    rowOf: (id) => kids(element('rows')).find((tr) => tr.dataset.session === id) || null,
    ids: () => kids(element('rows')).map((tr) => tr.dataset.session),
    counts: () => kids(element('counts')).map((node) => ({
      cls: node.className,
      n: text(node.querySelector('.n')),
      label: text(node.querySelector('.l')),
    })),
    badges: (node) => kids(kids(node)[0])
      .filter((kid) => kid.className.split(/\s+/).includes('badge')).map(text),
    headBadges: () => kids(element('detail-head'))
      .filter((kid) => kid.className === 'badge is-acked').map(text),
    cells: (node) => kids(node).map(text),
  };
}

// `extra`는 페이지 스크립트에 추가로 보이게 할 전역입니다(harness.js의 `boot`).
async function openPage(env, api, hash, extra) {
  const page = env.boot(env.script, env.html, hash || '', api, extra);
  await settle();
  return page;
}

const urls = (calls) => calls.map((call) => call.url);

// ---- 휴대폰 화면 (M4 §5) ----

const { createLayout, PHONE_WIDTH } = require('./layout');

// CSS 에서 `blockStart` 로 시작하는 규칙의 `declaration` 을 뺀 페이지입니다. 규칙이
// 빠지면 배치 모형이 잡아내는지 확인할 때 씁니다.
function withoutDeclaration(html, blockStart, declaration) {
  const start = html.indexOf(blockStart);
  assert.ok(start >= 0, `${blockStart} is in the page`);
  const open = html.indexOf('{', start);
  const close = html.indexOf('}', open);
  const block = html.slice(open, close);
  assert.ok(block.includes(declaration), `${declaration} is declared in ${blockStart}`);
  return html.slice(0, open) + block.replace(declaration, '') + html.slice(close);
}

async function phoneScenario(env) {
  await env.check('홈 화면에 추가하기 위한 매니페스트와 아이콘 연결이 페이지에 있습니다', () => {
    assert.ok(env.html.includes('<link rel="manifest" href="/manifest.webmanifest">'),
      'the manifest link');
    assert.ok(env.html.includes('<link rel="icon" href="/icon.svg" type="image/svg+xml">'),
      'the icon link');
    assert.equal(env.html.match(/rel="manifest"/g).length, 1);
    // 서비스 워커는 없습니다. 허브가 평문 HTTP 로 도는 tailnet 안에서는 못 씁니다.
    assert.ok(!/serviceWorker/i.test(env.html));
    assert.ok(!/<script[^>]*\ssrc=/.test(env.html), 'the page is still one self-contained script');
  });

  await env.check('좁은 화면의 규칙: 긴 글은 꺾이고 누르는 것은 44px 이상, 필터는 접힙니다', () => {
    const layout = createLayout(env.html);
    // 긴 글(이름·프롬프트 앞부분·경로·명령)은 어디서든 꺾입니다.
    for (const selector of ['.sessions .nm', '.sessions .sub', '.sessions .proj']) {
      assert.ok(layout.hasDeclaration(selector, 'overflow-wrap', 'anywhere', true), selector);
    }
    for (const selector of ['.cmd code', '.facts dd', '.ev .evd', '.ev .evn', '.dhead .dtitle',
      '.dhead .where', '.dnote', '.ahrow .by', '.ahrow .dt', '.lineage a', '.lineage .meta',
      '.hrow .err', '.chip .name', '.btn']) {
      assert.ok(layout.hasDeclaration(selector, 'overflow-wrap', 'anywhere', false), selector);
    }
    // 누르는 것은 44px 이상입니다(단추·기기 띠·선택 상자·필터 줄·카드·링크).
    for (const selector of ['.btn', '.chip', 'select', '.back', '.filter-toggle', '.sessions tr']) {
      assert.ok(layout.hasDeclaration(selector, 'min-height', '44px', true), selector);
    }
    // 필터 줄은 좁은 화면에서만 있습니다. 넓은 화면에서는 숨겨져 선택 상자가 늘
    // 보입니다(넓은 화면은 그대로입니다).
    assert.ok(layout.hasDeclaration('.filter-toggle', 'display', 'none', false));
    assert.ok(layout.hasDeclaration('.filter-toggle', 'display', 'flex', true));
    assert.ok(layout.hasDeclaration('.filters[data-open="false"] .filter-panel', 'display', 'none', true));
    // 카드가 담기는 표의 최소 너비가 글자 하나 때문에 늘어나지 않습니다.
    assert.ok(layout.hasDeclaration('.sessions tbody', 'grid-template-columns', 'minmax(0, 1fr)', true));
    assert.ok(layout.hasDeclaration('.sessions .nm', 'min-width', '0', true));
    // 선택 상자는 글자를 꺾지 못하니 상자 자체를 화면 안으로 묶습니다.
    assert.ok(layout.hasDeclaration('select', 'max-width', '100%', true));
    assert.equal(PHONE_WIDTH, 360);
    assert.equal(layout.contentWidth, 328, '360 − 좌우 1rem');
  });

  await env.check('필터는 "필터 (n)" 한 줄로 접히고 n 은 켜진 선택 상자의 수입니다', async () => {
    const api = env.makeApi();
    seed(api);
    const page = await openPage(env, api);
    const view = readers(page);
    const filters = view.element('filters');
    const toggle = view.element('filter-toggle');
    const count = view.element('filter-count');
    assert.equal(filters.dataset.open, 'false', 'collapsed when the page opens');
    assert.equal(toggle.getAttribute('aria-expanded'), 'false');
    assert.equal(toggle.dataset.active, 'false');
    assert.equal(count.textContent, '(0)');

    // 누르면 열리고, 다시 누르면 닫힙니다.
    toggle.click();
    assert.equal(filters.dataset.open, 'true');
    assert.equal(toggle.getAttribute('aria-expanded'), 'true');
    toggle.click();
    assert.equal(filters.dataset.open, 'false');
    assert.equal(toggle.getAttribute('aria-expanded'), 'false');

    // 선택 상자가 바뀌면 수가 따라갑니다. "종료 포함"은 선택 상자가 아니라 세지
    // 않습니다. 접힌 채로도 수가 보입니다.
    view.change(view.element('host-filter'), 'mac-b');
    assert.equal(count.textContent, '(1)');
    view.change(view.element('state-filter'), 'dead');
    assert.equal(count.textContent, '(2)');
    assert.equal(toggle.dataset.active, 'true');
    assert.equal(filters.dataset.open, 'false', 'changing a select does not open the panel');
    view.element('ended-toggle').checked = true;
    view.element('ended-toggle').dispatch('change');
    await settle();
    assert.equal(count.textContent, '(2)', '"종료 포함" is not counted');
    view.change(view.element('entrypoint-filter'), 'cli');
    assert.equal(count.textContent, '(3)');
    view.change(view.element('project-filter'), '~/Documents/Notes');
    assert.equal(count.textContent, '(4)');
    // 필터를 켜도 목록은 거칩니다.
    assert.deepEqual(view.ids(), []);
    view.change(view.element('host-filter'), '');
    view.change(view.element('state-filter'), '');
    view.change(view.element('entrypoint-filter'), '');
    assert.equal(count.textContent, '(1)');
    view.change(view.element('project-filter'), '');
    assert.equal(count.textContent, '(0)');
    assert.equal(toggle.dataset.active, 'false');
    // 네 선택 상자는 문서에 그대로 있습니다. 접는 것은 보임 여부일 뿐입니다.
    for (const id of ['host-filter', 'state-filter', 'project-filter', 'entrypoint-filter']) {
      assert.ok(view.element(id), `#${id}`);
    }
    view.change(view.element('host-filter'), 'mac-c');

    // 주소에 적힌 필터로 다시 열어도 접힌 채로 수만 보입니다.
    const again = await openPage(env, api, '#/?host=mac-c&state=working');
    const againView = readers(again);
    assert.equal(againView.element('filters').dataset.open, 'false');
    assert.equal(againView.element('filter-count').textContent, '(2)');
    assert.deepEqual(againView.ids(), ['s-mac-c']);
  });

  await env.check('360px 화면에서 목록·상세의 어느 요소도 화면보다 넓어지지 않습니다 (배치 모형)', async () => {
    const api = env.makeApi();
    const long = 'x'.repeat(400);
    const longHost = 'wsl-with-a-very-long-device-name-0123456789-'.repeat(6);
    const deepPath = '/' + Array.from({ length: 14 }, (_, at) => `very-long-directory-${at}`).join('/');
    const longId = 'p-' + 'x'.repeat(300);
    api.server.hosts[0].name = longHost;
    const put = (id, extra) => api.server.sessions.set(id, api.row(id, Object.assign({
      host: longHost, name: long, cwd: deepPath, project: '~/working/' + long, model: long,
      permission_mode: long, last_tool: long, last_prompt_excerpt: long, entrypoint: long,
    }, extra)));
    put(longId, {});
    put('p-approval', { display_state: 'needs_approval', state: 'needs_approval' });
    put('p-dead', { display_state: 'dead', state: 'dead', claude_pid: 987654321 });
    put('p-found', { origin: 'heartbeat', last_event_at: null });
    api.server.notifications = [{
      episode: 'offline:' + long, kind: 'offline', session_id: null, host: longHost,
      created_at: api.iso(api.now - MINUTE), sent_at: null, status: 'failed', attempts: 4,
      last_error: long, suppressed: null,
    }];
    api.server.events.set(longId, [
      api.event(1, long, {
        tool_name: long, prompt_excerpt: long, notification_type: long, agent_type: long,
        source: long, reason: long, error: long,
      }),
      api.event(2, 'UserPromptSubmit', { prompt_excerpt: long }),
    ]);
    api.server.lineage.set(longId, [
      {
        session_id: 'p-old', name: long, state: 'ended', lineage_kind: long,
        started_at: api.iso(api.now), ended_at: api.iso(api.now),
      },
      {
        session_id: longId, name: long, state: 'working', lineage_kind: 'clear',
        started_at: api.iso(api.now), ended_at: null,
      },
    ]);
    api.server.actions.set(longId, [api.action({
      session_id: longId, kind: 'kill', status: 'rejected', requested_by: 'ui@' + long,
      result_detail: long,
    })]);
    api.server.attach.set(longId, `ssh ${longHost} -t tmux -L ccwatch attach -t ccw-0a1b2c3d`);

    const page = await openPage(env, api);
    const view = readers(page);
    const layout = createLayout(env.html, page.document);
    const offenders = [];
    const scan = (id) => {
      for (const offender of layout.offenders(view.element(id))) {
        offenders.push(`${id}: ${offender.describe} needs ${offender.need}px`);
      }
    };
    for (const id of ['counts', 'hosts', 'filters', 'rows', 'history-rows']) scan(id);
    // 선택 상자 네 개는 접혀 있어도 문서에 있습니다. 펼침 단추를 더한 너비가 본문 안에 듭니다.
    for (const id of ['host-filter', 'state-filter', 'project-filter', 'entrypoint-filter']) {
      const need = layout.forced(view.element(id), layout.rootCtx).min;
      assert.ok(need <= layout.contentWidth, `${id} needs ${need}px`);
    }
    assert.deepEqual(offenders, [], 'the list fits in 360px');

    page.location.hash = '#/s/' + longId;
    await settle();
    assert.equal(view.element('detail-view').hidden, false);
    for (const id of ['detail-head', 'detail-facts', 'detail-cmds', 'action-buttons',
      'action-history', 'lineage', 'timeline']) {
      scan(id);
    }
    assert.deepEqual(offenders, [], 'the detail fits in 360px');

    // 모형이 규칙이 빠지는 것을 실제로 잡는지 확인합니다. 명령 칸에서 `anywhere`
    // 를 빼면 긴 기기 이름·세션 id·붙기 명령이 든 세 줄이 모두 화면보다 넓어져야
    // 합니다.
    const weakened = createLayout(
      withoutDeclaration(env.html, '.cmd code {', 'overflow-wrap: anywhere;'), page.document);
    const caught = weakened.offenders(view.element('detail-cmds'))
      .map((offender) => `${offender.describe} needs ${offender.need}px`);
    assert.equal(caught.length, 3, caught.join('\n'));
    for (const line of caught) {
      assert.match(line, /^div\.cmd > /, line);
      assert.match(line, /needs \d{3,}px of \d{3,}px/, line);
    }
    // 규칙이 있으면 같은 세 줄이 본문 안에 듭니다.
    assert.deepEqual(layout.offenders(view.element('detail-cmds')), []);
  });
}

async function listScenario(env) {
  const api = env.makeApi();
  seed(api);
  const page = await openPage(env, api);
  const ui = readers(page);
  const { element, change, rowOf } = ui;

  await env.check('요약 숫자는 확인하지 않은 죽음·오류만 셉니다', () => {
    const counts = ui.counts();
    assert.deepEqual(counts.map((count) => count.n), ['0', '1', '2', '0']);
    assert.match(counts[0].label, /승인 대기/);
    assert.match(counts[1].label, /오류.*확인함 1$/);
    assert.match(counts[2].label, /죽음.*\(미확인\) · 확인함 1$/);
    assert.match(counts[3].label, /연락 끊김/);
  });

  await env.check('처음 목록을 읽기 전에는 "없습니다"가 아니라 "불러오는 중"입니다', async () => {
    const fresh = env.boot(env.script, env.html, '', env.makeApi());
    const view = readers(fresh);
    const empty = fresh.document.getElementById('empty');
    assert.equal(empty.hidden, false);
    assert.match(empty.textContent, /불러오는 중/);
    // 아직 알림 기록을 읽지 않았으므로 "보낸 알림이 없습니다"도 아닙니다.
    assert.equal(fresh.document.getElementById('history-rows').childNodes.length, 0);
    // 빈 허브입니다. 읽고 나면 그제야 "없습니다"를 알립니다.
    await settle(80);
    assert.match(empty.textContent, /보일 세션이 없습니다/);
    const history = view.kids(fresh.document.getElementById('history-rows'));
    assert.deepEqual(history.map(view.text), ['보낸 알림이 없습니다.']);
    // 필터가 있는데 아무것도 없으면 필터를 의심하게 알립니다.
    view.change(fresh.document.getElementById('state-filter'), 'needs_approval');
    assert.match(empty.textContent, /조건에 맞는 세션이 없습니다/);
  });

  await env.check('확인한 죽음·오류 행은 입력 대기 뒤, 유휴 앞으로 정렬됩니다', () => {
    assert.deepEqual(ui.ids(), [
      's-err-1', 's-dead-1', 's-dead-2',
      's-former', 's-cli', 's-sdk', 's-mac-c', 's-found',
      's-wait', 's-err-2', 's-dead-3', 's-idle',
    ]);
  });

  await env.check('"발견됨"은 아직 이벤트 없는 하트비트 출처 세션에만 붙습니다', () => {
    assert.deepEqual(ui.badges(rowOf('s-found')), ['발견됨']);
    for (const id of ['s-former', 's-dead-1', 's-wait', 's-cli']) {
      assert.deepEqual(ui.badges(rowOf(id)), [], id);
    }
  });

  await env.check('확인한 행에는 "확인함"이 붙습니다', () => {
    assert.deepEqual(ui.badges(rowOf('s-dead-3')), ['확인함']);
    assert.deepEqual(ui.badges(rowOf('s-err-2')), ['확인함']);
  });

  await env.check('기기·상태 필터는 주소 조각에 남고 방문 기록에 항목을 만들지 않습니다', () => {
    change(element('host-filter'), 'mac-b');
    assert.equal(page.location.hash, '#/?host=mac-b');
    assert.ok(!ui.ids().includes('s-mac-c'));
    change(element('state-filter'), 'dead');
    assert.equal(page.location.hash, '#/?host=mac-b&state=dead');
    assert.deepEqual(ui.ids(), ['s-dead-1', 's-dead-2', 's-dead-3']);
    // 필터를 바꿀 때 주소는 바뀌지만(제일 앞의 `#/`는 첫 화면을 그리며 바꾼 것입니다)
    // 방문 기록의 새 항목이 아니라 같은 항목을 고친 것입니다.
    assert.deepEqual(page.historyCalls.slice(-2), ['#/?host=mac-b', '#/?host=mac-b&state=dead']);
    change(element('host-filter'), '');
    change(element('state-filter'), '');
    assert.equal(page.location.hash, '#/');
  });

  await env.check('프로젝트 선택지는 도메인별로 묶입니다', () => {
    const select = element('project-filter');
    const groups = ui.kids(select).filter((node) => node.tagName === 'OPTGROUP');
    assert.equal(ui.kids(select)[0].textContent, '전체');
    assert.deepEqual(groups.map((group) => group.label),
      ['~/Documents', '~/working/apps', '~/working/tools']);
    assert.deepEqual(ui.kids(groups[1]).map((option) => [option.value, option.textContent]),
      [['~/working/apps/project-a', 'project-a']]);
  });

  await env.check('프로젝트·진입점 필터가 행을 거리고 주소에 남습니다', () => {
    change(element('project-filter'), '~/working/tools/ccwatch');
    assert.equal(page.location.hash,
      '#/?' + new URLSearchParams({ project: '~/working/tools/ccwatch' }).toString());
    assert.deepEqual(ui.ids(), ['s-cli']);
    change(element('project-filter'), '');
    change(element('entrypoint-filter'), 'sdk');
    assert.equal(page.location.hash, '#/?entrypoint=sdk');
    assert.deepEqual(ui.ids(), ['s-sdk']);
    change(element('entrypoint-filter'), 'desktop');
    assert.deepEqual(ui.ids(), ['s-found']);
    change(element('entrypoint-filter'), 'ide');
    assert.deepEqual(ui.ids(), ['s-mac-c']);
    change(element('entrypoint-filter'), 'unknown');
    assert.ok(ui.ids().includes('s-dead-1'));
    assert.ok(!ui.ids().includes('s-found') && !ui.ids().includes('s-sdk'));
    change(element('entrypoint-filter'), '');
    assert.equal(page.location.hash, '#/');
  });

  await env.check('행의 이름은 상세 화면으로 가는 링크입니다', () => {
    assert.equal(rowOf('s-wait').querySelector('a').href, '#/s/s-wait');
  });

  rowOf('s-wait').click();
  await settle();
  await env.check('행을 누르면 같은 페이지에서 상세 화면이 열립니다', () => {
    assert.equal(page.location.hash, '#/s/s-wait');
    assert.equal(element('list-view').hidden, true);
    assert.equal(element('detail-view').hidden, false);
    assert.equal(element('back').hidden, false);
    assert.equal(element('back').href, '#/');
    assert.equal(element('detail-status').hidden, true);
  });

  page.location.hash = '#/';
  await settle();
  element('ended-toggle').checked = true;
  element('ended-toggle').dispatch('change');
  await settle();
  await env.check('"종료 포함"을 켜면 끝난 세션이 맨 뒤에 옵니다', () => {
    assert.ok(urls(api.calls).includes('/api/v1/sessions?all=1'));
    assert.equal(ui.ids().at(-1), 's-ended');
    element('ended-toggle').checked = false;
    element('ended-toggle').dispatch('change');
  });
  await settle();

  await env.check('실시간 신호가 오면 목록의 행과 요약 숫자가 바뀝니다', () => {
    const changed = api.row('s-wait', {
      display_state: 'needs_approval', state: 'needs_approval', last_tool: 'Bash',
    });
    page.live().emit('session', changed);
    assert.equal(ui.ids()[0], 's-wait');
    assert.equal(ui.counts()[0].n, '1');
    assert.match(ui.cells(rowOf('s-wait'))[0], /승인 대기/);
    // 바뀐 행은 목록에 그대로 남습니다(상세 화면을 열면 그 행을 씁니다).
    assert.equal(rowOf('s-wait').querySelector('a').href, '#/s/s-wait');
  });

  await env.check('기기가 끊기면 그 세션은 "모름"이고, 깨어나면 저장된 상태로 돌아옵니다', () => {
    const macC = api.server.hosts[1];
    macC.status = 'offline';
    macC.last_heartbeat_at = api.iso(api.now - 20 * MINUTE);
    page.live().emit('host', macC);
    // 허브는 끊긴 기기의 살아 있는 세션을 `unknown`으로 다시 보냅니다.
    page.live().emit('session', Object.assign({}, api.server.sessions.get('s-mac-c'), {
      display_state: 'unknown',
    }));
    assert.equal(ui.counts()[3].n, '1');
    assert.match(ui.cells(rowOf('s-mac-c'))[0], /모름$/, '?모름');
    assert.equal(ui.ids().at(-1), 's-mac-c', '"모름"은 시작 뒤, 종료 앞에 정렬됩니다');
    // 깨어납니다. 허브는 기기만 다시 보냅니다. 행은 아직 `unknown`인 채입니다.
    macC.status = 'online';
    macC.last_heartbeat_at = api.iso(api.now);
    page.live().emit('host', macC);
    assert.match(ui.cells(rowOf('s-mac-c'))[0], /작업 중$/, '▸작업 중');
    assert.equal(ui.counts()[3].n, '0');
    // `s-wait`는 앞 시나리오에서 승인 대기가 됐으므로 유휴 행과 비교합니다.
    assert.ok(ui.ids().indexOf('s-mac-c') < ui.ids().indexOf('s-idle'), '다시 작업 중 자리로(유휴보다 앞)');
  });

  api.server.notifications = [
    {
      episode: 'approval:s-err-1:t', kind: 'approval', session_id: 's-err-1', host: 'mac-b',
      created_at: api.iso(api.now - 3 * MINUTE), sent_at: api.iso(api.now - 3 * MINUTE + 2000),
      status: 'sent', attempts: 1, last_error: null, suppressed: null,
    },
    {
      episode: 'offline:mac-b:t', kind: 'offline', session_id: null, host: 'mac-b',
      created_at: api.iso(api.now - 2 * MINUTE), sent_at: null,
      status: 'failed', attempts: 4,
      last_error: 'sink 1 (ntfy): HTTP 500 Internal Server Error', suppressed: null,
    },
    {
      episode: 'summary:9', kind: 'summary', session_id: null, host: null,
      created_at: api.iso(api.now - MINUTE), sent_at: api.iso(api.now - MINUTE + 500),
      status: 'sent', attempts: 1, last_error: null, suppressed: 3,
    },
  ];
  page.location.hash = '#/?host=mac-b';
  await settle(80);
  await env.check('알림 기록이 목록 맨 아래에 표시됩니다', () => {
    const rows = ui.kids(element('history-rows'));
    assert.equal(rows.length, 3);
    const first = ui.kids(rows[0]);
    assert.deepEqual(first.slice(1).map(ui.text), ['승인 대기 오래됨', '오류 하나', '보냄']);
    assert.equal(first[2].href, '#/s/s-err-1');
    const second = ui.kids(rows[1]);
    assert.deepEqual(second.slice(1).map(ui.text),
      ['기기 끊김', 'mac-b', '실패', 'sink 1 (ntfy): HTTP 500 Internal Server Error']);
    const third = ui.kids(rows[2]);
    assert.deepEqual(third.slice(1).map(ui.text), ['요약 (3건)', '보냄']);
  });
}

async function reloadScenario(env) {
  const api = env.makeApi();
  seed(api);
  const page = await openPage(env, api, '#/?host=mac-c&state=working');
  const ui = readers(page);
  await env.check('주소에 적힌 필터로 다시 열어도 필터가 남습니다', () => {
    assert.equal(ui.element('host-filter').value, 'mac-c');
    assert.equal(ui.element('state-filter').value, 'working');
    assert.deepEqual(ui.ids(), ['s-mac-c']);
    assert.equal(ui.element('back').hidden, true);
  });

  const other = env.makeApi();
  seed(other);
  const ghost = await openPage(env, other, '#/?host=ghost&project=nope&entrypoint=bogus&state=dead');
  const ghostUi = readers(ghost);
  await env.check('쓸 수 없는 필터 값은 버립니다', () => {
    assert.equal(ghost.location.hash, '#/?state=dead');
    assert.equal(ghostUi.element('host-filter').value, '');
    assert.equal(ghostUi.element('entrypoint-filter').value, '');
    assert.deepEqual(ghostUi.ids(), ['s-dead-1', 's-dead-2', 's-dead-3']);
  });
}

async function detailScenario(env) {
  const api = env.makeApi();
  seed(api);
  const page = await openPage(env, api, '#/s/s-wait');
  const ui = readers(page);
  const { element, kids } = ui;
  const head = () => element('detail-head');

  await env.check('주소가 상세 화면이면 바로 열리고 세션과 이벤트 첫 쪽을 읽습니다', () => {
    assert.equal(element('detail-view').hidden, false);
    assert.equal(element('list-view').hidden, true);
    assert.equal(element('back').href, '#/');
    // 실시간 연결이 열리면 목록을 한 번 더 읽습니다. 부른 끝점의 종류만 봅니다. 대화
    // 흐름(M7 4단계)은 같은 끝점을 세션으로 걸러 읽습니다(시각은 그때그때 달라집니다).
    // 세션 사이 메시지 링크(M9 3단계 B)도 같은 창의 시각으로 읽습니다.
    const unique = [...new Set(urls(api.calls)
      .map((url) => (url.startsWith('/api/v1/activity?') ? '<activity>'
        : (url.startsWith('/api/v1/links?') ? '<links>' : url))))].sort();
    assert.deepEqual(unique, [
      '/api/v1/hosts',
      '/api/v1/notifications?limit=50',
      '/api/v1/sessions/s-wait',
      '/api/v1/sessions/s-wait/events?limit=200',
      '/api/v1/sessions?all=0',
      '<activity>',
      '<links>',
    ]);
    assert.ok(api.calls.filter((call) => call.url.startsWith('/api/v1/activity?'))
      .every((call) => call.url.startsWith('/api/v1/activity?session=s-wait&')), 'session-scoped');
    assert.ok(api.calls.filter((call) => call.url.startsWith('/api/v1/links?'))
      .every((call) => call.url.startsWith('/api/v1/links?session=s-wait&')), 'session-scoped links');
  });

  await env.check('머리글: 상태 기호와 이름, 기기와 작업 폴더', () => {
    assert.ok(head().className.includes('s-waiting_input'));
    assert.equal(head().querySelector('.ico').textContent, '▮');
    assert.equal(head().querySelector('.lbl').textContent, '입력 대기');
    assert.equal(head().querySelector('.dtitle').textContent, '입력 대기 세션');
    assert.equal(head().querySelector('.where').textContent,
      'mac-b · /Users/alice/working/apps/project-a');
    assert.equal(element('ack'), null, '살아 있는 세션에는 "확인함" 단추가 없습니다');
  });

  await env.check('머리글: 프로젝트·진입점·pid·모델·권한 모드·시작·지속', () => {
    const facts = kids(element('detail-facts'));
    const pairs = {};
    for (let at = 0; at < facts.length; at += 2) pairs[facts[at].textContent] = facts[at + 1].textContent;
    assert.equal(pairs['기기'], 'mac-b');
    assert.equal(pairs['프로젝트'], '~/working/apps/project-a');
    assert.equal(pairs['진입점'], 'CLI (cli)');
    assert.equal(pairs['pid'], '4242');
    assert.equal(pairs['모델'], 'claude-sonnet-5-5');
    assert.equal(pairs['권한 모드'], 'default');
    // 자정 직후에는 시작 시각에 날짜가 앞서므로 끝의 시각만 봅니다.
    assert.match(pairs['시작'], /\d\d:\d\d$/);
    assert.match(pairs['지속'], /^\d+(초|분)$/);
  });

  const commands = () => kids(element('detail-cmds'));
  await env.check('이어 가기 명령과 세션 id를 복사할 수 있습니다', () => {
    assert.deepEqual(commands().map((row) => row.querySelector('code').textContent),
      ["ssh mac-b 'claude --resume s-wait'", 's-wait']);
    assert.deepEqual(commands().map((row) => row.querySelector('.cl').textContent),
      ['이어 가기', '세션 id']);
  });

  const copied = [];
  page.sandbox.navigator.clipboard = {
    writeText: async (text) => {
      copied.push(text);
    },
  };
  const firstCopy = commands()[0].querySelector('button');
  firstCopy.click();
  await settle();
  await env.check('복사 단추는 Clipboard API를 씁니다', () => {
    assert.deepEqual(copied, ["ssh mac-b 'claude --resume s-wait'"]);
    assert.equal(firstCopy.textContent, '복사됨');
  });

  page.sandbox.navigator.clipboard = undefined;
  const secondCode = commands()[1].querySelector('code');
  const secondCopy = commands()[1].querySelector('button');
  secondCopy.click();
  await settle();
  await env.check('Clipboard API가 없으면(http://) 글자를 골라 둡니다', () => {
    assert.equal(copied.length, 1);
    assert.equal(page.document.ranges.at(-1).selected, secondCode);
    assert.equal(page.selection.ranges.length, 1);
    assert.match(secondCopy.textContent, /^선택함/);
  });

  await env.check('계보: 조상부터 자손까지, 각 항목은 그 세션의 상세로 갑니다', () => {
    const items = kids(element('lineage'));
    assert.equal(items.length, 3);
    assert.equal(items[0].querySelector('a').href, '#/s/s-old');
    assert.match(items[0].textContent, /종료.*clear/);
    assert.equal(items[1].querySelector('a'), null);
    assert.match(items[1].textContent, /입력 대기 세션 \(현재 세션\)/);
    assert.ok(items[1].className.includes('is-current'));
    assert.equal(items[2].querySelector('a').href, '#/s/s-child');
    assert.match(items[2].textContent, /compact/);
  });

  const timeline = () => kids(element('timeline'));
  const labelled = (li) => {
    const cells = kids(li);
    return [cells[1].textContent, cells[2].textContent];
  };
  await env.check('타임라인: 시각, 한국어 이벤트 이름, 도구·종류·앞부분. 시스템 메시지는 글을 보이지 않습니다', () => {
    assert.deepEqual(timeline().map(labelled), [
      ['도구 끝', 'Read'],
      ['도구 시작', 'Read'],
      ['프롬프트', '(시스템 메시지)'],
      ['턴 끝', ''],
      ['프롬프트', '“빌드해 줘”'],
    ]);
    assert.ok(timeline().every((li) => /\d\d:\d\d:\d\d$/.test(kids(li)[0].textContent)));
    assert.equal(element('timeline-empty').hidden, true);
    assert.equal(element('more').hidden, true, '더 읽을 이벤트가 없으면 단추가 없습니다');
  });

  const eventsCalls = () => api.calls
    .filter((call) => call.url === '/api/v1/sessions/s-wait/events?limit=200').length;
  const before = eventsCalls();
  api.server.events.get('s-wait')
    .unshift(api.event(6, 'PermissionRequest', { tool_name: 'Bash' }));
  const changed = api.row('s-wait', {
    display_state: 'needs_approval', state: 'needs_approval', last_tool: 'Bash',
  });
  page.live().emit('session', changed);
  page.live().emit('session', changed);
  await env.check('열린 세션의 실시간 신호는 머리글을 바로 바꿉니다', () => {
    assert.ok(head().className.includes('s-needs_approval'));
    assert.equal(head().querySelector('.lbl').textContent, '승인 대기');
    assert.equal(timeline().length, 5, '이벤트는 잠시 뒤에 읽습니다');
  });
  await settle(1300);
  await env.check('새 이벤트는 실시간 신호가 온 뒤 1초에 한 번만 다시 읽어 앞에 끼웁니다', () => {
    assert.equal(eventsCalls(), before + 1);
    assert.deepEqual(labelled(timeline()[0]), ['승인 요청', 'Bash']);
    assert.equal(timeline().length, 6);
  });

  // "더 보기": 이벤트가 450개인 세션입니다.
  api.server.sessions.set('s-many', api.row('s-many', { name: '많은 세션' }));
  api.server.events.set('s-many', Array.from({ length: 450 }, (_, at) =>
    api.event(450 - at, 'PostToolUse', { tool_name: 'Read' })));
  page.location.hash = '#/s/s-many';
  await settle();
  await env.check('"더 보기"는 더 오래된 이벤트를 쪽마다 읽습니다', () => {
    assert.equal(timeline().length, 200);
    assert.equal(element('more').hidden, false);
    element('more').click();
  });
  await settle();
  await env.check('"더 보기" 한 번째: 200개 더', () => {
    assert.equal(timeline().length, 400);
    assert.ok(urls(api.calls).includes(
      '/api/v1/sessions/s-many/events?limit=200&before_seq=251'));
    assert.equal(element('more').hidden, false);
    element('more').click();
  });
  await settle();
  await env.check('"더 보기" 두 번째: 남은 50개. 다 읽으면 단추가 사라집니다', () => {
    assert.equal(timeline().length, 450);
    assert.ok(urls(api.calls).includes(
      '/api/v1/sessions/s-many/events?limit=200&before_seq=51'));
    assert.equal(element('more').hidden, true);
    const seqs = timeline().length;
    assert.equal(seqs, 450);
  });

  page.location.hash = '#/s/s-dead-1';
  await settle();
  await env.check('죽은 세션에는 "확인함" 단추가 있습니다', () => {
    assert.ok(head().className.includes('s-dead'));
    assert.equal(element('ack').textContent, '확인함');
    element('ack').click();
  });
  await settle();
  await env.check('"확인함"은 X-Requested-With 머리글로 POST하고 단추가 사라집니다', () => {
    const posts = api.calls.filter((call) => call.method === 'POST');
    assert.equal(posts.length, 1);
    assert.equal(posts[0].url, '/api/v1/sessions/s-dead-1/ack');
    assert.deepEqual(JSON.parse(JSON.stringify(posts[0].headers)), { 'X-Requested-With': 'ccwatch' });
    assert.equal(element('ack'), null);
    assert.deepEqual(ui.headBadges(), ['확인함']);
    assert.equal(api.server.sessions.get('s-dead-1').acked, true);
  });

  api.server.ackStatus.set('s-err-1', 409);
  page.location.hash = '#/s/s-err-1';
  await settle();
  await env.check('허브가 거절하면(409) 이유를 알리고 단추를 남겨 둡니다', () => {
    assert.ok(element('ack'));
    element('ack').click();
  });
  await settle();
  await env.check('409: 세션이 살아 있음을 알립니다', () => {
    assert.ok(head().textContent.includes('세션이 살아 있어 확인할 수 없습니다.'));
    assert.ok(element('ack'));
    assert.equal(api.server.sessions.get('s-err-1').acked, false);
  });

  await env.check('목록으로 돌아가면 숫자가 줄고 행에 표시가 붙습니다', async () => {
    page.location.hash = '#/?host=mac-b&state=dead';
    await settle();
    assert.equal(element('list-view').hidden, false);
    assert.equal(element('detail-view').hidden, true);
    assert.equal(element('host-filter').value, 'mac-b');
    assert.equal(element('state-filter').value, 'dead');
    assert.equal(ui.counts()[2].n, '1');
    assert.match(ui.counts()[2].label, /확인함 2$/);
    // 확인하지 않은 죽음이 먼저이고, 확인한 둘은 최근 것부터입니다.
    assert.deepEqual(ui.ids(), ['s-dead-2', 's-dead-1', 's-dead-3']);
    assert.deepEqual(ui.badges(ui.rowOf('s-dead-1')), ['확인함']);
  });

  page.location.hash = '#/s/s-dead-2';
  await settle();
  await env.check('"목록" 링크는 필터가 남은 목록을 가리킵니다', () => {
    assert.equal(element('back').href, '#/?host=mac-b&state=dead');
  });

  page.location.hash = '#/s/nope';
  await settle();
  await env.check('없는 세션은 그 사실을 알리고 "다시 시도" 단추는 두지 않습니다', () => {
    assert.equal(element('detail-view').hidden, false);
    assert.match(element('detail-status').textContent, /이 세션을 찾을 수 없습니다/);
    assert.equal(element('detail-body').hidden, true);
  });

  api.server.failDetail = true;
  page.location.hash = '#/s/s-wait';
  await settle();
  await env.check('읽지 못하면 알리고 "다시 시도"를 둡니다', () => {
    assert.match(element('detail-status').textContent, /세션을 불러오지 못했습니다/);
    assert.equal(element('detail-status').querySelector('button').textContent, '다시 시도');
    api.server.failDetail = false;
    element('detail-status').querySelector('button').click();
  });
  await settle();
  await env.check('"다시 시도"하면 상세 화면이 열립니다', () => {
    assert.equal(element('detail-status').hidden, true);
    assert.equal(head().querySelector('.dtitle').textContent, '입력 대기 세션');
  });

  api.server.detailDelayMs = 60;
  page.location.hash = '#/s/s-cli';
  await settle(15);
  await env.check('읽는 동안에는 "불러오는 중"을 보입니다', () => {
    assert.match(element('detail-status').textContent, /불러오는 중/);
    assert.equal(element('detail-body').hidden, true);
  });
  await settle(150);
  await env.check('기다리면 상세 화면이 열립니다', () => {
    assert.equal(element('detail-status').hidden, true);
    assert.equal(head().querySelector('.dtitle').textContent, 'CLI 세션');
    assert.equal(timeline().length, 0);
    assert.equal(element('timeline-empty').hidden, false, '이벤트가 없으면 그 사실을 알립니다');
  });

  api.server.detailDelayMs = 0;
  page.location.hash = '#/s/s-wait';
  await settle();
  const beforeReset = eventsCalls();
  api.server.events.set('s-wait', [api.event(9, 'Stop')]);
  await env.check('`reset`을 받으면 열린 상세 화면을 처음부터 다시 읽습니다', async () => {
    // 보관 기간이 지나 이벤트가 지워졌습니다. `ready`는 아무 일도 하지 않아야 합니다.
    page.live().emit('ready', { server_time: api.iso(Date.now()) });
    page.live().emit('reset', { reason: 'retained' });
    await settle();
    assert.equal(eventsCalls(), beforeReset + 1);
    assert.deepEqual(timeline().map(labelled), [['턴 끝', '']], '옛 이벤트는 사라집니다');
    assert.equal(element('more').hidden, true);
  });
}

// ---- 원격 조작 (M3 §8) ----

const ACTION_ID = 'caafa479-2eb5-46ea-a355-7cb7625fe2e2';

const SECOND = 1000;

// 원격 조작 시험용 세션들입니다. 기기 `mac-b`는 kill·resume을 할 수 있고 tmux이
// 있습니다.
function seedActions(api) {
  const { server, row, now, iso } = api;
  const put = (id, extra) => server.sessions.set(id, row(id, extra));
  server.hosts[0].capabilities = { remote_actions: ['kill', 'resume'], tmux: true };
  put(ACTION_ID, {
    display_state: 'working', state: 'working', name: '마케팅 포인트 도출', claude_pid: 22380,
  });
  put('a-dead', {
    display_state: 'dead', state: 'dead', name: '죽은 세션', claude_pid: 4412,
    cwd: '/Users/alice/working/app',
  });
  put('a-ended', { display_state: 'ended', state: 'ended', name: '끝난 세션' });
  put('a-errored', { display_state: 'errored', state: 'errored', name: '오류난 세션' });
  // `mac-c`는 원격 조작을 허락하지 않습니다.
  server.hosts[1].capabilities = { remote_actions: [], tmux: false };
  put('a-mac-c', {
    host: 'mac-c', host_id: 2, display_state: 'working', state: 'working', name: 'mac-c 세션',
  });
  // `box`는 kill만, tmux 없이 resume을 광고합니다.
  server.hosts.push({
    host_id: 3, name: 'box', display_name: null, os: 'linux', agent_version: '0.1.0',
    capabilities: { remote_actions: ['kill', 'resume'], tmux: false },
    last_heartbeat_at: iso(now - 5 * SECOND), status: 'online', live_sessions: 1,
  });
  put('a-box-dead', {
    host: 'box', host_id: 3, display_state: 'dead', state: 'dead', name: '박스의 죽은 세션',
  });
  put('a-box-live', {
    host: 'box', host_id: 3, display_state: 'working', state: 'working', name: '박스의 세션',
  });
  // `off`는 꺼져 있습니다.
  server.hosts.push({
    host_id: 4, name: 'off', display_name: null, os: 'macos', agent_version: '0.1.0',
    capabilities: { remote_actions: ['kill', 'resume'], tmux: true },
    last_heartbeat_at: iso(now - 20 * MINUTE), status: 'offline', live_sessions: 1,
  });
  put('a-off-live', {
    host: 'off', host_id: 4, display_state: 'working', state: 'working', name: '꺼진 기기의 세션',
  });
  put('a-off-dead', {
    host: 'off', host_id: 4, display_state: 'dead', state: 'dead', name: '꺼진 기기의 죽은 세션',
  });
}

// 상세 화면을 열고 읽기 도구에 실시간 메시지를 흘리는 함수를 더해 돌려줍니다.
async function openDetailOf(env, api, id) {
  const page = await openPage(env, api, '#/s/' + id);
  const ui = readers(page);
  ui.emit = (type, data) => page.live().emit(type, data);
  ui.sandbox = page.sandbox;
  return ui;
}

// 상세 화면의 원격 조작 단추들입니다: `{ kind, disabled, title, text }`.
function actionButtons(ui) {
  return ui.kids(ui.element('action-buttons')).filter((node) => node.tagName === 'BUTTON')
    .map((button) => ({
      kind: button.dataset.kind,
      disabled: button.disabled,
      title: button.title,
      text: button.textContent,
    }));
}

function actionNote(ui) {
  return ui.kids(ui.element('action-buttons')).filter((node) => node.className === 'note')
    .map(ui.text);
}

// 확인 패널 안의 단추들입니다.
function confirmButtons(ui) {
  return ui.kids(ui.element('action-confirm')).flatMap((node) => ui.kids(node))
    .filter((node) => node.tagName === 'BUTTON');
}

function confirmButton(ui) {
  return confirmButtons(ui).find((node) => node.dataset.confirm) || null;
}

function confirmInput(ui) {
  return ui.kids(ui.element('action-confirm')).flatMap((node) => ui.kids(node))
    .find((node) => node.tagName === 'INPUT') || null;
}

function postCalls(api) {
  return api.calls.filter((call) => call.method === 'POST' && call.url.endsWith('/actions'));
}

// 이력 한 줄을 [시각, 종류, 상태, 요청한 곳, 결과]로 정리합니다.
function historyLine(li, ui) {
  const cells = ui.kids(li);
  const byClass = (cls) => {
    const node = cells.find((cell) => cell.className === cls);
    return node ? ui.text(node) : null;
  };
  const status = cells.find((cell) => cell.className.startsWith('st is-'));
  return [ui.text(cells[0]), byClass('k'), status ? ui.text(status) : null, byClass('by'), byClass('dt')];
}

async function actionScenario(env) {
  const api = env.makeApi();
  seedActions(api);
  const { server } = api;

  await env.check('살아 있는 세션에는 kill, 죽었거나 끝난 세션에는 resume만 보입니다', async () => {
    const cases = [
      [ACTION_ID, ['kill']],
      ['a-errored', ['kill']],
      ['a-dead', ['resume']],
      ['a-ended', ['resume']],
    ];
    for (const [id, kinds] of cases) {
      const ui = await openDetailOf(env, api, id);
      assert.deepEqual(actionButtons(ui).map((button) => button.kind), kinds, id);
      for (const button of actionButtons(ui)) {
        assert.equal(button.disabled, false, `${id}: ${button.kind} is enabled on an online host`);
        assert.equal(button.title, '', id);
        assert.equal(button.text, button.kind, 'the label is the kind itself');
      }
    }
  });

  await env.check('능력에 없는 동작은 숨겨지고, tmux 없는 resume도 숨겨집니다', async () => {
    const macC = await openDetailOf(env, api, 'a-mac-c');
    assert.deepEqual(actionButtons(macC), []);
    assert.equal(macC.element('detail-view').hidden, false);
    // `box`는 kill만 할 수 있습니다. tmux이 없어 resume은 숨겨집니다.
    const boxDead = await openDetailOf(env, api, 'a-box-dead');
    assert.deepEqual(actionButtons(boxDead), [], 'a dead session on box: no resume without tmux');
    const boxLive = await openDetailOf(env, api, 'a-box-live');
    assert.deepEqual(actionButtons(boxLive).map((button) => button.kind), ['kill']);
  });

  await env.check('기기가 꺼져 있으면 단추는 누를 수 없고 이유가 머리글에 있습니다', async () => {
    const live = await openDetailOf(env, api, 'a-off-live');
    assert.deepEqual(actionButtons(live), [{
      kind: 'kill', disabled: true, title: '기기가 연결돼 있지 않습니다', text: 'kill',
    }]);
    const dead = await openDetailOf(env, api, 'a-off-dead');
    assert.deepEqual(actionButtons(dead), [{
      kind: 'resume', disabled: true, title: '기기가 연결돼 있지 않습니다', text: 'resume',
    }]);
    // 꺼진 단추를 눌러도 패널이 열리지 않습니다.
    live.element('action-buttons').childNodes[0].click();
    assert.equal(live.element('action-confirm').hidden, true);
  });

  const page = await openDetailOf(env, api, ACTION_ID);
  const ui = page;
  await env.check('단추를 누르면 무엇이 일어날지 적힌 확인 패널이 열리고 바로 보내지 않습니다', () => {
    assert.deepEqual(actionButtons(ui).map((button) => button.kind), ['kill']);
    ui.element('action-buttons').childNodes[0].click();
    const panel = ui.element('action-confirm');
    assert.equal(panel.hidden, false);
    const lines = ui.kids(panel).map(ui.text);
    assert.equal(lines[0], '이 세션의 claude 프로세스(pid 22380)를 끝냅니다.');
    assert.match(lines[1], /세션 id의 앞 8자\(caafa479\)를 입력하세요/);
    assert.equal(confirmButton(ui).disabled, true, 'confirm starts disabled');
    assert.equal(confirmButton(ui).textContent, 'kill 실행');
    assert.ok(confirmInput(ui), 'there is an input in the page, not a prompt dialog');
    assert.equal(confirmInput(ui).value, '');
    assert.equal(postCalls(api).length, 0, 'nothing is sent before confirming');
  });

  await env.check('확인 단추는 앞 8자와 글자 하나까지 같을 때만 켜집니다', () => {
    const input = confirmInput(ui);
    const button = confirmButton(ui);
    for (const bad of ['', 'caafa47', 'caafa478', 'CAafa479', ' caafa479', ACTION_ID, 'caafa479 ']) {
      input.value = bad;
      input.dispatch('input');
      assert.equal(button.disabled, true, JSON.stringify(bad));
    }
    input.value = 'caafa479';
    input.dispatch('input');
    assert.equal(button.disabled, false, 'the exact short id');
    input.value = 'caafa4790';
    input.dispatch('input');
    assert.equal(button.disabled, true, 'one character more');
    input.value = 'caafa479';
    input.dispatch('input');
    assert.equal(button.disabled, false);
  });

  await env.check('실행하면 X-Requested-With 머리글로 짧은 id를 보내고 처리 중으로 바뀝니다', async () => {
    confirmButton(ui).click();
    await settle();
    const posts = postCalls(api);
    assert.equal(posts.length, 1);
    assert.equal(posts[0].url, `/api/v1/sessions/${ACTION_ID}/actions`);
    assert.equal(posts[0].method, 'POST');
    assert.equal(posts[0].headers['X-Requested-With'], 'ccwatch');
    assert.deepEqual(server.actionBodies.at(-1), { kind: 'kill', confirm: 'caafa479' });
    // 패널은 닫히고 단추는 막히고 안내가 보입니다.
    assert.equal(ui.element('action-confirm').hidden, true);
    assert.deepEqual(actionNote(ui), ['요청 처리 중 (kill, 대기)']);
    const buttons = actionButtons(ui);
    assert.equal(buttons.length, 1);
    assert.equal(buttons[0].disabled, true);
    assert.equal(buttons[0].title, '요청 처리 중입니다');
    // 이력의 맨 앞에 방금 만든 조작이 있습니다.
    const rows = ui.kids(ui.element('action-history'));
    assert.equal(rows.length, 1);
    assert.deepEqual(historyLine(rows[0], ui).slice(1, 3), ['kill', '대기']);
    assert.equal(ui.element('action-history-empty').hidden, true);
  });

  await env.check('실시간 action 메시지가 상태를 바꿉니다: 전달됨 → 성공', async () => {
    const made = server.actions.get(ACTION_ID)[0];
    server.sessions.get(ACTION_ID).pending_action = Object.assign({}, made, { status: 'delivered' });
    ui.emit('action', Object.assign({}, made, { status: 'delivered' }));
    assert.deepEqual(actionNote(ui), ['요청 처리 중 (kill, 전달됨)']);
    assert.equal(actionButtons(ui)[0].disabled, true);
    assert.equal(historyLine(ui.kids(ui.element('action-history'))[0], ui)[2], '전달됨');
    // 허브도 조작을 끝냈습니다. 행의 `pending_action`이 비고 이력이 바뀝니다. 끝난
    // 뒤에는 화면이 상세를 다시 읽어 허브의 계산(붙기 명령)을 반영합니다.
    const done = Object.assign({}, made, {
      status: 'succeeded',
      result_detail: 'terminated by SIGTERM',
      completed_at: api.iso(api.now),
    });
    server.sessions.get(ACTION_ID).pending_action = null;
    server.actions.set(ACTION_ID, [done]);
    ui.emit('action', done);
    await settle();
    assert.deepEqual(actionNote(ui), [], 'no note once it is over');
    assert.equal(actionButtons(ui)[0].disabled, false);
    const line = historyLine(ui.kids(ui.element('action-history'))[0], ui);
    assert.equal(line[2], '성공');
    assert.equal(line[4], 'terminated by SIGTERM');
    assert.equal(ui.kids(ui.element('action-history')).length, 1, 'the same action is updated in place');
  });

  await env.check('허브가 거절하면(409) 그 message를 패널에 보이고 패널은 열어 둡니다', async () => {
    ui.element('action-buttons').childNodes[0].click();
    const input = confirmInput(ui);
    input.value = 'caafa479';
    input.dispatch('input');
    server.actionStatus.set(ACTION_ID, {
      status: 409, error: 'busy', message: '이 세션에는 아직 끝나지 않은 원격 조작이 있습니다.',
    });
    confirmButton(ui).click();
    await settle();
    assert.equal(ui.element('action-confirm').hidden, false, 'the panel stays open');
    const texts = ui.kids(ui.element('action-confirm')).map(ui.text);
    assert.equal(texts.at(-1), '이 세션에는 아직 끝나지 않은 원격 조작이 있습니다.');
    assert.equal(confirmButton(ui).disabled, false, 'can try again');
    assert.equal(actionButtons(ui)[0].disabled, false);
    // 취소하면 패널이 닫힙니다.
    const cancel = confirmButtons(ui).find((node) => ui.text(node) === '취소');
    cancel.click();
    assert.equal(ui.element('action-confirm').hidden, true);
    server.actionStatus.delete(ACTION_ID);
  });

  await env.check('이력은 시각·종류·한국어 상태·요청한 곳·결과로 그려지고 새 것이 앞에 옵니다', async () => {
    const statuses = ['pending', 'delivered', 'succeeded', 'rejected', 'failed', 'expired'];
    const labels = ['대기', '전달됨', '성공', '거절', '실패', '만료'];
    server.actions.set('a-dead', statuses.map((status, at) => api.action({
      action_id: `bbbbbbbb-1111-4222-8333-${String(at).padStart(12, '0')}`,
      session_id: 'a-dead', kind: 'resume', status,
      requested_at: api.iso(api.now - (at + 1) * MINUTE),
      requested_by: 'ui@100.64.0.11',
      result_detail: status === 'succeeded' ? 'tmux -L ccwatch attach -t ccw-0a1b2c3d' : null,
      tmux_session: status === 'succeeded' ? 'ccw-0a1b2c3d' : null,
    })));
    const dead = await openDetailOf(env, api, 'a-dead');
    const rows = ui.kids(dead.element('action-history'));
    assert.equal(rows.length, 6);
    assert.deepEqual(rows.map((li) => historyLine(li, dead)[2]), labels);
    assert.deepEqual(rows.map((li) => historyLine(li, dead)[1]), ['resume', 'resume', 'resume', 'resume', 'resume', 'resume']);
    for (const li of rows) {
      const line = historyLine(li, dead);
      assert.match(line[0], /\d\d:\d\d:\d\d$|^\d\d-\d\d \d\d:\d\d:\d\d$/, line[0]);
      assert.equal(line[3], 'ui@100.64.0.11');
    }
    // 새 것(요청 시각이 가장 늦은 것)이 앞에 옵니다.
    const requested = rows.map((li) => li.childNodes[0].dateTime);
    assert.equal(requested[0], api.iso(api.now - MINUTE));
    assert.equal(requested.at(-1), api.iso(api.now - 6 * MINUTE));
    // 성공한 줄에는 결과 설명과 tmux 세션이 붙습니다.
    assert.equal(historyLine(rows[2], dead)[4], 'tmux -L ccwatch attach -t ccw-0a1b2c3d · tmux 세션: ccw-0a1b2c3d');
    assert.equal(dead.element('action-history-empty').hidden, true);
  });

  await env.check('resume은 default 모드로 연다고 적고, 성공하면 붙기 명령에 복사 단추가 생깁니다', async () => {
    const dead = await openDetailOf(env, api, 'a-ended');
    const buttons = actionButtons(dead);
    assert.deepEqual(buttons.map((button) => button.kind), ['resume']);
    dead.element('action-buttons').childNodes[0].click();
    const panel = dead.element('action-confirm');
    assert.equal(panel.hidden, false);
    assert.equal(ui.text(ui.kids(panel)[0]), 'ccw- tmux 세션에서 default 모드로 다시 엽니다.');
    assert.equal(confirmButton(dead).textContent, 'resume 실행');
    assert.equal(confirmButton(dead).disabled, true);
    // 붙기 명령은 아직 없습니다.
    let commands = ui.kids(dead.element('detail-cmds'));
    assert.deepEqual(commands.map((row) => ui.text(row.querySelector('.cl'))), ['이어 가기', '세션 id']);

    const input = confirmInput(dead);
    input.value = 'a-ended';
    input.dispatch('input');
    assert.equal(confirmButton(dead).disabled, false, 'a short id of a short session id is the whole id');
    confirmButton(dead).click();
    await settle();
    const made = server.actions.get('a-ended')[0];
    assert.equal(made.kind, 'resume');
    // 이어 간 세션이 살아납니다. 죽었거나 끝난 세션에는 붙기 명령이 없습니다(M4 §5).
    const alive = Object.assign({}, server.sessions.get('a-ended'), {
      display_state: 'working', state: 'working', ended_at: null, claude_pid: 5151,
    });
    server.sessions.set('a-ended', alive);
    dead.emit('session', alive);
    commands = ui.kids(dead.element('detail-cmds'));
    assert.deepEqual(commands.map((row) => ui.text(row.querySelector('.cl'))), ['이어 가기', '세션 id'],
      'alive, but the hub has not said yet that there is a tmux session to attach to');
    // 성공했다는 실시간 메시지와 함께 허브가 붙기 명령을 계산해 둡니다.
    server.attach.set('a-ended', 'ssh mac-b -t tmux -L ccwatch attach -t ccw-0a1b2c3d');
    server.actions.set('a-ended', [Object.assign({}, made, {
      status: 'succeeded',
      result_detail: 'tmux -L ccwatch attach -t ccw-0a1b2c3d',
      tmux_session: 'ccw-0a1b2c3d',
    })]);
    dead.emit('action', server.actions.get('a-ended')[0]);
    await settle();
    commands = ui.kids(dead.element('detail-cmds'));
    assert.deepEqual(commands.map((row) => ui.text(row.querySelector('.cl'))), ['이어 가기', '세션 id', 'tmux 붙기']);
    assert.equal(commands[2].querySelector('code').textContent,
      'ssh mac-b -t tmux -L ccwatch attach -t ccw-0a1b2c3d');
    // 복사 단추는 이어 가기 명령과 같은 도우미를 씁니다.
    const copiedTexts = [];
    dead.sandbox.navigator.clipboard = {
      writeText: async (text) => {
        copiedTexts.push(text);
      },
    };
    commands[2].querySelector('button').click();
    await settle();
    assert.deepEqual(copiedTexts, ['ssh mac-b -t tmux -L ccwatch attach -t ccw-0a1b2c3d']);
    assert.equal(commands[2].querySelector('button').textContent, '복사됨');
  });

  await env.check('tmux 붙기는 세션이 살아 있는 동안에만 보이고, 죽으면 바로 사라집니다', async () => {
    const attach = 'ssh mac-b -t tmux -L ccwatch attach -t ccw-0a1b2c3d';
    const labels = (view) => ui.kids(view.element('detail-cmds')).map((row) => ui.text(row.querySelector('.cl')));
    // 앞 시험에서 이어 간 세션은 살아 있고 허브가 붙기 명령을 주고 있습니다.
    const live = await openDetailOf(env, api, 'a-ended');
    assert.deepEqual(labels(live), ['이어 가기', '세션 id', 'tmux 붙기']);

    // 이어 간 세션이 다시 죽습니다(M3 화면에서 명령이 남아 있던 경우). 실시간
    // 메시지가 오는 순간, 허브에서 다시 읽기 전에 사라집니다.
    live.emit('session', api.row('a-ended', { display_state: 'dead', state: 'dead' }));
    assert.deepEqual(labels(live), ['이어 가기', '세션 id'], 'gone the moment the session dies');
    // 허브도 같은 규칙으로 명령을 더 주지 않습니다. 다시 읽은 뒤에도 없습니다.
    server.attach.delete('a-ended');
    await settle();
    assert.deepEqual(labels(live), ['이어 가기', '세션 id']);

    // 사용자가 터미널에서 직접 이어 갑니다. 세션은 살아 있지만 ccwatch 의 tmux
    // 세션은 죽은 채라 허브는 명령을 주지 않습니다. 화면도 기억했다면 다시 보이지
    // 않습니다(살아난 직후, 다시 읽기 전).
    const revived = api.row('a-ended', { display_state: 'working', state: 'working' });
    server.sessions.set('a-ended', revived);
    live.emit('session', revived);
    assert.deepEqual(labels(live), ['이어 가기', '세션 id'], 'a session revived by hand is not in tmux');
    await settle();
    assert.deepEqual(labels(live), ['이어 가기', '세션 id']);

    // 허브가 (옛 버전처럼) 죽은 세션에 명령을 준다 해도 화면은 보이지 않습니다.
    server.attach.set('a-dead', attach);
    const deadView = await openDetailOf(env, api, 'a-dead');
    assert.deepEqual(labels(deadView), ['이어 가기', '세션 id'], 'a dead session never shows it');
    assert.ok(api.server.attach.has('a-dead'), 'the stale API really does send it');
    // 끝난 세션도 같습니다.
    server.sessions.set('a-ended', api.row('a-ended', { display_state: 'ended', state: 'ended' }));
    server.attach.set('a-ended', attach);
    const ended = await openDetailOf(env, api, 'a-ended');
    assert.deepEqual(labels(ended), ['이어 가기', '세션 id'], 'an ended session never shows it');

    // "모름"은 기기가 끊긴 살아 있는 세션입니다. 죽음·종료가 아니라 허브가 주면
    // 보입니다.
    server.sessions.set('a-ended', api.row('a-ended'));
    const unknown = await openDetailOf(env, api, 'a-ended');
    assert.deepEqual(labels(unknown), ['이어 가기', '세션 id', 'tmux 붙기']);
    unknown.emit('host', Object.assign({}, api.server.hosts[0], { status: 'offline' }));
    unknown.emit('session', api.row('a-ended', { display_state: 'unknown' }));
    assert.deepEqual(labels(unknown), ['이어 가기', '세션 id', 'tmux 붙기'], 'unknown is still live');

    server.attach.delete('a-dead');
    server.attach.delete('a-ended');
  });

  await env.check('목록에서는 진행 중인 세션에 "조작 중" 표시가 붙습니다', async () => {
    server.sessions.get(ACTION_ID).pending_action = {
      action_id: 'cccccccc-1111-4222-8333-444444444444', kind: 'kill', status: 'pending',
    };
    const list = await openPage(env, api, '');
    const view = readers(list);
    assert.deepEqual(view.badges(view.rowOf(ACTION_ID)), ['조작 중']);
    assert.deepEqual(view.badges(view.rowOf('a-dead')), []);
    // 실시간 action 메시지로 표시가 붙고 사라집니다.
    list.live().emit('action', api.action({
      action_id: 'dddddddd-1111-4222-8333-444444444444', session_id: 'a-dead', kind: 'resume', status: 'pending',
    }));
    assert.deepEqual(view.badges(view.rowOf('a-dead')), ['조작 중']);
    list.live().emit('action', api.action({
      action_id: 'dddddddd-1111-4222-8333-444444444444', session_id: 'a-dead', kind: 'resume', status: 'succeeded',
    }));
    assert.deepEqual(view.badges(view.rowOf('a-dead')), []);
    assert.deepEqual(view.badges(view.rowOf(ACTION_ID)), ['조작 중']);
    // 단추는 상세 화면에만 있습니다. 목록 행에는 없습니다.
    assert.equal(view.element('detail-view').hidden, true);
    assert.equal(view.element('list-view').hidden, false);
    assert.equal(view.rowOf(ACTION_ID).querySelector('button'), null);
  });
}

// ---- 구조 맵 (M6 2단계) ----

// 맵 그림을 받은 주소들입니다(받은 차례로).
const mapCalls = (api) => api.calls
  .filter((call) => call.url.startsWith('/api/v1/map.svg')).map((call) => call.url);

// 맵 자리에 들어 있는 그림의 뿌리입니다. 없으면 `null`입니다.
function mapRoot(page) {
  return page.document.getElementById('map-scroll').childNodes
    .find((node) => node.nodeType === 1) || null;
}

// 그림 안의 카드 링크들입니다.
const mapLinks = (root) => (root ? root.querySelectorAll('a') : []);

// 브라우저 시간대의 `YYYY-MM-DDTHH:mm`입니다(`<input type="datetime-local">`의 글).
function localInput(ms) {
  const date = new Date(ms);
  const pad = (n) => String(n).padStart(2, '0');
  return date.getFullYear() + '-' + pad(date.getMonth() + 1) + '-' + pad(date.getDate()) +
    'T' + pad(date.getHours()) + ':' + pad(date.getMinutes());
}

async function mapScenario(env) {
  const api = env.makeApi();
  seed(api);
  const page = await openPage(env, api, '#/map');
  const element = (id) => page.document.getElementById(id);

  await env.check('#/map 은 목록 대신 구조 맵을 열고 그림을 fetch 로 받아 문서 안에 넣습니다', () => {
    assert.equal(element('map-view').hidden, false);
    assert.equal(element('list-view').hidden, true);
    assert.equal(element('detail-view').hidden, true);
    assert.equal(element('back').hidden, true);
    assert.equal(element('view-map').getAttribute('aria-current'), 'page');
    assert.equal(element('view-list').getAttribute('aria-current'), null);
    // 3단계부터 타임라인 탭이 보입니다.
    assert.equal(element('view-timeline').hidden, false);
    assert.equal(element('view-timeline').getAttribute('aria-current'), null);
    assert.deepEqual(mapCalls(api), ['/api/v1/map.svg']);
    const root = mapRoot(page);
    assert.ok(root, 'a picture is in the document');
    assert.equal(root.nodeName, 'svg');
    assert.equal(root.getAttribute('class'), 'ccwmap');
    assert.ok(root.ownerDocument === page.document, 'imported into this document');
    // 끝난 세션을 뺀 카드마다 세부 화면으로 가는 링크가 있습니다.
    const expected = [...api.server.sessions.values()]
      .filter((item) => item.display_state !== 'ended')
      .sort((a, b) => a.host.localeCompare(b.host) || a.session_id.localeCompare(b.session_id))
      .map((item) => '#/s/' + encodeURIComponent(item.session_id));
    assert.deepEqual(mapLinks(root).map((link) => link.getAttribute('href')), expected);
    assert.match(root.textContent, /at=live/);
    assert.match(element('map-note').textContent, /지금 기준입니다/);
    assert.equal(element('map-mode-live').getAttribute('aria-pressed'), 'true');
    assert.equal(element('map-mode-at').getAttribute('aria-pressed'), 'false');
    assert.equal(element('map-at-label').hidden, true, 'the time input is only for a past moment');
    assert.equal(element('map-download').href, '/api/v1/map.svg?download=1');
    assert.equal(element('map-download').textContent, 'SVG 내려받기');
    assert.equal(page.location.hash, '#/map');
  });

  await env.check('카드를 누르면(주소가 #/s/<id>로 바뀌면) 기존 상세 화면이 열리고 맵의 갱신은 멈춥니다', async () => {
    const link = mapLinks(mapRoot(page)).find((node) => node.getAttribute('href') === '#/s/s-wait');
    assert.ok(link, 'the session has a card');
    page.location.hash = link.getAttribute('href');
    await settle();
    assert.equal(element('detail-view').hidden, false);
    assert.equal(element('map-view').hidden, true);
    assert.match(element('detail-head').textContent, /입력 대기 세션/);
    assert.equal(element('back').hidden, false);
    // 상세 화면을 보고 있는 동안에는 맵을 다시 받지 않습니다.
    const before = mapCalls(api).length;
    page.live().emit('session', api.row('s-wait', { display_state: 'working', state: 'working' }));
    await settle(1300);
    assert.equal(mapCalls(api).length, before);
  });

  await env.check('실시간 신호(session·host·action·reset)가 연달아 오면 1초에 한 번만 다시 받습니다', async () => {
    page.location.hash = '#/map';
    await settle(1300);
    const before = mapCalls(api).length;
    page.live().emit('session', api.row('s-wait', { display_state: 'needs_approval', state: 'needs_approval' }));
    api.server.sessions.get('s-cli').name = '바뀐 CLI 세션';
    page.live().emit('session', api.row('s-cli', { name: '바뀐 CLI 세션' }));
    page.live().emit('host', api.server.hosts[0]);
    page.live().emit('action', api.action({ session_id: 's-dead-1', kind: 'resume', status: 'pending' }));
    page.live().emit('reset', { reason: 'retained' });
    await settle(150);
    assert.equal(mapCalls(api).length, before, 'not before a second has passed');
    await settle(1100);
    assert.equal(mapCalls(api).length, before + 1, 'exactly one request for the burst');
    assert.ok(mapRoot(page).textContent.includes('바뀐 CLI 세션'), 'the picture is the new one');
    assert.equal(element('map-view').hidden, false);
  });

  await env.check('받는 중에 또 신호가 오면 기다렸다가 끝난 뒤 한 번 더 받습니다(요청이 겹치지 않습니다)', async () => {
    const before = mapCalls(api).length;
    api.server.mapDelayMs = 1300;
    try {
      page.live().emit('session', api.row('s-wait', { display_state: 'working', state: 'working' }));
      await settle(1150);
      assert.equal(mapCalls(api).length, before + 1, 'the first request is in flight');
      page.live().emit('session', api.row('s-wait', { display_state: 'errored', state: 'errored' }));
      await settle(150);
      assert.equal(mapCalls(api).length, before + 1, 'no request while one is in flight');
      await settle(2700);
      assert.equal(mapCalls(api).length, before + 2, 'one more after the first finished');
    } finally {
      api.server.mapDelayMs = 0;
    }
  });

  await env.check('응답이 오는 사이에 시점이 바뀌면 옛 시점의 그림은 버립니다', async () => {
    const before = mapCalls(api).length;
    api.server.mapDelayMs = 1200;
    try {
      page.live().emit('session', api.row('s-wait'));
      await settle(1150);
      assert.equal(mapCalls(api).length, before + 1);
      element('map-at').value = '2026-12-09T10:30';
      element('map-at').dispatch('change');
      await settle(2600);
      const asked = mapCalls(api).slice(before);
      assert.equal(asked.length, 2, 'the discarded one and the new moment');
      assert.equal(asked[0], '/api/v1/map.svg');
      assert.match(asked[1], /^\/api\/v1\/map\.svg\?at=/);
      const text = mapRoot(page).textContent;
      assert.match(text, /at=at=/, 'the picture is of the new moment');
      assert.ok(!text.includes('at=live'));
    } finally {
      api.server.mapDelayMs = 0;
    }
  });

  await env.check('탭이 숨겨져 있으면 받지 않고 다시 보이면 한 번 받습니다', async () => {
    page.location.hash = '#/map';
    await settle(1300);
    const before = mapCalls(api).length;
    page.document.hidden = true;
    page.live().emit('session', api.row('s-wait', { display_state: 'working', state: 'working' }));
    await settle(1300);
    assert.equal(mapCalls(api).length, before, 'nothing is fetched while hidden');
    page.document.hidden = false;
    page.document.dispatchEvent('visibilitychange');
    await settle();
    assert.equal(mapCalls(api).length, before + 1, 'once when visible again');
  });

  await env.check('"시점 선택"은 브라우저 시간대의 입력을 UTC 로 보내고 주소에 남깁니다. 시점 모드에서는 실시간 신호를 받지 않습니다', async () => {
    element('map-mode-at').click();
    await settle();
    assert.equal(element('map-mode-at').getAttribute('aria-pressed'), 'true');
    assert.equal(element('map-mode-live').getAttribute('aria-pressed'), 'false');
    assert.equal(element('map-at-label').hidden, false);
    assert.match(element('map-at').value, /^\d{4}-\d\d-\d\dT\d\d:\d\d$/);
    const asked = mapCalls(api).at(-1);
    assert.match(asked, /^\/api\/v1\/map\.svg\?at=/);
    const at = decodeURIComponent(asked.slice('/api/v1/map.svg?at='.length));
    // 입력한 브라우저 시간대의 시각과 같은 순간입니다(분 단위).
    assert.equal(new Date(element('map-at').value).getTime(), Math.floor(Date.parse(at) / 60000) * 60000);
    assert.equal(page.location.hash, '#/map?at=' + encodeURIComponent(at));
    assert.equal(element('map-download').href, '/api/v1/map.svg?download=1&at=' + encodeURIComponent(at));
    assert.match(element('map-note').textContent, /^기준 시각: .+ \(브라우저 시간대\) · 그림 속 시각은 UTC입니다\.$/);
    assert.match(mapRoot(page).textContent, new RegExp('at=at=' + at.slice(0, 4)));

    const before = mapCalls(api).length;
    page.live().emit('session', api.row('s-wait'));
    page.live().emit('reset', {});
    await settle(1300);
    assert.equal(mapCalls(api).length, before, 'no live refresh for a past moment');

    // 시각을 고르면 그 시점(UTC)으로 다시 받습니다.
    element('map-at').value = '2026-12-09T10:30';
    element('map-at').dispatch('change');
    await settle();
    const utc = new Date(2026, 11, 9, 10, 30).toISOString();
    assert.equal(mapCalls(api).at(-1), '/api/v1/map.svg?at=' + encodeURIComponent(utc));
    assert.equal(page.location.hash, '#/map?at=' + encodeURIComponent(utc));
    // 방문 기록의 새 항목이 아니라 같은 항목을 고칩니다(필터와 같습니다).
    assert.equal(page.historyCalls.at(-1), '#/map?at=' + encodeURIComponent(utc));
    // 읽을 수 없는 입력은 무시합니다.
    const seen = mapCalls(api).length;
    element('map-at').value = '';
    element('map-at').dispatch('change');
    await settle();
    assert.equal(mapCalls(api).length, seen);
    assert.equal(page.location.hash, '#/map?at=' + encodeURIComponent(utc));

    // "지금"으로 돌아갑니다.
    element('map-mode-live').click();
    await settle();
    assert.equal(page.location.hash, '#/map');
    assert.equal(element('map-at-label').hidden, true);
    assert.equal(element('map-mode-live').getAttribute('aria-pressed'), 'true');
    assert.equal(mapCalls(api).at(-1), '/api/v1/map.svg');
    assert.equal(element('map-download').href, '/api/v1/map.svg?download=1');
    assert.match(mapRoot(page).textContent, /at=live/);
  });

  await env.check('주소의 #/map?at=… 로 다시 열어도 그 시점의 맵이 열립니다. 읽을 수 없는 at 은 덜어냅니다', async () => {
    const utc = '2026-12-09T01:30:00.000Z';
    const shared = await openPage(env, api, '#/map?at=' + encodeURIComponent(utc));
    const sharedElement = (id) => shared.document.getElementById(id);
    assert.equal(sharedElement('map-view').hidden, false);
    assert.equal(sharedElement('list-view').hidden, true);
    assert.equal(sharedElement('map-mode-at').getAttribute('aria-pressed'), 'true');
    assert.equal(sharedElement('map-at').value, localInput(Date.parse(utc)));
    assert.equal(shared.location.hash, '#/map?at=' + encodeURIComponent(utc));
    assert.ok(mapCalls(api).includes('/api/v1/map.svg?at=' + encodeURIComponent(utc)));
    assert.equal(
      sharedElement('map-download').href,
      '/api/v1/map.svg?download=1&at=' + encodeURIComponent(utc),
    );

    const junk = await openPage(env, api, '#/map?at=yesterday');
    assert.equal(junk.location.hash, '#/map', 'the unreadable moment is dropped from the address');
    assert.equal(junk.document.getElementById('map-mode-live').getAttribute('aria-pressed'), 'true');
    assert.equal(mapCalls(api).at(-1), '/api/v1/map.svg');
  });

  await env.check('기록 시작보다 이른 시점이면 "기록 시작: …" 안내를 보이고 그림은 두지 않습니다', async () => {
    const since = Date.parse(api.server.mapRecordedSince);
    api.server.mapSvg = (query) => {
      const asked = query.startsWith('at=') ? Date.parse(decodeURIComponent(query.slice(3))) : NaN;
      return asked < since
        ? { status: 400, body: { error: 'before_recorded_history' }, type: 'application/json' }
        : null;
    };
    const early = new Date(since - 60_000).toISOString();
    const refused = await openPage(env, api, '#/map?at=' + encodeURIComponent(early));
    const note = refused.document.getElementById('map-note');
    const pad = (n) => String(n).padStart(2, '0');
    const date = new Date(since);
    const shown = date.getFullYear() + '-' + pad(date.getMonth() + 1) + '-' + pad(date.getDate()) +
      ' ' + pad(date.getHours()) + ':' + pad(date.getMinutes());
    assert.equal(
      note.textContent,
      `기록 시작: ${shown} 이전에는 기록이 없습니다. 그 뒤의 시점을 고르세요.`,
    );
    assert.ok(note.className.includes('is-error'));
    assert.ok(mapRoot(refused) === null, 'no picture');
    // 기록 시작은 그림이 아니라 지금의 구조(JSON)에서 읽었습니다.
    assert.ok(api.calls.some((call) => call.url === '/api/v1/map'));
    // 기록 시작 뒤의 시점은 그림으로 답합니다.
    const late = new Date(since + 60_000).toISOString();
    const fine = await openPage(env, api, '#/map?at=' + encodeURIComponent(late));
    assert.ok(mapRoot(fine));
    api.server.mapSvg = null;
  });

  await env.check('SVG 가 아닌 응답이나 해석되지 않는 그림은 넣지 않고 "다시 시도"를 둡니다', async () => {
    // 형식이 다릅니다. 글을 해석하지조차 않습니다.
    api.server.mapSvg = { status: 200, body: '<html><body>not a map</body></html>', type: 'text/html; charset=utf-8' };
    const wrong = await openPage(env, api, '#/map');
    const wrongElement = (id) => wrong.document.getElementById(id);
    const retry = () => wrongElement('map-note').querySelector('button');
    // 그림 자리는 비어 있고 안내에는 "다시 시도"가 있습니다. 노드는 `===`로 가립니다
    // (차이를 만들면 순환 참조된 DOM 을 늘어놓게 됩니다).
    const noteIsError = () => {
      assert.ok(mapRoot(wrong) === null, 'nothing is inserted');
      assert.equal(retry().textContent, '다시 시도');
      assert.match(wrongElement('map-note').textContent, /맵을 불러오지 못했습니다/);
    };
    noteIsError();

    // 형식 머리글이 없습니다(JSON 으로 읽힙니다).
    api.server.mapSvg = { status: 200, body: '<svg xmlns="http://www.w3.org/2000/svg"/>' };
    retry().click();
    await settle();
    noteIsError();
    // XML 로서 성립하지 않는 그림입니다.
    api.server.mapSvg = { status: 200, body: '<svg xmlns="http://www.w3.org/2000/svg"><g></svg>', type: 'image/svg+xml' };
    retry().click();
    await settle();
    noteIsError();
    // 뿌리가 `<svg>`가 아닙니다.
    api.server.mapSvg = { status: 200, body: '<html xmlns="http://www.w3.org/2000/svg"/>', type: 'image/svg+xml; charset=utf-8' };
    retry().click();
    await settle();
    noteIsError();
    // 허브 안의 오류입니다.
    api.server.mapSvg = { status: 500, body: { error: 'internal error' }, type: 'application/json' };
    retry().click();
    await settle();
    noteIsError();
    // 고쳐지면 "다시 시도"로 그림이 들어갑니다.
    api.server.mapSvg = null;
    retry().click();
    await settle();
    assert.ok(mapRoot(wrong), 'the picture arrives');
    assert.equal(retry(), null, 'the note is back to normal');
    assert.match(wrongElement('map-note').textContent, /지금 기준입니다/);
  });

  await env.check('그림 안의 사건 처리기 속성과 스크립트는 빼고 넣습니다', async () => {
    api.server.mapSvg = '<svg xmlns="http://www.w3.org/2000/svg" class="ccwmap" onload="alert(1)">' +
      '<script>alert(2)</script>' +
      '<a class="cm-link" href="#/s/s-wait" onclick="alert(3)"><title>이름</title>' +
      '<text class="cm-name" ONMOUSEOVER="alert(4)">이름</text></a>' +
      '<foreignObject><div xmlns="http://www.w3.org/1999/xhtml">x</div></foreignObject></svg>';
    const guarded = await openPage(env, api, '#/map');
    const root = mapRoot(guarded);
    assert.ok(root);
    assert.equal(root.getAttribute('onload'), null);
    assert.equal(root.querySelectorAll('script')[0], undefined);
    assert.equal(root.querySelectorAll('foreignObject')[0], undefined);
    const link = root.querySelector('a');
    assert.equal(link.getAttribute('onclick'), null);
    assert.equal(link.getAttribute('href'), '#/s/s-wait', 'the link itself stays');
    assert.equal(link.querySelector('text').getAttribute('onmouseover'), null);
    assert.equal(link.querySelector('text').textContent, '이름');
    api.server.mapSvg = null;
  });

  await env.check('바뀌지 않은 그림은 DOM 을 그대로 두고, 바뀌면 카드 링크의 초점을 되돌립니다', async () => {
    const fresh = await openPage(env, api, '#/map');
    await settle(1300);
    const first = mapRoot(fresh);
    // 같은 그림이 다시 오면 노드를 바꾸지 않습니다(설명·초점이 유지됩니다).
    fresh.live().emit('session', api.row('s-wait'));
    await settle(1150);
    assert.ok(mapRoot(fresh) === first, 'the same node when nothing changed');

    const link = mapLinks(first).find((node) => node.getAttribute('href') === '#/s/s-cli');
    link.focus();
    assert.equal(fresh.document.activeElement, link);
    api.server.sessions.get('s-cli').name = '이름이 바뀜';
    fresh.live().emit('session', api.row('s-cli', { name: '이름이 바뀜' }));
    await settle(1150);
    const second = mapRoot(fresh);
    assert.notEqual(second, first, 'redrawn when the picture changed');
    assert.ok(second.textContent.includes('이름이 바뀜'));
    const focused = fresh.document.activeElement;
    assert.equal(focused.getAttribute('href'), '#/s/s-cli', 'focus follows the same session');
    assert.ok(mapLinks(second).includes(focused));
  });

  await env.check('"목록" 탭은 필터가 남은 목록으로 돌아가고 켜진 탭이 바뀝니다', async () => {
    const filtered = await openPage(env, api, '#/?host=mac-c&state=working');
    filtered.location.hash = '#/map';
    await settle();
    assert.equal(filtered.document.getElementById('view-list').href, '#/?host=mac-c&state=working');
    filtered.location.hash = filtered.document.getElementById('view-list').href;
    await settle();
    assert.equal(filtered.document.getElementById('map-view').hidden, true);
    assert.equal(filtered.document.getElementById('list-view').hidden, false);
    assert.deepEqual(readers(filtered).ids(), ['s-mac-c']);
    assert.equal(filtered.document.getElementById('view-list').getAttribute('aria-current'), 'page');
    assert.equal(filtered.document.getElementById('view-map').getAttribute('aria-current'), null);
    // 타임라인도 같습니다. 켜진 탭은 하나뿐입니다.
    filtered.location.hash = '#/timeline';
    await settle();
    assert.equal(filtered.document.getElementById('view-timeline').getAttribute('aria-current'), 'page');
    assert.equal(filtered.document.getElementById('view-list').getAttribute('aria-current'), null);
    assert.equal(filtered.document.getElementById('view-map').getAttribute('aria-current'), null);
    assert.equal(
      filtered.document.getElementById('view-list').href,
      '#/?host=mac-c&state=working',
      '"목록" 탭은 필터가 남은 목록을 가리킵니다 (상태·진입점 필터는 목록에만 남습니다)',
    );
    // 상세 화면에서도 "목록"이 켜져 있습니다(상세는 목록에 속합니다).
    filtered.location.hash = '#/s/s-mac-c';
    await settle();
    assert.equal(filtered.document.getElementById('view-list').getAttribute('aria-current'), 'page');
    assert.equal(filtered.document.getElementById('view-map').getAttribute('aria-current'), null);
    assert.equal(filtered.document.getElementById('view-timeline').getAttribute('aria-current'), null);
  });

  await env.check('360px 화면에서 맵의 조판과 탭이 화면 안에 들어가고 누르는 것은 44px 이상입니다 (배치 모형)', () => {
    const layout = createLayout(env.html, page.document);
    for (const selector of ['.views a', '.seg button', '.map-at input']) {
      assert.ok(layout.hasDeclaration(selector, 'min-height', '44px', true), selector);
    }
    // 글을 꺾지 못하는 시각 입력 상자는 상자 자체를 화면 안으로 묶습니다.
    assert.ok(layout.hasDeclaration('.map-at input', 'max-width', '100%', false));
    assert.ok(layout.hasDeclaration('.map-note', 'overflow-wrap', 'anywhere', false));
    // 그림은 줄이지 않고 가로로 스크롤합니다.
    assert.ok(layout.hasDeclaration('.map-scroll', 'overflow-x', 'auto', false));
    assert.ok(layout.hasDeclaration('.map-scroll svg', 'max-width', 'none', false));
    for (const id of ['view-list', 'view-map', 'map-title', 'map-mode-live', 'map-mode-at',
      'map-at-label', 'map-at', 'map-download', 'map-note']) {
      const need = layout.forced(page.document.getElementById(id), layout.rootCtx).min;
      assert.ok(need <= layout.contentWidth, `${id} needs ${need}px`);
    }
  });
}

// ---- 타임라인 (M6 3단계) ----

// 타임라인 그림을 받은 주소들입니다(받은 차례로).
const tlCalls = (api) => api.calls
  .filter((call) => call.url.startsWith('/api/v1/timeline.svg')).map((call) => call.url);

// 타임라인 자리에 들어 있는 그림의 뿌리입니다. 없으면 `null`입니다.
function tlRoot(page) {
  return page.document.getElementById('tl-scroll').childNodes
    .find((node) => node.nodeType === 1) || null;
}

// 타임라인 요청 주소의 질의를 (시작·끝·길이(밀리초), 기기, 프로젝트)로 옮깁니다.
function tlSpan(url) {
  const params = new URLSearchParams(url.split('?')[1] || '');
  const from = Date.parse(params.get('from'));
  const to = Date.parse(params.get('to'));
  return { from, to, span: to - from, host: params.get('host') || '', project: params.get('project') || '' };
}

// 주소 조각 `#/timeline?<질의>`와 그 요청 주소가 같은 질의인지입니다.
const sameQuery = (page, url) => page.location.hash === '#/timeline' + url.slice('/api/v1/timeline.svg'.length);

async function timelineScenario(env) {
  const api = env.makeApi();
  seed(api);
  const page = await openPage(env, api, '#/timeline');
  const element = (id) => page.document.getElementById(id);
  const change = (node, value) => {
    node.value = value;
    node.dispatch('change');
  };
  const pressed = (at, id) => at.document.getElementById(id).getAttribute('aria-pressed');
  const QUICK = ['tl-range-1', 'tl-range-6', 'tl-range-24', 'tl-range-7d'];

  await env.check('#/timeline 은 목록 대신 타임라인을 열고 지금부터 6시간을 fetch 로 받아 문서 안에 넣습니다', () => {
    assert.equal(element('tl-view').hidden, false);
    for (const id of ['list-view', 'detail-view', 'map-view']) assert.equal(element(id).hidden, true, id);
    assert.equal(element('back').hidden, true);
    assert.equal(element('view-timeline').hidden, false);
    assert.equal(element('view-timeline').getAttribute('aria-current'), 'page');
    assert.equal(element('view-map').getAttribute('aria-current'), null);
    assert.equal(element('view-list').getAttribute('aria-current'), null);
    // 기간은 주소에 남고 요청은 그대로 따릅니다.
    assert.deepEqual(tlCalls(api).length, 1);
    const asked = tlCalls(api)[0];
    assert.ok(sameQuery(page, asked), `${page.location.hash} vs ${asked}`);
    const span = tlSpan(asked);
    assert.equal(span.span, 6 * HOUR);
    assert.ok(Math.abs(span.to - Date.now()) < 5000, 'to is now');
    assert.deepEqual([span.host, span.project], ['', '']);
    const root = tlRoot(page);
    assert.ok(root, 'a picture is in the document');
    assert.equal(root.nodeName, 'svg');
    assert.equal(root.getAttribute('class'), 'ccwtl');
    assert.ok(root.ownerDocument === page.document, 'imported into this document');
    // 끝난 세션을 뺀 줄마다 세부 화면으로 가는 링크가 있습니다.
    const links = root.querySelectorAll('a').map((link) => link.getAttribute('href'));
    assert.ok(links.includes('#/s/s-wait') && links.includes('#/s/s-mac-c'));
    assert.ok(!links.includes('#/s/s-ended'));
    assert.match(root.textContent, /지금/);
    assert.match(element('tl-note').textContent, /^지금까지의 기간입니다\. 세션이 바뀌면 저절로 바뀝니다\. 그림 속 시각은 UTC입니다\.$/);
    // 지금으로 끝나는 6시간이 켜진 빠른 선택 단추입니다.
    assert.deepEqual(QUICK.map((id) => pressed(page, id)), ['false', 'true', 'false', 'false']);
    // 입력 상자는 브라우저 시간대(분 단위)로 같은 순간을 보입니다.
    for (const [id, ms] of [['tl-from', span.from], ['tl-to', span.to]]) {
      assert.match(element(id).value, /^\d{4}-\d\d-\d\dT\d\d:\d\d$/);
      assert.equal(new Date(element(id).value).getTime(), Math.floor(ms / 60000) * 60000, id);
    }
    // 내려받기는 보는 기간의 그림입니다.
    assert.equal(element('tl-download').href, '/api/v1/timeline.svg?download=1&' + asked.split('?')[1]);
    assert.equal(element('tl-download').textContent, 'SVG 내려받기');
  });

  await env.check('빠른 선택 단추는 지금부터 1시간·6시간·24시간·7일이고 주소와 그림을 따라갑니다', async () => {
    const cases = [['tl-range-1', HOUR], ['tl-range-24', 24 * HOUR], ['tl-range-7d', 7 * 24 * HOUR], ['tl-range-6', 6 * HOUR]];
    for (const [id, length] of cases) {
      const before = tlCalls(api).length;
      element(id).click();
      await settle();
      const asked = tlCalls(api)[before];
      assert.ok(asked, `${id} fetched`);
      assert.ok(sameQuery(page, asked), `${page.location.hash} vs ${asked}`);
      const span = tlSpan(asked);
      assert.equal(span.span, length, id);
      assert.ok(Math.abs(span.to - Date.now()) < 5000, `${id}: to is now`);
      assert.deepEqual(QUICK.map((other) => pressed(page, other)), QUICK.map((other) => (other === id ? 'true' : 'false')), id);
      assert.ok(rootShows(page, asked), 'the picture is of the new range');
    }
  });

  // 그림이 어느 요청의 것인지 봅니다(가짜 그림이 받은 질의를 적어 둡니다).
  function rootShows(at, url) {
    const root = tlRoot(at);
    return Boolean(root) && root.textContent.includes('query=' + url.split('?')[1]);
  }

  await env.check('시각 입력은 브라우저 시간대로 읽어 UTC 로 보냅니다. 지난 기간에는 실시간 신호를 받지 않습니다', async () => {
    const before = tlCalls(api).length;
    // 한쪽만 바꾸면 다른 쪽은 그대로입니다.
    change(element('tl-from'), '2026-12-09T10:00');
    await settle();
    let span = tlSpan(tlCalls(api)[before]);
    assert.equal(span.from, new Date(2026, 11, 9, 10, 0).getTime());
    assert.equal(span.to, tlSpan(tlCalls(api)[before - 1]).to, 'to stays');
    change(element('tl-to'), '2026-12-09T18:30');
    await settle();
    const asked = tlCalls(api).at(-1);
    assert.ok(sameQuery(page, asked));
    span = tlSpan(asked);
    assert.deepEqual([span.from, span.to],
      [new Date(2026, 11, 9, 10, 0).getTime(), new Date(2026, 11, 9, 18, 30).getTime()]);
    assert.ok(rootShows(page, asked));
    // 빠른 선택 단추는 모두 꺼지고 안내는 브라우저 시간대의 기간입니다.
    assert.deepEqual(QUICK.map((id) => pressed(page, id)), ['false', 'false', 'false', 'false']);
    assert.match(element('tl-note').textContent,
      /^기간: .+10:00 ~ .+18:30 \(브라우저 시간대\) · 그림 속 시각은 UTC입니다\.$/);
    // 방문 기록의 새 항목이 아니라 같은 항목을 고칩니다(필터와 같습니다).
    assert.equal(page.historyCalls.at(-1), page.location.hash);
    // 지난 기간입니다. 실시간 신호가 연달아 와도 다시 받지 않습니다.
    const seen = tlCalls(api).length;
    page.live().emit('session', api.row('s-wait'));
    page.live().emit('reset', {});
    await settle(1300);
    assert.equal(tlCalls(api).length, seen, 'no live refresh for a past range');
  });

  await env.check('7일을 넘거나 거꾸로 되거나 읽을 수 없는 기간은 보내지 않고 그 사실을 알립니다', async () => {
    const seen = tlCalls(api).length;
    const keep = page.location.hash;
    const was = element('tl-from').value;
    // 끝(12-09 18:30)에서 8일 반 앞입니다.
    change(element('tl-from'), '2026-12-01T00:00');
    await settle();
    assert.equal(tlCalls(api).length, seen, 'too long: nothing is sent');
    assert.equal(element('tl-note').textContent, '기간은 7일까지이고 시작이 끝보다 앞서야 합니다.');
    assert.ok(element('tl-note').className.includes('is-error'));
    assert.equal(page.location.hash, keep);
    // 거꾸로 된 기간, 빈 입력, 읽을 수 없는 입력도 그대로입니다.
    change(element('tl-to'), '2026-12-08T00:00');
    change(element('tl-from'), '');
    change(element('tl-to'), '어제');
    await settle();
    assert.equal(tlCalls(api).length, seen);
    assert.equal(page.location.hash, keep);
    // 입력 상자는 마지막으로 받아들여진 기간을 다시 보입니다.
    assert.equal(element('tl-from').value, was);
    assert.equal(new Date(element('tl-to').value).getTime(), new Date(2026, 11, 9, 18, 30).getTime());
    // 정확히 7일은 받습니다.
    change(element('tl-from'), '2026-12-02T18:30');
    await settle();
    assert.equal(tlCalls(api).length, seen + 1);
    assert.equal(tlSpan(tlCalls(api).at(-1)).span, 7 * 24 * HOUR);
  });

  await env.check('다시 접속하면 지금으로 끝나는 기간을 한 번 다시 받습니다', async () => {
    element('tl-range-6').click();
    await settle(1300);
    const seen = tlCalls(api).length;
    page.live().onopen();
    await settle(150);
    assert.equal(tlCalls(api).length, seen, 'not before a second has passed');
    await settle(1100);
    assert.equal(tlCalls(api).length, seen + 1, 'once after reconnecting');
    assert.equal(tlSpan(tlCalls(api).at(-1)).span, 6 * HOUR);
  });

  await env.check('기기·프로젝트는 목록 화면의 필터 값을 이어 쓰고 선택지도 같습니다. 바꾸면 주소·그림·"목록" 탭이 따라갑니다', async () => {
    const project = '~/working/apps/project-a';
    const listed = await openPage(env, api, '#/?host=mac-c&project=' + encodeURIComponent(project));
    const at = (id) => listed.document.getElementById(id);
    const options = (node) => node.options.map((option) => option.value);
    listed.location.hash = '#/timeline';
    await settle(1300);
    const asked = tlCalls(api).at(-1);
    assert.deepEqual([tlSpan(asked).host, tlSpan(asked).project], ['mac-c', project]);
    assert.equal(at('tl-host').value, 'mac-c');
    assert.equal(at('tl-project').value, project);
    // 선택지는 목록의 선택 상자를 그대로 베낍니다(프로젝트는 도메인 묶음까지).
    assert.deepEqual(options(at('tl-host')), ['', 'mac-b', 'mac-c']);
    assert.deepEqual(options(at('tl-project')), options(at('project-filter')));
    assert.deepEqual(readers(listed).kids(at('tl-project'))
      .filter((node) => node.tagName === 'OPTGROUP').map((node) => node.label),
    ['~/Documents', '~/working/apps', '~/working/tools']);
    // 바꾸면 주소와 그림이 따라가고 "목록" 탭도 같은 기기를 가리킵니다.
    const before = tlCalls(api).length;
    readers(listed).change(at('tl-host'), 'mac-b');
    await settle();
    const after = tlCalls(api)[before];
    assert.ok(after, 'fetched for the new host');
    assert.deepEqual([tlSpan(after).host, tlSpan(after).project], ['mac-b', project]);
    assert.ok(sameQuery(listed, after));
    const listTab = (host) => '#/?' + new URLSearchParams({ host, project }).toString();
    assert.equal(at('view-list').href, listTab('mac-b'));
    assert.equal(at('tl-download').href, '/api/v1/timeline.svg?download=1&' + after.split('?')[1]);
    // 돌아가면 목록에 같은 필터가 걸려 있습니다.
    listed.location.hash = at('view-list').href;
    await settle(1300);
    assert.equal(at('tl-view').hidden, true);
    assert.equal(at('list-view').hidden, false);
    assert.equal(at('host-filter').value, 'mac-b');
    assert.equal(at('project-filter').value, project);
    // 주소의 `host=`·`project=`가 있으면 목록의 필터 대신 그 값입니다.
    const query = 'host=mac-c&project=' + encodeURIComponent('~/Documents/Notes');
    const shared = await openPage(env, api, '#/timeline?' + query);
    const sharedAt = (id) => shared.document.getElementById(id);
    const latest = tlSpan(tlCalls(api).at(-1));
    assert.deepEqual([latest.host, latest.project], ['mac-c', '~/Documents/Notes']);
    assert.equal(sharedAt('tl-host').value, 'mac-c');
    assert.equal(sharedAt('view-list').href,
      '#/?' + new URLSearchParams({ host: 'mac-c', project: '~/Documents/Notes' }).toString());
    // 기기 목록이 바뀌면(새 기기의 하트비트) 선택지도 바뀌고 골라 둔 값은 지킵니다.
    api.server.hosts.push({
      host_id: 3, name: 'linux-a', display_name: null, os: 'linux', agent_version: '0.1.0',
      capabilities: { remote_actions: [], tmux: false },
      last_heartbeat_at: api.iso(api.now - 5 * 1000), status: 'online', live_sessions: 0,
    });
    shared.live().emit('host', api.server.hosts[2]);
    await settle(1300);
    assert.deepEqual(options(sharedAt('tl-host')), ['', 'linux-a', 'mac-b', 'mac-c']);
    assert.equal(sharedAt('tl-host').value, 'mac-c');
  });

  await env.check('주소의 #/timeline?from=&to= 로 다시 열어도 그 기간이 열립니다. 쓸 수 없는 기간은 6시간으로 바꾸고 주소에서 덜어냅니다', async () => {
    const from = '2026-12-08T01:00:00.000Z';
    const to = '2026-12-08T07:00:00.000Z';
    const encoded = 'from=' + encodeURIComponent(from) + '&to=' + encodeURIComponent(to);
    const latestSpan = () => tlSpan(tlCalls(api).at(-1));
    const shared = await openPage(env, api, '#/timeline?' + encoded);
    assert.ok(tlCalls(api).at(-1).endsWith(encoded));
    assert.equal(shared.location.hash, '#/timeline?' + encoded);
    assert.equal(new Date(shared.document.getElementById('tl-from').value).getTime(), Date.parse(from));
    assert.match(shared.document.getElementById('tl-note').textContent, /^기간: /);
    // 끝만 있으면 거기까지 6시간입니다.
    await openPage(env, api, '#/timeline?to=' + encodeURIComponent(to));
    assert.deepEqual([latestSpan().from, latestSpan().to], [Date.parse(to) - 6 * HOUR, Date.parse(to)]);
    // 시작만 있으면 지금까지입니다(시작은 그대로).
    await openPage(env, api, '#/timeline?from=' + encodeURIComponent(from));
    assert.equal(latestSpan().from, Date.parse(from));
    assert.ok(Math.abs(latestSpan().to - Date.now()) < 5000);
    // 7일을 넘은 기간은 끝(`to`)에서 6시간이고, 거꾸로 된 기간은 `from`이 뒤의
    // 시각이므로 거기서 6시간입니다.
    const long = 'from=2026-12-01T00%3A00%3A00.000Z&to=' + encodeURIComponent(to);
    const inverted = 'from=' + encodeURIComponent(to) + '&to=' + encodeURIComponent(from);
    for (const [bad, end] of [[long, to], [inverted, from]]) {
      const fixed = await openPage(env, api, '#/timeline?' + bad);
      assert.deepEqual([latestSpan().from, latestSpan().to],
        [Date.parse(end) - 6 * HOUR, Date.parse(end)], bad);
      assert.ok(!fixed.location.hash.includes('2026-12-01T00'), 'the unusable start is dropped');
    }
    // 읽을 수 없는 시각은 지금부터 6시간입니다.
    const junk = await openPage(env, api, '#/timeline?from=yesterday&to=soon');
    assert.equal(latestSpan().span, 6 * HOUR);
    assert.ok(Math.abs(latestSpan().to - Date.now()) < 5000);
    assert.ok(!junk.location.hash.includes('yesterday'));
    assert.deepEqual(QUICK.map((id) => pressed(junk, id)), ['false', 'true', 'false', 'false']);
  });

  await env.check('지금으로 끝나는 기간은 실시간 신호가 오면 1초에 한 번 다시 받고 창을 지금으로 옮깁니다', async () => {
    // 끝이 30초 전이어도 지금으로 끝나는 기간입니다(1분의 여유). 받을 때마다 창이
    // 지금으로 옮겨지므로(길이는 그대로) 첫 요청부터 끝이 지금입니다.
    const startTo = new Date(Date.now() - 30 * 1000).toISOString();
    const live = await openPage(env, api, '#/timeline?to=' + startTo);
    const at = (id) => live.document.getElementById(id);
    const first = tlSpan(tlCalls(api).at(-1));
    assert.equal(first.span, 6 * HOUR);
    assert.ok(first.to > Date.parse(startTo) + 20 * 1000, 'the first request already slid to now');
    assert.match(at('tl-note').textContent, /지금까지의 기간입니다/);
    // 다시 접속한 뒤의 한 번 받기에서 1초 넘게 흘렀으므로 창이 또 옮겨집니다.
    await settle(1300);
    const slid = tlSpan(tlCalls(api).at(-1));
    assert.ok(slid.to > first.to + 900, 'the window slid again');
    assert.ok(slid.from > first.from + 900, 'the start moved by as much');
    assert.equal(slid.span, first.span, 'the length is kept');
    assert.ok(sameQuery(live, tlCalls(api).at(-1)), 'the address follows');
    assert.equal(live.historyCalls.at(-1), live.location.hash);
    assert.equal(new Date(at('tl-to').value).getTime(), Math.floor(slid.to / 60000) * 60000);
    assert.deepEqual(QUICK.map((id) => pressed(live, id)), ['false', 'true', 'false', 'false']);

    const seen = tlCalls(api).length;
    const mapSeen = mapCalls(api).length;
    live.live().emit('session', api.row('s-wait'));
    live.live().emit('host', api.server.hosts[0]);
    live.live().emit('reset', {});
    await settle(150);
    assert.equal(tlCalls(api).length, seen, 'not before a second has passed');
    await settle(1100);
    assert.equal(tlCalls(api).length, seen + 1, 'exactly one request for the burst');
    assert.equal(mapCalls(api).length, mapSeen, 'the map is not fetched while the timeline is open');
    // 숨겨져 있으면 받지 않고 다시 보이면 한 번 받습니다.
    const hidden = tlCalls(api).length;
    live.document.hidden = true;
    live.live().emit('session', api.row('s-wait'));
    await settle(1300);
    assert.equal(tlCalls(api).length, hidden, 'nothing is fetched while hidden');
    live.document.hidden = false;
    live.document.dispatchEvent('visibilitychange');
    await settle();
    assert.equal(tlCalls(api).length, hidden + 1, 'once when visible again');
  });

  await env.check('줄을 누르면 세부 화면이 열리고 타임라인의 갱신은 멈춥니다', async () => {
    const shown = await openPage(env, api, '#/timeline');
    const at = (id) => shown.document.getElementById(id);
    const link = tlRoot(shown).querySelector('a');
    assert.ok(link.getAttribute('href').startsWith('#/s/'));
    shown.location.hash = link.getAttribute('href');
    await settle(1300);
    assert.equal(at('detail-view').hidden, false);
    assert.equal(at('tl-view').hidden, true);
    assert.equal(at('view-list').getAttribute('aria-current'), 'page');
    assert.equal(at('view-timeline').getAttribute('aria-current'), null);
    const seen = tlCalls(api).length;
    shown.live().emit('session', api.row('s-wait'));
    shown.live().emit('reset', {});
    await settle(1300);
    assert.equal(tlCalls(api).length, seen, 'no refresh while the detail is open');
  });

  await env.check('SVG 가 아닌 응답이나 해석되지 않는 그림은 넣지 않고 "다시 시도"를 둡니다', async () => {
    const refused = (broken) => {
      const at = (id) => broken.document.getElementById(id);
      const retry = () => at('tl-note').querySelector('button');
      assert.ok(tlRoot(broken) === null, 'nothing is inserted');
      assert.equal(retry().textContent, '다시 시도');
      assert.match(at('tl-note').textContent, /타임라인을 불러오지 못했습니다/);
      assert.ok(at('tl-note').className.includes('is-error'));
      return retry;
    };
    // 허브 안의 오류(JSON)입니다.
    api.server.timelineSvg = { status: 500, body: { error: 'internal error' }, type: 'application/json' };
    const broken = await openPage(env, api, '#/timeline');
    let retry = refused(broken);
    // 받아들여지지 않은 기간도 같은 안내입니다.
    api.server.timelineSvg = { status: 400, body: { error: 'range_too_long' }, type: 'application/json' };
    retry().click();
    await settle();
    retry = refused(broken);
    // 형식이 다릅니다. 글을 해석하지조차 않습니다.
    api.server.timelineSvg = { status: 200, body: '<html><body>not a timeline</body></html>', type: 'text/html; charset=utf-8' };
    retry().click();
    await settle();
    retry = refused(broken);
    // 형식 머리글이 없습니다.
    api.server.timelineSvg = { status: 200, body: '<svg xmlns="http://www.w3.org/2000/svg"/>' };
    retry().click();
    await settle();
    retry = refused(broken);
    // XML 로서 성립하지 않는 그림, 뿌리가 `<svg>`가 아닌 그림입니다.
    api.server.timelineSvg = { status: 200, body: '<svg xmlns="http://www.w3.org/2000/svg"><g></svg>', type: 'image/svg+xml' };
    retry().click();
    await settle();
    retry = refused(broken);
    api.server.timelineSvg = { status: 200, body: '<html xmlns="http://www.w3.org/2000/svg"/>', type: 'image/svg+xml; charset=utf-8' };
    retry().click();
    await settle();
    retry = refused(broken);
    // 고쳐지면 "다시 시도"로 그림이 들어갑니다. 그 자리에서 사건 처리기 속성과
    // 스크립트는 빼고 넣습니다(구조 맵과 같은 길입니다).
    api.server.timelineSvg = '<svg xmlns="http://www.w3.org/2000/svg" class="ccwtl" onload="alert(1)">' +
      '<script>alert(2)</script>' +
      '<a class="ct-link" href="#/s/s-wait" onclick="alert(3)"><text class="ct-label" ONMOUSEOVER="alert(4)">이름</text></a>' +
      '<foreignObject><div xmlns="http://www.w3.org/1999/xhtml">x</div></foreignObject></svg>';
    retry().click();
    await settle();
    const root = tlRoot(broken);
    assert.ok(root, 'the picture arrives');
    assert.equal(root.getAttribute('onload'), null);
    assert.equal(root.querySelectorAll('script')[0], undefined);
    assert.equal(root.querySelectorAll('foreignObject')[0], undefined);
    const link = root.querySelector('a');
    assert.equal(link.getAttribute('onclick'), null);
    assert.equal(link.getAttribute('href'), '#/s/s-wait', 'the link itself stays');
    assert.equal(link.querySelector('text').getAttribute('onmouseover'), null);
    assert.equal(link.querySelector('text').textContent, '이름');
    const at = (id) => broken.document.getElementById(id);
    assert.equal(at('tl-note').querySelector('button'), null, 'the note is back to normal');
    assert.match(at('tl-note').textContent, /지금까지의 기간입니다/);
    api.server.timelineSvg = null;
  });

  await env.check('바뀌지 않은 그림은 DOM 을 그대로 두고, 바뀌면 줄 링크의 초점을 되돌립니다', async () => {
    const range = 'from=2026-12-08T01%3A00%3A00.000Z&to=2026-12-08T07%3A00%3A00.000Z';
    const still = await openPage(env, api, '#/timeline?' + range);
    const first = tlRoot(still);
    assert.ok(first);
    // 지난 기간에서는 창이 움직이지 않으므로 다시 받아도 같은 그림입니다(노드는
    // `===`로 가립니다. 차이를 만들면 순환 참조된 DOM 을 늘어놓게 됩니다).
    still.document.dispatchEvent('visibilitychange');
    await settle();
    assert.ok(tlRoot(still) === first, 'the same node when nothing changed');
    const link = first.querySelector('a');
    link.focus();
    assert.equal(still.document.activeElement, link);
    api.server.sessions.get('s-cli').name = '이름이 바뀜';
    still.document.dispatchEvent('visibilitychange');
    await settle();
    const second = tlRoot(still);
    assert.notEqual(second, first, 'redrawn when the picture changed');
    assert.ok(second.textContent.includes('이름이 바뀜'));
    const focused = still.document.activeElement;
    assert.equal(focused.getAttribute('href'), link.getAttribute('href'), 'focus follows the same row');
    assert.ok(second.querySelectorAll('a').includes(focused));
  });

  await env.check('360px 화면에서 타임라인의 조판과 단추가 화면 안에 들어가고 누르는 것은 44px 이상입니다 (배치 모형)', () => {
    const layout = createLayout(env.html, page.document);
    for (const selector of ['.views a', '.seg button']) {
      assert.ok(layout.hasDeclaration(selector, 'min-height', '44px', true), selector);
    }
    // 글자를 꺾지 못하는 시각 입력·선택 상자는 상자 자체를 화면 안으로 묶습니다.
    assert.ok(layout.hasDeclaration('.map-at input', 'max-width', '100%', false));
    assert.ok(layout.hasDeclaration('select', 'max-width', '100%', true));
    assert.ok(layout.hasDeclaration('.map-scroll', 'overflow-x', 'auto', false));
    for (const id of ['view-timeline', 'tl-title', 'tl-range-1', 'tl-range-6', 'tl-range-24',
      'tl-range-7d', 'tl-from', 'tl-to', 'tl-host', 'tl-project', 'tl-download', 'tl-note']) {
      const need = layout.forced(page.document.getElementById(id), layout.rootCtx).min;
      assert.ok(need <= layout.contentWidth, `${id} needs ${need}px`);
    }
  });

  // 요소의 자식 가운데 `<title>`들입니다(글자 노드에는 `tagName`이 없습니다).
  const tipsOf = (node) => node.childNodes.filter((child) => child.tagName === 'TITLE');

  // 그림 안에서 `class`에 `name`을 지닌 요소들입니다(차례대로). 가짜 DOM 은 가져온
  // SVG 요소의 `class` 속성과 `className` 을 따로 두므로 선택자 대신 속성으로 찾습니다.
  const byClass = (node, name) => {
    const out = [];
    const visit = (at) => {
      for (const child of at.childNodes) {
        if (child.nodeType !== 1) continue;
        if (String(child.getAttribute('class') || '').split(/\s+/).includes(name)) out.push(child);
        visit(child);
      }
    };
    visit(node);
    return out;
  };

  await env.check('줄 이름은 기기 · 제목이고(이름이 없으면 마지막 프롬프트의 첫 줄), 줄과 메시지 표시의 설명(<title>)은 문서에 들어간 뒤에도 남아 있습니다', async () => {
    // 이름이 없고 마지막 프롬프트만 있는 세션입니다(다른 시험에 영향이 없도록 끝에서
    // 넣고 빼습니다).
    api.server.sessions.set('s-plain', api.row('s-plain', {
      name: null, last_prompt_excerpt: '\n  이름 없는 세션의 프롬프트 <첫> & "줄"\n둘째 줄',
    }));
    const titled = await openPage(env, api, '#/timeline');
    const root = tlRoot(titled);
    assert.ok(root, 'a picture is in the document');
    // 겉면 글은 `기기 · 제목`입니다. 제목은 이름, 없으면 마지막 프롬프트의 첫 줄입니다.
    const labels = byClass(root, 'ct-label').map((node) => node.textContent);
    assert.ok(labels.includes('mac-c · 미니 세션'), labels.join(' | '));
    assert.ok(labels.includes('mac-b · 이름 없는 세션의 프롬프트 <첫> & "줄"'), labels.join(' | '));
    assert.ok(labels.every((label) => !label.includes('이름 없는 세션') || label.includes('프롬프트')));
    const links = root.querySelectorAll('a');
    assert.ok(links.length >= 3, `${links.length} lanes`);
    for (const link of links) {
      const href = link.getAttribute('href');
      const item = api.server.sessions.get(href.slice('#/s/'.length));
      // 줄 링크의 설명은 두 줄입니다: 제목 전체, 그 다음 기기 · 프로젝트 경로 · id8.
      const own = tipsOf(link);
      assert.equal(own.length, 1, 'the lane link keeps exactly one tooltip of its own');
      const [first, second] = own[0].textContent.split('\n');
      assert.equal(byClass(link, 'ct-label')[0].textContent, `${item.host} · ${first}`);
      assert.equal(second, `${item.host} · ${item.project} · ${item.session_id.slice(0, 8)}`);
      // 메시지 표시는 줄 링크 안에 있고(누르면 세부 화면으로 갑니다) 설명과 누르기
      // 자리, 모양을 모두 지녔습니다.
      const marks = byClass(link, 'ct-msg');
      assert.equal(marks.length, 4, `${marks.length} marks in ${href}`);
      for (const mark of marks) {
        const tips = tipsOf(mark);
        assert.equal(tips.length, 1, 'a mark keeps its tooltip');
        assert.match(tips[0].textContent, /^(사용자 메시지 · |Claude 응답 완료 · |알림 · |메시지 \d+개 \()/);
        assert.equal(byClass(mark, 'ct-hit').length, 1, 'the hit area stays');
        assert.equal(byClass(mark, 'ct-mark').length, 1, 'the shape stays');
      }
    }
    assert.equal(root.querySelectorAll('script, foreignObject, iframe, object, embed').length, 0);
    // 사용자 프롬프트의 `<`·`&`는 글자 참조로 왔다가 글로 풀립니다(요소가 되지 않습니다).
    const plain = links.find((link) => link.getAttribute('href') === '#/s/s-plain');
    const promptTip = tipsOf(byClass(plain, 'ct-msg')[0])[0].textContent;
    assert.equal(promptTip, '사용자 메시지 · 2026-12-10 01:02:03 UTC\n\n  이름 없는 세션의 프롬프트 <첫> & "줄"\n둘째 줄');
    assert.ok(!titled.document.getElementsByTagName('script').some((node) => root.contains(node)));
    api.server.sessions.delete('s-plain');
  });

  await env.check('표시와 줄에 붙은 사건 처리기 속성은 빼고 설명(<title>)은 남겨 넣습니다', async () => {
    api.server.timelineSvg = '<svg xmlns="http://www.w3.org/2000/svg" class="ccwtl">' +
      '<a class="ct-link" href="#/s/s-wait" onclick="alert(3)">' +
      '<title onmouseover="alert(6)">이름 &lt;b&gt; &amp; &quot;가&quot;&#10;mac-b · ~/p · s-wait-1</title>' +
      '<text class="ct-label" ONMOUSEOVER="alert(4)">mac-b · 이름</text>' +
      '<g class="ct-msg" onclick="alert(7)">' +
      '<title>사용자 메시지 · 2026-12-10 01:02:03 UTC&#10;프롬프트 &lt;script&gt; &amp; 글</title>' +
      '<rect class="ct-hit" onfocus="alert(8)" x="400" y="61" width="8" height="7"/>' +
      '<polygon class="ct-mark ct-k-user" onclick="alert(5)" points="400,67 408,67 404,63"/></g>' +
      '</a></svg>';
    const guarded = await openPage(env, api, '#/timeline');
    const root = tlRoot(guarded);
    assert.ok(root, 'the picture arrives');
    const link = root.querySelector('a');
    // 설명은 요소와 글 그대로 남고 사건 처리기 속성(`on*`)만 빠집니다.
    const linkTip = tipsOf(link)[0];
    assert.equal(linkTip.textContent, '이름 <b> & "가"\nmac-b · ~/p · s-wait-1');
    assert.equal(linkTip.getAttribute('onmouseover'), null);
    assert.equal(link.getAttribute('onclick'), null);
    assert.equal(link.getAttribute('href'), '#/s/s-wait', 'the link itself stays');
    assert.equal(byClass(link, 'ct-label')[0].getAttribute('onmouseover'), null);
    const mark = byClass(link, 'ct-msg')[0];
    const markTip = tipsOf(mark)[0];
    assert.equal(markTip.textContent, '사용자 메시지 · 2026-12-10 01:02:03 UTC\n프롬프트 <script> & 글');
    assert.equal(mark.getAttribute('onclick'), null);
    assert.equal(byClass(mark, 'ct-hit')[0].getAttribute('onfocus'), null);
    assert.equal(mark.querySelector('polygon').getAttribute('onclick'), null);
    assert.equal(mark.querySelectorAll('title').length, 1, 'the tooltip is not duplicated');
    // 표시는 여전히 줄 링크 안입니다(누르면 세부 화면으로 갑니다).
    assert.equal(mark.parentNode, link);
    api.server.timelineSvg = null;
  });
}

// ---- 라이브 흐름 (M7 2단계): 순수 모형 ----

// `env.flowModel`은 페이지 스크립트에서 떼어 낸 FlowModel입니다(harness.js). 페이지를
// 띄우지 않고 DOM도 전역도 없이 node에서 돌아가는지, 그리고 순서·좌표·병합·갈래·
// 정리·시계·창 폭·상태 띠의 규칙을 봅니다. 그린 모양은 flowScenario가 봅니다.
async function flowModelScenario(env) {
  const Flow = env.flowModel;
  const T0 = Date.UTC(2026, 11, 11, 3, 0, 0);
  const iso = (ms) => new Date(ms).toISOString();
  const WINDOW = 10 * MINUTE;
  const WIDTH = 1000;
  // 너비 1000의 배치입니다. 제목 열은 320px(상한), 그림 여백은 8px, 제목 열과 트랙
  // 사이는 10px, "지금" 선은 오른쪽에서 8px + 8px 안쪽입니다.
  const LEFT = 338;
  const RIGHT = 984;
  const SCALE = (RIGHT - LEFT) / WINDOW;
  const ago = (ms) => T0 - ms;
  const x = (ms) => RIGHT - ms * SCALE;

  // 모형 하나와 그에 딸린 도구들입니다. 시계는 `clock.now`로 고정입니다.
  const make = (options) => {
    const clock = { now: T0 };
    const model = Flow.create(Object.assign({ clock: () => clock.now }, options));
    let seq = 0;
    // 지금부터 `ms`ms 전의 항목입니다. `extra`는 값의 키(`text`·`tool`·`agent_type`…)와
    // 함께 그대로 붙습니다.
    const item = (session, kind, ms, extra) => model.apply(Object.assign({
      at: iso(ago(ms)), seq: seq += 1, session_id: session, host: 'mac-b', kind,
    }, extra));
    // 응답의 세션 행입니다(창이 시작할 때의 상태가 `state`에 있습니다).
    const row = (id, extra) => model.applySession(Object.assign({
      session_id: id, id8: id.slice(0, 8), host: 'mac-b', project: '~/working/a/b',
      title: '제목 ' + id, state: 'working', state_since: iso(ago(HOUR)),
      started_at: iso(ago(3 * HOUR)), ended_at: null,
    }, extra));
    // 목록 행입니다(지금 상태가 `display_state`, 저장된 상태가 `state`에 있습니다).
    const listRow = (id, extra) => model.applySession(Object.assign({
      session_id: id, host: 'mac-b', project: '~/working/a/b', display_state: 'working',
      state: 'working', state_since: iso(ago(HOUR)), started_at: iso(ago(3 * HOUR)),
      ended_at: null,
    }, extra));
    return { model, clock, item, row, listRow };
  };

  await env.check('FlowModel: 줄 순서는 기기 → 시작 시각 → 세션 id이고 40줄까지 그리며 넘는 수를 돌려줍니다', () => {
    assert.equal(Flow.lanesMax, 40);
    const { model, row, item } = make();
    for (let index = 0; index < 45; index += 1) {
      row('s-' + index, {
        host: index % 2 === 0 ? 'mac-c' : 'mac-b',
        started_at: iso(ago((100 - index) * MINUTE)),
      });
    }
    // 같은 기기·같은 시작 시각은 세션 id 순입니다. 항목만으로 생긴 줄(시작 시각을
    // 모름)은 같은 기기에서 가장 뒤입니다.
    row('t-b', { host: 'mac-c', started_at: iso(ago(50 * MINUTE)) });
    row('t-a', { host: 'mac-c', started_at: iso(ago(50 * MINUTE)) });
    item('m-0', 'user', MINUTE, { host: 'mac-c' });
    const laid = model.layout(T0, WINDOW, WIDTH);
    const macB = [];
    for (let index = 1; index < 45; index += 2) macB.push('s-' + index);
    const macC = [];
    for (let index = 0; index < 45; index += 2) macC.push('s-' + index);
    macC.push('t-a', 't-b', 'm-0');
    assert.deepEqual(laid.lanes.map((lane) => lane.id),
      macB.concat(macC.slice(0, 40 - macB.length)));
    assert.equal(laid.more, 8);
    assert.equal(laid.height, 22 + 40 * 46 + 22 + 8);
    // 기기가 바뀌는 곳에 구분선이 있습니다.
    assert.deepEqual(laid.separators, [22 + macB.length * 46]);
    assert.equal(laid.lanes[0].y, 22);
    assert.equal(laid.lanes[39].y, 22 + 39 * 46);
    // 줄이 40개 이하이면 "N개 더" 줄의 높이는 없습니다.
    const few = make();
    few.row('only');
    assert.equal(few.model.layout(T0, WINDOW, WIDTH).height, 22 + 46 + 8);
    assert.equal(few.model.layout(T0, WINDOW, WIDTH).separators.length, 0);
  });

  await env.check('FlowModel: 시각은 오른쪽 "지금"에서 왼쪽으로 흐르고 창 밖이나 미래의 표식은 그리지 않습니다', () => {
    const { model, row, item } = make();
    row('s');
    item('s', 'user', 0, { text: '지금' });
    item('s', 'user', WINDOW / 2);
    item('s', 'assistant', WINDOW);
    // 창보다 10초 앞선 것은 그리지 않고(가장자리 여유는 8px ≈ 7.4초), 시계가 앞선
    // 기기의 항목(미래)도 그리지 않습니다.
    item('s', 'error', WINDOW + 10 * SECOND);
    item('s', 'notice', -5 * SECOND);
    const laid = model.layout(T0, WINDOW, WIDTH);
    assert.equal(laid.width, WIDTH);
    assert.equal(laid.left, LEFT);
    assert.equal(laid.right, RIGHT);
    assert.equal(laid.since, ago(WINDOW));
    assert.equal(laid.sinceLabel, '10분 전');
    assert.equal(laid.lanes.length, 1);
    const lane = laid.lanes[0];
    assert.equal(lane.y, 22);
    assert.deepEqual(lane.markers.map((mark) => [mark.kind, mark.x]), [
      ['assistant', LEFT],
      ['user', (LEFT + RIGHT) / 2],
      ['user', RIGHT],
    ]);
    // 띠는 창의 시작부터 지금까지입니다(상태는 한 시각 전부터라 창 밖은 잘립니다).
    assert.deepEqual(lane.bands, [{ state: 'working', x1: LEFT, x2: RIGHT }]);
    assert.equal(lane.state, 'working');
    assert.equal(lane.ended, false);
    assert.equal(lane.label, 'mac-b · 제목 s');
    assert.equal(lane.tip, '제목 s\nmac-b · ~/working/a/b · s');
    // 너비를 모르면 최소 너비입니다.
    const narrow = model.layout(T0, WINDOW).width;
    assert.equal(narrow, 320);
  });

  await env.check('FlowModel: 1px 안에 든 도구 눈금은 하나로 묶고 설명에 모두를 남깁니다', () => {
    assert.equal(Flow.tickPx, 1);
    const { model, item } = make();
    // 10분을 646px에 그리므로 1초는 약 1.08px입니다. 12초·11.5초 전(0.54px)이 한
    // 묶음, 10초·9.5초 전이 다른 묶음입니다(11.5초와 10초 사이는 1.6px).
    item('s', 'tool', 12 * SECOND, { tool: 'Bash' });
    item('s', 'tool', 11.5 * SECOND, { tool: 'Read' });
    item('s', 'tool', 10 * SECOND, { tool: 'Bash' });
    item('s', 'tool', 9.5 * SECOND);
    const ticks = model.layout(T0, WINDOW, WIDTH).lanes[0].markers;
    assert.deepEqual(ticks.map((tick) => [tick.kind, tick.shape, tick.count, tick.names,
      tick.at, tick.last, tick.x0]), [
      ['tool', 'tick', 2, ['Bash', 'Read'], ago(12 * SECOND), ago(11.5 * SECOND), x(12 * SECOND)],
      ['tool', 'tick', 2, ['Bash'], ago(10 * SECOND), ago(9.5 * SECOND), x(10 * SECOND)],
    ]);
    // 눈금 자리는 픽셀 가운데입니다(가는 선이 또렷하게). 묶음의 키는 첫 항목입니다.
    for (const tick of ticks) {
      assert.equal(tick.x, Math.round(tick.x0 - 0.5) + 0.5);
      assert.equal(tick.x % 1, 0.5);
    }
    assert.deepEqual(ticks.map((tick) => tick.key), [
      'tool|' + ago(12 * SECOND) + '|1',
      'tool|' + ago(10 * SECOND) + '|3',
    ]);
    // 묶음은 첫 항목으로부터 1px 안의 것까지만 이릅니다(사슬로 이어지지 않습니다).
    // 12초·11.5초 전이 한 묶음이고, 11초 전은 11.5초 전과 0.54px지만 첫 항목과는
    // 1.08px라 새 묶음을 시작해 10.5초 전과 한 묶음입니다.
    const chain = make();
    chain.item('s', 'tool', 12 * SECOND);
    chain.item('s', 'tool', 11.5 * SECOND);
    chain.item('s', 'tool', 11 * SECOND);
    chain.item('s', 'tool', 10.5 * SECOND);
    assert.deepEqual(chain.model.layout(T0, WINDOW, WIDTH).lanes[0].markers.map((mark) => mark.count), [2, 2]);
  });

  await env.check('FlowModel: 표식의 모양과 세로 자리는 종류마다 정해져 있고 세션·서브에이전트의 시작·끝은 표식이 아닙니다', () => {
    const { model, item } = make();
    item('s', 'session_start', 70 * SECOND, { source: 'startup' });
    item('s', 'user', 60 * SECOND, { text: '진행 상황 알려줘' });
    item('s', 'tool', 50 * SECOND, { tool: 'Bash' });
    item('s', 'notice', 40 * SECOND, { text: '권한이 필요합니다' });
    item('s', 'approval', 40 * SECOND, { tool: 'Bash' });
    item('s', 'error', 30 * SECOND, { text: 'api_error' });
    item('s', 'assistant', 20 * SECOND);
    item('s', 'subagent_start', 15 * SECOND, { agent_type: 'Explore' });
    item('s', 'subagent_stop', 5 * SECOND, { agent_type: 'Explore' });
    item('s', 'session_end', 1 * SECOND, { reason: 'exit' });
    const lane = model.layout(T0, WINDOW, WIDTH).lanes[0];
    // 사용자 메시지 ▼는 띠 위(밑변이 기준)이고, 알림·승인 요청 ◆과 오류 ✕도 띠 위,
    // 응답 완료 ●은 띠 아래입니다. 승인 요청은 알림보다 큰 마름모입니다.
    assert.deepEqual(lane.markers.map((mark) => [mark.kind, mark.shape, mark.y, mark.r, mark.text]), [
      ['user', 'triangle', 10, 4, '진행 상황 알려줘'],
      ['tool', 'tick', undefined, undefined, undefined],
      ['notice', 'diamond', 6.5, 3, '권한이 필요합니다'],
      ['approval', 'diamond', 6.5, 4, 'Bash'],
      ['error', 'cross', 6.5, 3, 'api_error'],
      ['assistant', 'dot', 26, 3, ''],
    ]);
    // 표식의 x는 시각 순(오래된 것이 왼쪽)입니다.
    const xs = lane.markers.map((mark) => mark.x);
    assert.deepEqual(xs, xs.slice().sort((left, right) => left - right));
    // 같은 좌표를 다시 내도 키는 같습니다(그리는 쪽이 노드를 유지합니다).
    assert.deepEqual(model.layout(T0, WINDOW, WIDTH).lanes[0].markers.map((mark) => mark.key),
      lane.markers.map((mark) => mark.key));
    // 세션 시작·끝과 서브에이전트는 표식이 아니라 띠·갈래로 보입니다.
    assert.equal(lane.branches.length, 1);
  });

  await env.check('FlowModel: 서브에이전트 갈래는 시작→끝, 진행 중은 "지금"까지, 끝만 있으면 끝 시각에서 끝나는 6px이고 겹치면 아래 층에 쌓입니다', () => {
    assert.equal(Flow.branchStubPx, 6);
    const { model, item } = make();
    item('s', 'subagent_start', 60 * SECOND, { agent_type: 'Explore' });
    item('s', 'subagent_stop', 20 * SECOND, { agent_type: 'Explore' });
    item('s', 'subagent_start', 5 * SECOND, { agent_type: 'Plan' });
    // 끝만 있습니다(운영 데이터의 대부분). 서로 0.5초 안에 겹칩니다.
    item('s', 'subagent_stop', 30 * SECOND, { agent_type: 'general-purpose' });
    item('s', 'subagent_stop', 29.5 * SECOND);
    item('s', 'subagent_stop', 29 * SECOND, { agent_type: 'Explore' });
    const branches = model.layout(T0, WINDOW, WIDTH).lanes[0].branches;
    assert.deepEqual(branches.map((branch) => [branch.open, branch.level, branch.y, branch.x1,
      branch.x2, branch.startAt, branch.stopAt, branch.agentType]), [
      [false, 0, 33, x(60 * SECOND), x(20 * SECOND), ago(60 * SECOND), ago(20 * SECOND), 'Explore'],
      [false, 1, 37, x(30 * SECOND) - 6, x(30 * SECOND), null, ago(30 * SECOND), 'general-purpose'],
      [false, 2, 41, x(29.5 * SECOND) - 6, x(29.5 * SECOND), null, ago(29.5 * SECOND), ''],
      // 층은 세 개까지라 넷째는 세 번째 층에 겹칩니다.
      [false, 2, 41, x(29 * SECOND) - 6, x(29 * SECOND), null, ago(29 * SECOND), 'Explore'],
      [true, 0, 33, x(5 * SECOND), RIGHT, ago(5 * SECOND), null, 'Plan'],
    ]);
    // 끝은 열린 시작 가운데 같은 종류의 가장 이른 것을 닫습니다.
    const paired = make();
    paired.item('s', 'subagent_start', 70 * SECOND, { agent_type: 'Explore' });
    paired.item('s', 'subagent_start', 65 * SECOND, { agent_type: 'Plan' });
    paired.item('s', 'subagent_start', 60 * SECOND, { agent_type: 'Explore' });
    paired.item('s', 'subagent_stop', 30 * SECOND, { agent_type: 'Explore' });
    paired.item('s', 'subagent_stop', 25 * SECOND);
    paired.item('s', 'subagent_stop', 20 * SECOND, { agent_type: 'Explore' });
    paired.item('s', 'subagent_stop', 10 * SECOND, { agent_type: 'Explore' });
    assert.deepEqual(paired.model.lane('s').branches.map((branch) => [branch.startAt, branch.stopAt, branch.agentType]), [
      [ago(70 * SECOND), ago(30 * SECOND), 'Explore'],
      [ago(65 * SECOND), ago(25 * SECOND), 'Plan'],
      [ago(60 * SECOND), ago(20 * SECOND), 'Explore'],
      [null, ago(10 * SECOND), 'Explore'],
    ]);
    assert.equal(paired.model.lane('s').open.size, 0);
    // 세션이 끝났는데 끝이 오지 않은 서브에이전트는 끝난 시각에서 멈춥니다.
    const over = make();
    over.item('s', 'subagent_start', 60 * SECOND, { agent_type: 'Explore' });
    over.listRow('s', { display_state: 'ended', state: 'ended', state_since: iso(ago(20 * SECOND)), ended_at: iso(ago(20 * SECOND)) });
    assert.equal(over.model.layout(T0, WINDOW, WIDTH).lanes[0].branches[0].open, true, '정리 전에는 아직 진행 중입니다');
    over.model.prune(T0, WINDOW);
    assert.deepEqual(over.model.layout(T0, WINDOW, WIDTH).lanes[0].branches.map((branch) => [branch.open, branch.startAt, branch.stopAt]), [
      [false, ago(60 * SECOND), ago(20 * SECOND)],
    ]);
    assert.equal(over.model.lane('s').open.size, 0);
  });

  await env.check('FlowModel: prune은 창 밖의 항목·구간을 버리고 끝난 세션의 줄은 마지막 것이 창 밖으로 나가면 지웁니다', () => {
    const { model, row, item } = make();
    row('gone', { state: 'ended', state_since: iso(ago(9 * MINUTE)), ended_at: iso(ago(9 * MINUTE)) });
    item('gone', 'session_end', 9 * MINUTE, { reason: 'exit' });
    item('gone', 'user', 30 * MINUTE);
    row('live');
    item('live', 'tool', 12 * MINUTE, { tool: 'Read' });
    item('live', 'tool', 9 * MINUTE, { tool: 'Bash' });
    item('live', 'user', 5 * MINUTE);
    item('live', 'user', 50 * MINUTE);
    // 50분 전 작업 중 → 12분 전 오류 → 3분 전 입력 대기
    model.applySession({ session_id: 'live', display_state: 'errored', state_since: iso(ago(12 * MINUTE)) });
    model.applySession({ session_id: 'live', display_state: 'waiting_input', state_since: iso(ago(3 * MINUTE)) });
    assert.deepEqual(model.layout(T0, WINDOW, WIDTH).lanes.map((lane) => [lane.id, lane.ended]),
      [['gone', true], ['live', false]]);
    assert.equal(model.prune(T0, WINDOW), false, '끝난 지 9분: 아직 창 안입니다');
    assert.deepEqual([...model.lanes.keys()], ['gone', 'live']);
    // 창(과 20초 여유)보다 앞선 항목과, 창 시작 전에 끝난 상태 구간은 버립니다.
    assert.deepEqual(model.lane('live').items.map((entry) => entry.at), [ago(9 * MINUTE), ago(5 * MINUTE)]);
    assert.deepEqual(model.lane('live').segments.map((segment) => [segment.state, segment.since, segment.until]), [
      ['errored', ago(12 * MINUTE), ago(3 * MINUTE)],
      ['waiting_input', ago(3 * MINUTE), null],
    ]);
    // 산 세션의 줄은 항목이 모두 창 밖이어도 남습니다.
    model.prune(T0 + 10 * MINUTE, WINDOW);
    assert.deepEqual([...model.lanes.keys()], ['live']);
    assert.equal(model.lane('live').items.length, 0);
    assert.deepEqual(model.lane('live').segments.map((segment) => segment.state), ['waiting_input']);
  });

  await env.check('FlowModel: "지금"은 부르는 쪽이 넘기고(시계 보정) 넘기지 않으면 모형의 시계를 씁니다', () => {
    const { model, clock, row, item } = make();
    row('s');
    // 허브는 지금 T0이고 30초 전에 항목이 있었습니다. 브라우저 시계가 90초 늦으면
    // 보정하지 않은 그림에서 항목은 미래라 보이지 않습니다.
    item('s', 'user', 30 * SECOND, { text: '진행 상황 알려줘' });
    const lagging = model.layout(T0 - 90 * SECOND, WINDOW, WIDTH).lanes[0];
    assert.deepEqual(lagging.markers, []);
    const corrected = model.layout(T0, WINDOW, WIDTH).lanes[0];
    assert.equal(corrected.markers[0].x, x(30 * SECOND));
    assert.equal(corrected.markers[0].x, RIGHT - 30 * SECOND * SCALE);
    // now를 넘기지 않으면 모형의 시계입니다.
    assert.equal(model.layout(undefined, WINDOW, WIDTH).now, T0);
    assert.equal(model.prune(undefined, WINDOW), false);
    clock.now = T0 + 5 * SECOND;
    const later = model.layout(undefined, WINDOW, WIDTH);
    assert.equal(later.now, T0 + 5 * SECOND);
    assert.equal(later.lanes[0].markers[0].x, x(35 * SECOND));
    // 줄이 생긴 시각도 모형의 시계에서 옵니다.
    assert.equal(model.lane('s').bornAt, T0);
  });

  await env.check('FlowModel: 창 폭을 바꾸면 눈금이 바뀌고 좁은 창으로 prune하면 창 밖의 항목이 모형에서 빠집니다', () => {
    assert.deepEqual([...Flow.windows], [['2m', 2 * MINUTE], ['10m', 10 * MINUTE], ['30m', 30 * MINUTE]]);
    assert.equal(Flow.windowDefault, '10m');
    assert.equal(Flow.windowMs(undefined), 10 * MINUTE);
    const { model, row, item } = make();
    row('s');
    for (const minutes of [1, 5, 15, 25]) item('s', 'tool', minutes * MINUTE, { tool: 'T' + minutes });
    const ten = model.layout(T0, 10 * MINUTE, WIDTH);
    // 눈금의 자리는 픽셀 가운데로 맞춥니다.
    const snapped = (ms) => Math.round(x(ms) - 0.5) + 0.5;
    assert.deepEqual(ten.lanes[0].markers.map((mark) => [mark.x, mark.names]), [
      [snapped(5 * MINUTE), ['T5']],
      [snapped(1 * MINUTE), ['T1']],
    ]);
    assert.equal(ten.sinceLabel, '10분 전');
    const thirty = model.layout(T0, 30 * MINUTE, WIDTH);
    assert.equal(thirty.sinceLabel, '30분 전');
    assert.ok(Math.abs(thirty.scale - ten.scale / 3) < 1e-15);
    assert.equal(thirty.lanes[0].markers.length, 4);
    assert.equal(thirty.lanes[0].markers[3].x, Math.round(RIGHT - MINUTE * thirty.scale - 0.5) + 0.5);
    // 모형의 창은 밀리초입니다(주소의 `2m` 같은 이름은 페이지가 바꿉니다).
    const two = model.layout(T0, 2 * MINUTE, WIDTH);
    assert.equal(two.sinceLabel, '2분 전');
    assert.deepEqual(two.lanes[0].markers.map((mark) => mark.names), [['T1']]);
    // 2분 창으로 prune하면 창(과 20초 여유)보다 앞선 항목이 모형에서 빠지고, 버린
    // 항목은 넓은 창에서도 돌아오지 않습니다(다시 읽어야 합니다).
    assert.equal(model.prune(T0, 2 * MINUTE), false);
    assert.deepEqual(model.lane('s').items.map((entry) => entry.at), [ago(MINUTE)]);
    assert.equal(model.layout(T0, 30 * MINUTE, WIDTH).lanes[0].markers.length, 1);
  });

  await env.check('FlowModel: 상태 띠는 관찰(상태, 시각)을 이어 붙이고 유휴는 시각으로 나누며 끝난 시각부터 회색입니다', () => {
    const { model, row, listRow } = make({ idleAfterMs: 30 * MINUTE });
    // 응답의 세션 행: 창이 시작할 때의 상태
    row('s', { state: 'working', state_since: iso(ago(60 * MINUTE)) });
    assert.deepEqual(model.lane('s').segments, [{ since: ago(60 * MINUTE), until: null, state: 'working' }]);
    // 목록의 행: 지금 상태. 더 늦은 전이는 구간을 이어 붙입니다.
    assert.equal(listRow('s', { display_state: 'waiting_input', state: 'waiting_input', state_since: iso(ago(5 * MINUTE)) }), true);
    // 같은 전이에 늦은 관찰(기기가 끊겨 모름 → 다시 연결)은 상태만 바꿉니다.
    listRow('s', { display_state: 'unknown', state_since: iso(ago(5 * MINUTE)) });
    assert.equal(model.lane('s').segments.at(-1).state, 'unknown');
    listRow('s', { display_state: 'waiting_input', state_since: iso(ago(5 * MINUTE)) });
    // 더 이른 관찰(실시간 메시지 뒤에 온 응답)은 제자리에 끼웁니다.
    listRow('s', { display_state: 'errored', state_since: iso(ago(20 * MINUTE)) });
    listRow('s', { state: 'working', state_since: iso(ago(60 * MINUTE)) });
    assert.deepEqual(model.lane('s').segments.map((segment) => [segment.state, segment.since, segment.until]), [
      ['working', ago(60 * MINUTE), ago(20 * MINUTE)],
      ['errored', ago(20 * MINUTE), ago(5 * MINUTE)],
      ['waiting_input', ago(5 * MINUTE), null],
    ]);
    // 유휴: 모형에는 입력 대기로 들어가고 그림에서 idle_after가 지난 시각부터 유휴입니다.
    row('i', { state: 'idle', state_since: iso(ago(35 * MINUTE)) });
    row('j', { state: 'idle', state_since: iso(ago(50 * MINUTE)) });
    // 창 안에서 끝난 세션: 응답의 상태는 창이 시작할 때(작업 중)이고 끝난 시각은
    // ended_at에 있습니다.
    row('e', { state: 'working', state_since: iso(ago(4 * HOUR)), ended_at: iso(ago(2 * MINUTE)) });
    // 죽은 세션도 끝난 줄입니다.
    listRow('d', { display_state: 'dead', state: 'dead', state_since: iso(ago(MINUTE)) });
    const lanes = model.layout(T0, WINDOW, WIDTH).lanes;
    const laneOf = (id) => lanes.find((lane) => lane.id === id);
    assert.deepEqual(laneOf('e').bands, [
      { state: 'working', x1: LEFT, x2: x(2 * MINUTE) },
      { state: 'ended', x1: x(2 * MINUTE), x2: RIGHT },
    ]);
    assert.deepEqual([laneOf('e').ended, laneOf('e').state], [true, 'ended']);
    assert.deepEqual([laneOf('d').ended, laneOf('d').state], [true, 'dead']);
    assert.deepEqual([laneOf('i').ended, laneOf('i').state], [false, 'waiting_input']);
    assert.deepEqual(laneOf('i').bands, [
      { state: 'waiting_input', x1: LEFT, x2: x(5 * MINUTE) },
      { state: 'idle', x1: x(5 * MINUTE), x2: RIGHT },
    ]);
    assert.deepEqual(laneOf('j').bands, [{ state: 'idle', x1: LEFT, x2: RIGHT }]);
    assert.deepEqual(laneOf('s').bands, [
      { state: 'errored', x1: LEFT, x2: x(5 * MINUTE) },
      { state: 'waiting_input', x1: x(5 * MINUTE), x2: RIGHT },
    ]);
    // 같은 상태로 이어지는 구간은 하나의 띠입니다.
    listRow('s', { display_state: 'errored', state_since: iso(ago(5 * MINUTE)) });
    assert.deepEqual(model.layout(T0, WINDOW, WIDTH).lanes.find((lane) => lane.id === 's').bands,
      [{ state: 'errored', x1: LEFT, x2: RIGHT }]);
  });

  await env.check('FlowModel: 같은 항목은 한 번만 들어가고 모르는 종류·읽을 수 없는 시각은 받지 않으며 한 줄의 항목에는 상한이 있습니다', () => {
    assert.equal(Flow.itemsMax, 3000);
    const { model, item } = make();
    assert.equal(item('s', 'user', MINUTE, { text: '한 번', seq: 7 }), true);
    assert.equal(item('s', 'user', MINUTE, { text: '두 번', seq: 7 }), false, '같은 (시각, seq, 종류)');
    assert.equal(item('s', 'bogus', MINUTE), false, '항목이 아닌 종류');
    assert.equal(model.apply({ at: 'soon', seq: 1, session_id: 's', kind: 'user' }), false);
    assert.equal(model.apply({ at: iso(T0), seq: 2, session_id: '', kind: 'user' }), false);
    assert.equal(model.apply(null), false);
    assert.equal(model.applySession(null), false);
    assert.equal(model.applySession({ state: 'working' }), false);
    assert.equal(model.lane('s').items.length, 1);
    // 거꾸로 들어와도 시각, 그 다음 seq 순입니다.
    item('s', 'tool', 3 * MINUTE, { tool: 'C' });
    item('s', 'tool', 2 * MINUTE, { tool: 'B' });
    item('s', 'tool', 4 * MINUTE, { tool: 'A' });
    assert.deepEqual(model.lane('s').items.map((entry) => [entry.value, entry.key]), [
      ['A', ago(4 * MINUTE) + '|' + 6],
      ['C', ago(3 * MINUTE) + '|' + 4],
      ['B', ago(2 * MINUTE) + '|' + 5],
      ['한 번', ago(MINUTE) + '|7'],
    ]);
    // 한 줄에 ITEMS_MAX개까지이고 넘으면 가장 오래된 것을 버립니다(`index`ms 전의
    // 항목 3,005개 중 가장 오래된 다섯).
    for (let index = 0; index < Flow.itemsMax + 5; index += 1) item('flood', 'tool', index);
    const flood = model.lane('flood').items;
    assert.equal(flood.length, Flow.itemsMax);
    assert.deepEqual([flood[0].at, flood.at(-1).at], [ago(Flow.itemsMax - 1), T0]);
    // 바뀐 것만 셉니다.
    const observation = { session_id: 's', display_state: 'working', state_since: iso(ago(HOUR)) };
    assert.equal(model.applySession(observation), true);
    const steady = model.changes;
    item('s', 'user', MINUTE, { seq: 7 });
    assert.equal(model.applySession(observation), false);
    assert.equal(model.changes, steady, '같은 항목·같은 관찰은 바뀐 것이 아닙니다');
    model.reset();
    assert.equal(model.lanes.size, 0);
    assert.equal(model.changes, steady + 1);
    assert.deepEqual(model.layout(T0, WINDOW, WIDTH).lanes, []);
    assert.equal(model.layout(T0, WINDOW, WIDTH).height, 22 + 8);
  });

  await env.check('FlowModel: 줄 이름은 `기기 · 제목`(너비에 맞춰 자름)이고 설명은 제목 전체와 기기 · 프로젝트 · id8이며, 제목은 허브와 같은 차례로 정합니다', () => {
    const { model, row, item } = make();
    row('s', { title: '가'.repeat(40), project: '~/working/tools/ccwatch' });
    row('p', { project: null, title: '짧은 제목' });
    // SSE activity의 본문에는 항목에 그 세션의 지금 제목과 프로젝트가 함께 옵니다.
    item('q', 'user', MINUTE, { project: '~/x/y', title: '프롬프트 첫 줄', text: '프롬프트 첫 줄\n둘째 줄' });
    const lanes = model.layout(T0, WINDOW, WIDTH).lanes;
    assert.deepEqual(lanes.map((lane) => lane.id), ['p', 's', 'q']);
    assert.equal(lanes[0].label, 'mac-b · 짧은 제목');
    assert.equal(lanes[0].tip, '짧은 제목\nmac-b · (프로젝트 없음) · p');
    // 글꼴을 모르므로 넉넉히 잡아 자릅니다(한글은 1em, 그 밖은 0.62em).
    assert.equal(lanes[1].label, 'mac-b · ' + '가'.repeat(19) + '…');
    assert.equal(lanes[1].tip, '가'.repeat(40) + '\nmac-b · ~/working/tools/ccwatch · s');
    assert.equal(lanes[2].tip, '프롬프트 첫 줄\nmac-b · ~/x/y · q');
    // 좁은 그림에서는 제목 열이 140px로 좁아져 더 잘립니다.
    const narrow = model.layout(T0, WINDOW, 320).lanes;
    assert.equal(narrow[0].label, 'mac-b · 짧은 제목');
    assert.equal(narrow[1].label, 'mac-b · 가가가가…');
    // 목록 행에는 title이 없습니다: 이름 → 마지막 프롬프트의 첫 줄 → 프로젝트 · id8.
    // 둘 다 없는 행(`null`)에서만 프로젝트·id8으로 돌아갑니다.
    const named = { session_id: 'n', display_state: 'working', state_since: iso(ago(HOUR)) };
    model.applySession(Object.assign({}, named, { name: '  이름  ', last_prompt_excerpt: '다른 글' }));
    assert.equal(model.lane('n').title, '이름');
    model.applySession(Object.assign({}, named, { name: null, last_prompt_excerpt: '\n  프롬프트\n둘째 줄' }));
    assert.equal(model.lane('n').title, '프롬프트');
    model.applySession(Object.assign({}, named, { name: null, last_prompt_excerpt: null, project: '~/a/b/' }));
    assert.equal(model.lane('n').title, 'b · n');
    model.applySession(Object.assign({}, named, { name: null, last_prompt_excerpt: null, project: null }));
    assert.equal(model.lane('n').title, 'n');
    // 그 뒤에 온 activity 본문의 title이 지금 제목입니다.
    item('n', 'tool', MINUTE, { title: '바뀐 제목' });
    assert.equal(model.lane('n').title, '바뀐 제목');
    // 모르는 상태 이름은 모름으로 둡니다.
    model.applySession(Object.assign({}, named, { display_state: 'paused' }));
    assert.equal(model.lane('n').segments.at(-1).state, 'unknown');
  });
}

// ---- 다시보기 (M7 3단계): 순수 블록(가상 시계·대본·재생기) ----

// `env.flowReplay`은 페이지 스크립트에서 떼어 낸 FlowReplay입니다(harness.js). 시간 원천을
// 넘겨 받는 가상 시계의 규칙, 응답과 목록의 행으로 대본을 만드는 차례, 대본을 모형에
// 넣는 재생기(앞으로 가기·뒤로 가서 다시 만들기)를 봅니다.
async function replayModelScenario(env) {
  const Replay = env.flowReplay;
  const Flow = env.flowModel;
  const T0 = Date.UTC(2026, 11, 10, 0, 0, 0);
  const iso = (ms) => new Date(ms).toISOString();
  const at = (ms) => T0 + ms;
  const SPAN = HOUR;
  const WINDOW = 10 * MINUTE;
  const WIDTH = 1000;

  await env.check('FlowReplay: 가상 시계는 넘겨받은 시간 원천과 배속으로 가고, 멈추면 서고, 끝에 닿으면 멈춥니다', () => {
    assert.deepEqual(Replay.speeds, [1, 10, 60, 600]);
    assert.equal(Replay.speedDefault, 60);
    assert.equal(Replay.maxMs, 24 * HOUR);
    assert.equal(Replay.animatedMax, 10);
    // 시간 원천 없이는 만들 수 없고(전역 시계를 쓰지 않습니다), 범위·배속도 검사합니다.
    assert.throws(() => Replay.createClock({ start: 0, end: 1 }), /시간 원천/);
    assert.throws(() => Replay.createClock({ now: () => 0, start: 10, end: 5 }), /범위/);
    assert.throws(() => Replay.createClock({ now: () => 0, start: 0, end: NaN }), /범위/);
    assert.throws(() => Replay.createClock({ now: () => 0, start: 0, end: 1, speed: 30 }), /배속/);

    // 실제 시각은 `real.now`로만 움직입니다.
    const real = { now: 1000 };
    const clock = Replay.createClock({ now: () => real.now, start: T0, end: T0 + SPAN });
    assert.equal(clock.speed, 60);
    assert.equal(clock.playing, false);
    assert.equal(clock.now(), T0, '만든 직후에는 범위의 시작에 멈춰 있습니다');
    clock.play();
    assert.equal(clock.playing, true);
    real.now += 1000;
    // 읽기(now)는 상태를 바꾸지 않습니다. tick을 해야 `at`이 맞춰집니다.
    assert.equal(clock.at, T0);
    assert.equal(clock.now(), at(60 * SECOND));
    assert.equal(clock.tick(), at(60 * SECOND));
    assert.equal(clock.at, at(60 * SECOND));
    // 배속을 바꾸면 흐른 만큼은 옛 배속으로 먼저 맞춥니다.
    real.now += 500;
    assert.equal(clock.setSpeed(10), true);
    assert.equal(clock.at, at(90 * SECOND));
    real.now += 1000;
    assert.equal(clock.tick(), at(100 * SECOND), '1초에 10초씩입니다');
    assert.equal(clock.setSpeed(30), false, '없는 배속은 받지 않습니다');
    assert.equal(clock.speed, 10);
    // 멈추면 실제 시간이 흘러도 가상 시각은 그대로입니다.
    real.now += 2000;
    clock.pause();
    assert.equal(clock.at, at(120 * SECOND), '멈추기 직전까지 흐른 만큼은 맞춥니다');
    assert.equal(clock.playing, false);
    real.now += HOUR;
    assert.equal(clock.now(), at(120 * SECOND));
    assert.equal(clock.tick(), at(120 * SECOND));
    // 재생 중에 옮기면 그 자리에서 이어 갑니다.
    clock.play();
    assert.equal(clock.seek(at(30 * MINUTE)), true);
    assert.equal(clock.playing, true);
    real.now += 1000;
    assert.equal(clock.tick(), at(30 * MINUTE + 10 * SECOND));
    assert.equal(clock.seek('soon'), false);
    assert.equal(clock.at, at(30 * MINUTE + 10 * SECOND), '읽을 수 없는 자리는 무시합니다');
    // 범위 밖은 끝으로 맞추고, 끝에 가면 멈춥니다.
    clock.seek(at(SPAN + HOUR));
    assert.equal(clock.at, T0 + SPAN);
    assert.equal(clock.playing, false);
    // 끝에서 재생하면 처음부터입니다.
    clock.play();
    assert.equal(clock.at, T0);
    assert.equal(clock.playing, true);
    // 끝에 닿으면 끝에서 멈춥니다(600배로 10초 흐르면 100시간).
    clock.setSpeed(600);
    real.now += 10 * SECOND;
    assert.equal(clock.tick(), T0 + SPAN);
    assert.equal(clock.playing, false);
    // 실제 시계가 거꾸로 가면 가상 시각도 뒤로 가지 않습니다.
    clock.seek(at(5 * MINUTE));
    clock.play();
    real.now -= 5000;
    assert.equal(clock.tick(), at(5 * MINUTE));
    assert.equal(clock.seek(at(-HOUR)), true);
    assert.equal(clock.at, T0, '시작보다 앞은 시작으로 맞춥니다');
  });

  await env.check('FlowReplay: 대본은 세션 행 → 끝난 시각 → 항목 → 목록의 행 차례이고 범위 안의 것만 담습니다', () => {
    const row = (id, extra) => Object.assign({
      session_id: id, id8: id, host: 'mac-b', project: '~/a', title: '제목 ' + id,
      state: 'working', state_since: iso(at(-HOUR)), started_at: iso(at(-2 * HOUR)), ended_at: null,
    }, extra);
    const item = (session, kind, ms, seq) => ({ at: iso(at(ms)), seq, session_id: session, host: 'mac-b', kind });
    const data = {
      truncated: true,
      sessions: [
        // a: 범위에 이미 있던 세션. 끝나지 않았습니다.
        row('a'),
        // b: 범위 안에서 생겨(10분) 범위 안에서 끝났습니다(20분).
        row('b', { state_since: iso(at(10 * MINUTE)), started_at: iso(at(10 * MINUTE)), ended_at: iso(at(20 * MINUTE)) }),
        // c: 범위에 있다가 50분에 끝났습니다.
        row('c', { ended_at: iso(at(50 * MINUTE)) }),
        // d: 범위가 시작하기 전에 이미 끝난 세션입니다.
        row('d', { state: 'ended', state_since: iso(at(-2 * HOUR)), ended_at: iso(at(-HOUR)) }),
        // e: 범위가 끝난 뒤(5분 뒤)에 끝났습니다.
        row('e', { ended_at: iso(at(SPAN + 5 * MINUTE)) }),
        { state: 'working' },
      ],
      items: [
        item('a', 'user', 5 * MINUTE, 1),
        item('b', 'tool', 12 * MINUTE, 2),
        item('c', 'assistant', 30 * MINUTE, 3),
        // 세션 행이 없는 세션의 항목도 대본에 듭니다.
        item('x', 'user', 40 * MINUTE, 4),
        { at: 'soon', seq: 5, session_id: 'a', kind: 'user' },
        null,
      ],
    };
    const list = [
      // a는 45분에 입력 대기가 됐습니다(범위 안의 마지막 상태).
      { session_id: 'a', display_state: 'waiting_input', state_since: iso(at(45 * MINUTE)) },
      // 응답이 준 상태와 같은 전이면 대본에 넣지 않습니다.
      { session_id: 'a', display_state: 'working', state_since: iso(at(-HOUR)) },
      // b는 20분에 죽었습니다(끝난 시각과 같습니다).
      { session_id: 'b', display_state: 'dead', state_since: iso(at(20 * MINUTE)) },
      // 범위가 끝난 뒤의 상태는 넣지 않습니다.
      { session_id: 'c', display_state: 'working', state_since: iso(at(SPAN + MINUTE)) },
      // 응답에 없는 세션은 넣지 않습니다.
      { session_id: 'zzz', display_state: 'working', state_since: iso(at(3 * MINUTE)) },
      { session_id: 'x' },
      null,
    ];
    const script = Replay.script({ from: T0, to: T0 + SPAN, data, list });
    assert.equal(script.truncated, true, '잘렸다는 표시도 넘겨 받습니다');
    assert.deepEqual(script.events.map((event) => [event.at - T0, event.rank, event.kind, event.body.session_id]), [
      [0, 0, 'session', 'a'],
      [0, 0, 'session', 'c'],
      [0, 0, 'session', 'd'],
      [0, 0, 'session', 'e'],
      [5 * MINUTE, 2, 'item', 'a'],
      [10 * MINUTE, 0, 'session', 'b'],
      [12 * MINUTE, 2, 'item', 'b'],
      [20 * MINUTE, 1, 'ended', 'b'],
      [20 * MINUTE, 3, 'list', 'b'],
      [30 * MINUTE, 2, 'item', 'c'],
      [40 * MINUTE, 2, 'item', 'x'],
      [45 * MINUTE, 3, 'list', 'a'],
      [50 * MINUTE, 1, 'ended', 'c'],
    ]);
    // 범위 뒤에 끝난 세션(e)과 범위 안에서 끝난 세션(b·c)의 행에는 끝난 시각이 없습니다.
    // 범위 전에 끝난 세션(d)은 그대로이고, 살아 있는 세션(a)의 `null`도 그대로입니다.
    const rowOf = (id) => script.events.find((event) => event.kind === 'session' && event.body.session_id === id).body;
    for (const id of ['b', 'c', 'e']) assert.equal(rowOf(id).ended_at, undefined, id);
    assert.equal(rowOf('a').ended_at, null);
    assert.equal(rowOf('d').ended_at, iso(at(-HOUR)));
    assert.equal(data.sessions[2].ended_at, iso(at(50 * MINUTE)), '받은 행을 고치지 않습니다');
    const ended = script.events.filter((event) => event.kind === 'ended');
    assert.deepEqual(ended.map((event) => event.body), [
      { session_id: 'b', ended_at: iso(at(20 * MINUTE)) },
      { session_id: 'c', ended_at: iso(at(50 * MINUTE)) },
    ]);
    // 입력이 비어 있어도 대본은 비어 있을 뿐입니다.
    const empty = Replay.script({ from: T0, to: T0 + SPAN });
    assert.deepEqual(empty.events, []);
    assert.equal(empty.truncated, false);
  });

  await env.check('FlowReplay: 재생기는 가상 시각까지의 대본만 순서대로 넣고, 뒤로 가면 처음부터 다시 만들어 앞으로 재생한 것과 같습니다', () => {
    const row = (id, extra) => Object.assign({
      session_id: id, id8: id, host: 'mac-b', project: '~/a', title: '제목 ' + id,
      state: 'working', state_since: iso(at(-HOUR)), started_at: iso(at(-3 * HOUR)), ended_at: null,
    }, extra);
    const items = [];
    let seq = 0;
    for (let minute = 1; minute < 60; minute += 1) {
      // a는 매 분 도구를 부르고, 짝수 분에는 사용자 메시지도 있습니다. 10분에는 끝만
      // 기록된 서브에이전트, 22분에는 끝이 없는 서브에이전트가 있고 40분에 끝납니다.
      items.push({ at: iso(at(minute * MINUTE)), seq: seq += 1, session_id: 'a', host: 'mac-b', kind: 'tool', tool: 'T' + minute });
      if (minute % 2 === 0) {
        items.push({ at: iso(at(minute * MINUTE + SECOND)), seq: seq += 1, session_id: 'a', host: 'mac-b', kind: 'user', text: 'p' + minute });
      }
    }
    items.push({ at: iso(at(10 * MINUTE)), seq: seq += 1, session_id: 'a', host: 'mac-b', kind: 'subagent_stop', agent_type: 'general-purpose' });
    items.push({ at: iso(at(22 * MINUTE)), seq: seq += 1, session_id: 'a', host: 'mac-b', kind: 'subagent_start', agent_type: 'Explore' });
    items.push({ at: iso(at(15 * MINUTE)), seq: seq += 1, session_id: 'b', host: 'mac-c', kind: 'user', text: '미니' });
    const data = {
      sessions: [
        row('a', { ended_at: iso(at(40 * MINUTE)) }),
        row('b', { host: 'mac-c', ended_at: iso(at(16 * MINUTE)) }),
      ],
      items,
    };
    // a는 42분에 다시 살아났습니다(목록의 행).
    const list = [{ session_id: 'a', display_state: 'working', state_since: iso(at(42 * MINUTE)) }];
    const script = Replay.script({ from: T0, to: T0 + SPAN, data, list });
    let windowMs = WINDOW;
    const make = () => {
      const model = Flow.create({ clock: () => T0, idleAfterMs: 30 * MINUTE });
      const player = Replay.createPlayer({ script, model, windowMs: () => windowMs });
      return { model, player };
    };
    // 모형과 그림의 모양입니다(줄·항목·구간·갈래·좌표).
    const shape = (model, now) => ({
      lanes: [...model.lanes.values()].map((lane) => ({
        id: lane.id,
        items: lane.items.map((entry) => entry.key),
        segments: lane.segments.map((segment) => [segment.state, segment.since - T0, segment.until === null ? null : segment.until - T0]),
        branches: lane.branches.map((branch) => [branch.startAt === null ? null : branch.startAt - T0, branch.stopAt - T0]),
        open: [...lane.open.values()].map((agent) => agent.at - T0),
        endedAt: lane.endedAt === null ? null : lane.endedAt - T0,
      })),
      layout: model.layout(now, windowMs, WIDTH),
    });

    // 앞으로: 1분씩 재생합니다(그림을 그릴 때마다 창 밖을 칩니다).
    const forward = make();
    assert.equal(forward.player.at, T0);
    let born = forward.player.advance(T0);
    assert.equal(born.rebuilt, false);
    assert.deepEqual(born.born.sort(), ['a', 'b'], '범위의 시작에서 두 줄이 생깁니다');
    assert.deepEqual(forward.model.lane('a').items, [], '아직 항목이 없습니다');
    forward.model.prune(T0, windowMs);
    const snapshots = {};
    for (let minute = 1; minute <= 50; minute += 1) {
      born = forward.player.advance(at(minute * MINUTE));
      forward.model.prune(at(minute * MINUTE), windowMs);
      // 그 시각까지의 항목만 모형에 있습니다.
      const latest = forward.model.lane('a').items.at(-1);
      assert.ok(latest.at <= at(minute * MINUTE));
      if (minute === 39) {
        // 끝나기 전에는 서브에이전트가 진행 중입니다.
        assert.equal(forward.model.lane('a').open.size, 1);
        assert.equal(forward.model.lane('a').segments.at(-1).state, 'working');
        assert.deepEqual(born.born, []);
      }
      if (minute === 41) {
        // 40분에 끝나면서 열린 갈래는 끝난 시각에서 멈춥니다.
        assert.equal(forward.model.lane('a').open.size, 0);
        assert.equal(forward.model.lane('a').segments.at(-1).state, 'ended');
      }
      if (minute === 20) {
        // b는 16분에 끝나 회색이 되고(목록의 행이 없어 `ended`), 창 밖으로 나가면 사라집니다.
        assert.equal(forward.model.lane('b').endedAt, at(16 * MINUTE));
        assert.equal(forward.model.lane('b').segments.at(-1).state, 'ended');
      }
      if (minute === 27) assert.equal(forward.model.lane('b'), null, '끝난 지 11분: 10분 창 밖으로 나가 지워집니다');
      if (minute === 37 || minute === 45) snapshots[minute] = shape(forward.model, at(minute * MINUTE));
    }
    // 42분에 다시 살아났습니다.
    assert.equal(forward.model.lane('a').segments.at(-1).state, 'working');
    assert.deepEqual(forward.model.lane('a').segments.map((segment) => segment.state), ['working', 'ended', 'working']);
    assert.equal(forward.player.at, at(50 * MINUTE));

    // 뒤로: 37분으로 돌아가면 처음부터 다시 만들고, 앞으로 재생했을 때와 모양이 같습니다.
    born = forward.player.advance(at(37 * MINUTE));
    assert.equal(born.rebuilt, true);
    assert.deepEqual(born.born, [], '다시 만들 때는 새로 생긴 줄이 아닙니다');
    assert.equal(forward.player.at, at(37 * MINUTE));
    forward.model.prune(at(37 * MINUTE), windowMs);
    assert.deepEqual(shape(forward.model, at(37 * MINUTE)), snapshots[37]);
    // 45분으로 다시 앞으로 가도 같습니다.
    born = forward.player.advance(at(45 * MINUTE));
    assert.equal(born.rebuilt, false);
    forward.model.prune(at(45 * MINUTE), windowMs);
    assert.deepEqual(shape(forward.model, at(45 * MINUTE)), snapshots[45]);
    assert.deepEqual(born.born, [], '줄은 이미 있습니다');

    // 창을 넓히면(30분) 좁은 창에서 버린 항목이 돌아옵니다(다시 만들 때부터 넓은 창으로
    // 창 밖을 칩니다). 45분의 30분 창에는 14분 이후의 표식이 모두 있습니다.
    windowMs = 30 * MINUTE;
    forward.player.advance(at(44 * MINUTE));
    forward.model.prune(at(44 * MINUTE), windowMs);
    const shown = (ms) => forward.model.layout(ms, windowMs, WIDTH).lanes
      .find((lane) => lane.id === 'a').markers.length;
    const marksOf = (item) => item.session_id === 'a' && !item.kind.startsWith('subagent');
    const between = items.filter((item) => marksOf(item) &&
      Date.parse(item.at) >= at(14 * MINUTE) && Date.parse(item.at) <= at(44 * MINUTE));
    // 30분 창: 1분은 21.5px라 눈금이 묶이지 않고 도구·사용자 메시지가 모두 보입니다.
    assert.equal(shown(at(44 * MINUTE)), between.length);
    assert.ok(between.length > 40, `30분 창의 표식 ${between.length}개`);
    // 같은 모형을 좁은 창(10분)으로 그리면 34분 이후만 보입니다: 도구 11(34~44분)과
    // 사용자 메시지 5(34~42분. 44분 01초의 것은 가상 시각보다 뒤라 아직입니다).
    windowMs = WINDOW;
    assert.equal(shown(at(44 * MINUTE)), 16);
    windowMs = 30 * MINUTE;

    // 같은 자리로 가면 아무 일도 없고, 범위 밖의 자리는 끝으로 맞춥니다. 쓸 수 없는 자리는
    // 모형을 그대로 둡니다.
    const before = shape(forward.model, at(44 * MINUTE));
    assert.equal(forward.player.advance(at(44 * MINUTE)).rebuilt, false);
    assert.equal(forward.player.advance(NaN).rebuilt, false);
    assert.deepEqual(shape(forward.model, at(44 * MINUTE)), before);
    forward.player.advance(at(SPAN + HOUR));
    assert.equal(forward.player.at, T0 + SPAN);
    forward.player.advance(at(-HOUR));
    assert.equal(forward.player.at, T0);
    assert.equal(forward.model.lanes.size, 2);

    // 끝·목록의 행은 모형에 있는 줄에만 잇고, 상태가 바뀌는 자리에서 창 밖을 칩니다.
    // b는 16분에 끝납니다. 10분 창에서 26분부터는 창 밖이지만, 재생기가 창 밖을 치는
    // 것은 상태가 바뀌는 자리라 40분(a가 끝난 곳)에야 지워집니다(그림을 그릴 때마다
    // 치는 창 밖 정리는 페이지의 일입니다).
    windowMs = WINDOW;
    const gone = make();
    gone.player.advance(at(16 * MINUTE));
    assert.ok(gone.model.lane('b'), '끝난 직후에는 줄이 있습니다');
    gone.player.advance(at(30 * MINUTE));
    assert.ok(gone.model.lane('b'), '끝난 지 14분: 상태가 바뀌는 자리가 없어 아직 있습니다');
    gone.player.advance(at(41 * MINUTE));
    assert.equal(gone.model.lane('b'), null, '40분에 a가 끝나며 창 밖을 치면 지워집니다');
    assert.deepEqual([...gone.model.lanes.keys()], ['a']);
  });
}

// ---- 대화 흐름 (M7 4단계): 순수 모형 ----

// 항목의 종류마다 값이 든 키입니다(허브 activity::ItemKind::value_key와 같습니다).
const SEQ_KEYS = {
  session_start: 'source', session_end: 'reason', user: 'text', notice: 'text', error: 'text',
  approval: 'tool', tool: 'tool', subagent_start: 'agent_type', subagent_stop: 'agent_type',
};

// `env.seqModel`은 페이지 스크립트에서 떼어 낸 SeqModel입니다(harness.js). 페이지를 띄우지
// 않고 DOM도 전역도 없이 node에서 돌아가는지, 그리고 묶기(도구·서브에이전트·응답 시간)·
// 세로줄 차례·50번 주고받기 접기·좌표·mermaid 글의 규칙을 봅니다. 그린 모양은 seqScenario가
// 봅니다.
async function seqModelScenario(env) {
  const Seq = env.seqModel;
  const T0 = Date.UTC(2026, 11, 11, 3, 0, 0);
  const iso = (ms) => new Date(ms).toISOString();
  const kinds = (model) => model.rows.map((row) => row.kind);
  // T0에서 `ms`ms 뒤의 항목입니다. 값은 종류의 키로 들어가고 `extra`는 그대로 붙습니다.
  const item = (kind, ms, value, extra) => {
    const body = Object.assign({
      at: iso(T0 + ms), seq: Math.round(ms / 100) + 1, session_id: 's-1', host: 'mac-b', kind,
    }, extra);
    if (value !== undefined) body[SEQ_KEYS[kind]] = value;
    return body;
  };

  await env.check('SeqModel: 연달은 도구 호출은 한 행(처음 쓴 차례의 이름, 다섯 개까지)이고 나머지는 항목마다 한 행입니다', () => {
    assert.equal(Seq.keep, 50);
    const items = [
      item('session_start', 0, 'startup'),
      item('user', 1000, '빌드해 줘'),
      item('tool', 2000, 'Bash'),
      item('tool', 3000, 'Read'),
      item('tool', 4000, 'Bash'),
      item('tool', 5000),
      item('assistant', 6000),
      item('notice', 7000, '권한이 필요합니다'),
      item('user', 8000, '  multi  line\nprompt  '),
      item('tool', 9000, 'A'),
      item('tool', 9100, 'B'),
      item('tool', 9200, 'C'),
      item('tool', 9300, 'D'),
      item('tool', 9400, 'E'),
      item('tool', 9500, 'F'),
      item('approval', 9600, 'Bash'),
      item('tool', 9700, 'G'),
      item('assistant', 10000),
      item('error', 11000, 'api_error'),
      item('session_end', 12000, 'exit'),
      // 항목이 아닌 종류와 읽을 수 없는 시각은 받지 않습니다.
      { at: iso(T0), seq: 1, session_id: 's-1', kind: 'post_tool_use' },
      item('user', 13000, 'x', { at: 'not a time' }),
    ];
    // 차례가 거꾸로 섞여 있어도 시각·seq 차례로 묶습니다.
    const model = Seq.build(items.slice().reverse(), { title: '세션 제목' });
    assert.deepEqual(kinds(model), [
      'session_start', 'user', 'tools', 'assistant', 'notice', 'user', 'tools', 'approval',
      'tools', 'assistant', 'error', 'session_end',
    ]);
    const [start, ask, tools, reply, alert, again, six, askApproval, after, reply2, failure, end] =
      model.rows;
    assert.equal(start.label, '세션 시작 · startup');
    assert.equal(end.label, '세션 끝 · exit');
    // 사용자 메시지: 화살표 옆에는 첫 줄, 설명에는 전체 글(여러 줄 그대로)입니다.
    assert.equal(ask.label, '빌드해 줘');
    assert.equal(ask.note, '빌드해 줘');
    assert.equal(again.label, 'multi line');
    assert.equal(again.note, 'multi  line\nprompt');
    // 도구 묶음: 이름 없는 호출도 횟수에 들어가고 이름은 처음 쓴 차례입니다.
    assert.equal(tools.label, '도구 4회 · Bash, Read');
    assert.deepEqual(tools.names, ['Bash', 'Read']);
    assert.deepEqual(tools.calls.map((call) => call.tool), ['Bash', 'Read', 'Bash', '']);
    assert.equal(tools.count, 4);
    assert.equal(tools.last, T0 + 5000);
    assert.equal(six.label, '도구 6회 · A, B, C, D, E …');
    assert.deepEqual(six.names, ['A', 'B', 'C', 'D', 'E', 'F']);
    // 승인 요청은 도구 묶음을 끊습니다.
    assert.equal(askApproval.label, '승인 요청 · Bash');
    assert.equal(after.label, '도구 1회 · G');
    // 응답 완료: 직전 사용자 메시지부터 걸린 시간입니다.
    assert.equal(reply.label, '응답 · 5초');
    assert.equal(reply.from, 'session');
    assert.equal(reply.to, 'user');
    assert.equal(reply2.label, '응답 · 2초');
    assert.equal(alert.label, '알림 · 권한이 필요합니다');
    assert.equal(failure.label, '오류 · api_error');
    assert.deepEqual([ask.from, ask.to, askApproval.from, askApproval.to],
      ['user', 'session', 'session', 'user']);
    // 세로줄은 사용자, 세션(제목) 차례입니다.
    assert.deepEqual(model.lanes.map((lane) => [lane.id, lane.key, lane.label, lane.tip]), [
      ['U', 'user', '사용자', '사용자'],
      ['S', 'session', '세션 제목', '세션 제목'],
    ]);
    assert.equal(model.hidden, 0);
    assert.equal(model.exchanges, 2);
  });

  await env.check('SeqModel: 응답 완료에는 직전 사용자 메시지부터 걸린 시간이 붙습니다(앞에 사용자 메시지가 없으면 뺍니다)', () => {
    const model = Seq.build([
      item('assistant', 500),
      item('user', 1000, 'a'),
      item('assistant', 134000),
      item('notice', 150000, '알림'),
      item('assistant', 201000),
      item('user', 300000, 'b'),
      item('assistant', 4025000),
    ]);
    // 직전 사용자 메시지 기준이라 알림 뒤의 응답 완료에도 시간이 붙습니다.
    assert.deepEqual(model.rows.map((row) => row.label), [
      '응답', 'a', '응답 · 2분 13초', '알림 · 알림', '응답 · 3분 20초', 'b', '응답 · 1시간 2분',
    ]);
    assert.deepEqual(model.rows.map((row) => row.elapsed),
      [null, undefined, 133000, undefined, 200000, undefined, 3725000]);
    assert.equal(model.rows[4].note, '직전 사용자 메시지부터 3분 20초');
    assert.equal(model.rows[0].note, '');
  });

  await env.check('SeqModel: 서브에이전트 세로줄은 종류별로 처음 나온 차례이고, 시작 기록이 없는 끝도 세로줄과 끝 화살표를 그립니다', () => {
    const live = Seq.build([
      item('subagent_stop', 1000, 'Explore'),
      item('user', 2000, 'a'),
      item('subagent_start', 3000, 'Plan'),
      item('subagent_stop', 4000, 'Explore'),
      item('subagent_stop', 5000, 'general-purpose'),
      item('subagent_start', 6000, 'Explore'),
      item('subagent_stop', 7000),
      item('assistant', 8000),
    ]);
    assert.deepEqual(live.lanes.map((lane) => [lane.id, lane.key, lane.label, lane.tip]), [
      ['U', 'user', '사용자', '사용자'],
      ['S', 'session', '세션', '세션'],
      ['A1', 'a:Explore', 'Explore', '서브에이전트 · Explore'],
      ['A2', 'a:Plan', 'Plan', '서브에이전트 · Plan'],
      ['A3', 'a:general-purpose', 'general-purpose', '서브에이전트 · general-purpose'],
      ['A4', 'a:', '서브에이전트', '서브에이전트 · 서브에이전트'],
    ]);
    assert.deepEqual(live.rows.map((row) => [row.kind, row.from, row.to]), [
      ['agent_stop', 'a:Explore', 'session'],
      ['user', 'user', 'session'],
      ['agent_start', 'session', 'a:Plan'],
      ['agent_stop', 'a:Explore', 'session'],
      ['agent_stop', 'a:general-purpose', 'session'],
      ['agent_start', 'session', 'a:Explore'],
      ['agent_stop', 'a:', 'session'],
      ['assistant', 'session', 'user'],
    ]);
    assert.deepEqual(live.rows.map((row) => row.label),
      ['끝', 'a', '시작', '끝', '끝', '시작', '끝', '응답 · 6초']);
    // 시작을 못 찾은 끝(운영 데이터의 대부분)과 끝을 못 찾은 시작입니다.
    assert.equal(live.rows[0].orphan, true);
    assert.equal(live.rows[0].note, 'Explore\n(시작 기록 없음)');
    assert.equal(live.rows[2].open, true);
    assert.equal(live.rows[2].note, 'Plan');
    // 종류를 모르는 끝은 다른 종류의 시작을 닫지 않습니다.
    assert.equal(live.rows[6].orphan, true);
    assert.equal(live.rows[5].open, true);
    // 끝은 같은 종류의 열린 시작 가운데 가장 이른 것을 닫습니다.
    const paired = Seq.build([
      item('subagent_start', 1000, 'Explore'),
      item('subagent_start', 2000, 'Plan'),
      item('subagent_start', 3000, 'Explore'),
      item('subagent_stop', 4000, 'Explore'),
      item('subagent_stop', 5000, 'Explore'),
      item('subagent_stop', 6000, 'Plan'),
    ]);
    assert.deepEqual(paired.rows.filter((row) => row.kind === 'agent_start').map((row) => row.open),
      [false, false, false]);
    assert.deepEqual(paired.rows.filter((row) => row.kind === 'agent_stop').map((row) => row.orphan),
      [false, false, false]);
    // 끝난 세션에서 끝을 못 찾은 시작에는 그 사실을 적습니다(살아 있는 세션은 진행 중일 수 있습니다).
    const ended = Seq.build([item('subagent_start', 1000, 'Explore')], { ended: true });
    assert.equal(ended.rows[0].open, true);
    assert.equal(ended.rows[0].note, 'Explore\n(끝 기록 없음)');
  });

  await env.check('SeqModel: 읽은 것 가운데 최근 50번의 주고받기(사용자 메시지 기준)만 보이고 그 앞은 접힌 수로 돌려줍니다', () => {
    const many = [item('session_start', 0, 'startup')];
    for (let index = 0; index < 55; index += 1) {
      many.push(item('user', 10000 + index * 10000, '주고받기 ' + index));
      many.push(item('assistant', 15000 + index * 10000));
    }
    const model = Seq.build(many);
    assert.equal(model.hidden, 5);
    assert.equal(model.exchanges, 50);
    assert.equal(model.rows.length, 100);
    // 다섯 번째 주고받기부터(그 앞의 세션 시작 표시도 함께 접힙니다).
    assert.equal(model.rows[0].kind, 'user');
    assert.equal(model.rows[0].label, '주고받기 5');
    assert.equal(model.rows[99].label, '응답 · 5초');
    const all = Seq.build(many, { keep: Infinity });
    assert.equal(all.hidden, 0);
    assert.equal(all.exchanges, 55);
    assert.equal(all.rows.length, 111);
    assert.equal(all.rows[0].kind, 'session_start');
    assert.equal(Seq.build(many, { keep: 10 }).hidden, 45);
    assert.equal(Seq.build(many, { keep: 100 }).hidden, 0);
    // 차례가 섞여 있어도 같은 결과이고, 같은 항목(시각·seq·종류)은 한 번만 셉니다.
    const shuffled = Seq.build(many.slice().reverse().concat(many.slice(0, 3)));
    assert.deepEqual(kinds(shuffled), kinds(model));
    assert.deepEqual(shuffled.rows.map((row) => row.key), model.rows.map((row) => row.key));
  });

  await env.check('SeqModel: 좌표 — 세로줄은 사용자·세션·서브에이전트 차례이고 행은 위에서 아래이며, 좁으면 그림이 넓어지고 글은 자리에 맞춰 자릅니다', () => {
    const title = '가나다라마바사아자차카타파하가나다라마바사아자차카타파하';
    const model = Seq.build([
      item('session_start', 0, 'startup'),
      item('user', 1000, '빌드해 줘'),
      item('tool', 2000, 'Read'),
      item('tool', 3000, 'Bash'),
      item('tool', 4000, 'Read'),
      item('assistant', 5000),
      item('subagent_stop', 6000, 'Explore'),
    ], { title });
    const laid = Seq.layout(model, { width: 1000, expanded: new Set() });
    // 너비 1000: 시각 열 58 + 여백. 서브에이전트 한 줄이 오른쪽 40%(370px)를, 사용자
    // 세로줄은 남은 구간(556px)의 20% 자리에 있습니다.
    assert.equal(laid.width, 1000);
    assert.deepEqual(laid.lanes.map((lane) => [lane.id, lane.x]), [['U', 177], ['S', 622], ['A1', 807]]);
    assert.deepEqual([laid.lanes[0].label, laid.lanes[2].label], ['사용자', 'Explore']);
    assert.equal(laid.lanes[1].full, title);
    // 제목은 머리글 상자에 맞춰 자르고(말줄임표) 전체는 설명에 있습니다. 상자는 이웃과 겹치지 않습니다.
    assert.ok(laid.lanes[1].label.endsWith('…'));
    assert.equal(laid.lanes[1].tip, title);
    for (let at = 1; at < laid.lanes.length; at += 1) {
      assert.ok(laid.lanes[at - 1].boxX + laid.lanes[at - 1].boxW <= laid.lanes[at].boxX);
    }
    // 행: 세션 시작 24, 화살표 32, 도구 묶음 24. 처음 여백 8, 마지막 14.
    assert.deepEqual(laid.lines.map((line) => [line.part, line.kind, line.y, line.h]), [
      ['mark', 'session_start', 8, 24],
      ['arrow', 'user', 32, 32],
      ['tools', 'tools', 64, 24],
      ['arrow', 'assistant', 88, 32],
      ['arrow', 'agent_stop', 120, 32],
    ]);
    assert.equal(laid.height, 152 + 14);
    const [start, ask, tools, reply, stop] = laid.lines;
    assert.deepEqual([start.x, start.textX, start.text], [622, 632, '세션 시작 · startup']);
    // 사용자 → 세션: 글은 화살표가 시작하는 쪽(왼쪽 맞춤)에 있습니다.
    assert.deepEqual([ask.x1, ask.x2, ask.textX, ask.anchor, ask.text], [177, 622, 183, 'start', '빌드해 줘']);
    // 사용자 메시지 행 위에는 주고받기의 구분선이 있습니다(그림의 첫 줄은 제외).
    assert.equal(ask.sep, true);
    // 세션 → 사용자: 글은 오른쪽 맞춤입니다.
    assert.deepEqual([reply.x1, reply.x2, reply.textX, reply.anchor, reply.text],
      [622, 177, 616, 'end', '응답 · 4초']);
    // 서브에이전트 → 세션: 점선(-->>)입니다.
    assert.deepEqual([stop.x1, stop.x2, stop.dashed, stop.text], [807, 622, true, '끝']);
    // 도구 묶음: 세로줄 오른쪽에 펼침 표시와 글이 있습니다.
    assert.deepEqual([tools.textX, tools.twistX, tools.text, tools.open],
      [643, 632, '도구 3회 · Read, Bash', false]);
    // 세로줄: 사용자·세션은 그림 전체, 끝만 있는 서브에이전트는 끝 화살표 주변입니다.
    assert.deepEqual(laid.lanes.map((lane) => [lane.from, lane.until]), [[0, 166], [0, 166], [108, 144]]);

    // 펼친 도구 묶음: 머리줄 뒤에 호출 한 줄씩(17px)입니다.
    const open = Seq.layout(model, { width: 1000, expanded: new Set([tools.row.key]) });
    assert.deepEqual(open.lines.map((line) => [line.part, line.kind, line.y]), [
      ['mark', 'session_start', 8],
      ['arrow', 'user', 32],
      ['tools', 'tools', 64],
      ['call', 'tool', 88],
      ['call', 'tool', 105],
      ['call', 'tool', 122],
      ['arrow', 'assistant', 139],
      ['arrow', 'agent_stop', 171],
    ]);
    assert.deepEqual(open.lines.filter((line) => line.part === 'call').map((line) => line.text),
      ['Read', 'Bash', 'Read']);
    assert.equal(open.lines[2].open, true);
    assert.equal(open.height, 171 + 32 + 14);
    assert.equal(new Set(open.lines.map((line) => line.key)).size, open.lines.length, '키는 서로 다릅니다');
    assert.notEqual(open.lines[2].stamp, laid.lines[2].stamp, '펼침 여부가 바뀌면 모양표가 바뀝니다');

    // 좁은 용기(320)에서는 세로줄의 최소 너비를 지키려고 그림이 넓어집니다(가로 스크롤).
    const narrow = Seq.layout(model, { width: 320, expanded: new Set() });
    assert.equal(narrow.width, 8 + 58 + 56 + 120 + 72 + 8);
    assert.deepEqual(narrow.lanes.map((lane) => lane.x), [102, 242, 278]);
    const three = Seq.layout(Seq.build([
      item('user', 1000, 'a'),
      item('subagent_stop', 2000, 'X'),
      item('subagent_stop', 3000, 'Y'),
      item('subagent_stop', 4000, 'Z'),
    ]), { width: 320 });
    assert.equal(three.width, 8 + 58 + 56 + 120 + 3 * 72 + 8);
    assert.deepEqual(three.lanes.map((lane) => lane.x), [102, 242, 278, 350, 422]);
    assert.equal(three.lanes.length, 5);
    // 오늘이 아닌 행이 있으면 시각 열이 날짜만큼 넓어집니다(그리는 쪽이 고릅니다). 세로줄의
    // 최소 너비를 지키려고 그림도 함께 넓어집니다.
    assert.equal(Seq.timeWidth, 58);
    assert.equal(Seq.dateWidth, 92);
    const dated = Seq.layout(model, { width: 320, timeWidth: Seq.dateWidth });
    assert.equal(dated.width, 8 + 92 + 56 + 120 + 72 + 8);
    assert.deepEqual(dated.lanes.map((lane) => lane.x), [136, 276, 312]);

    // 긴 글은 화살표 길이에 맞춰 자르고 전체는 행에 있습니다. 그림의 첫 줄(사용자 메시지)
    // 위에는 구분선이 없습니다. 서브에이전트가 없어도 세션 세로줄 오른쪽에는 메모(도구
    // 묶음·세션 시작·끝) 자리가 남아 있습니다.
    const plain = Seq.layout(Seq.build([
      item('session_start', 0, 'startup'),
      item('user', 1000, '가'.repeat(120)),
      item('tool', 2000, 'Read'),
      item('tool', 3000, 'Bash'),
    ], { title: '세션' }), { width: 320 });
    assert.deepEqual(plain.lanes.map((lane) => lane.x), [102, 242]);
    assert.deepEqual(plain.lines.map((line) => [line.kind, line.textX > 242, line.text === '']), [
      ['session_start', true, false],
      ['user', false, false],
      ['tools', true, false],
    ]);
    const fitted = plain.lines[1];
    assert.equal(fitted.text, '가'.repeat(9) + '…');
    assert.equal(fitted.row.label, '가'.repeat(120));
    assert.equal(fitted.sep, true);
    assert.equal(Seq.layout(Seq.build([item('user', 1000, 'a')], { title: 't' })).lines[0].sep, false);
  });

  await env.check('SeqModel.toMermaid: 참가자는 U·S·A1…이고 사용자 메시지·응답은 ->>, 서브에이전트 끝은 -->>, 도구 묶음과 세션 시작·끝은 메모입니다', () => {
    const model = Seq.build([
      item('session_start', 0, 'startup'),
      item('user', 1000, '빌드해 줘'),
      item('tool', 2000, 'Read'),
      item('tool', 3000, 'Bash'),
      item('assistant', 134000),
      item('subagent_stop', 140000, 'Explore'),
      item('notice', 150000, '권한이 필요합니다'),
      item('session_end', 160000, 'exit'),
    ], { title: '입력 대기 세션' });
    assert.equal(Seq.toMermaid(model), [
      'sequenceDiagram',
      'participant U as 사용자',
      'participant S as 입력 대기 세션',
      'participant A1 as Explore',
      'Note over S: 세션 시작 · startup',
      'U->>S: 빌드해 줘',
      'Note right of S: 도구 2회 · Read, Bash',
      'S->>U: 응답 · 2분 13초',
      'A1-->>S: 끝',
      'S->>U: 알림 · 권한이 필요합니다',
      'Note over S: 세션 끝 · exit',
      '',
    ].join('\n'));
    // 보이는 행만 담깁니다(접힌 주고받기는 빠집니다).
    const many = [];
    for (let index = 0; index < 51; index += 1) many.push(item('user', 1000 + index * 1000, 'p' + index));
    const kept = Seq.toMermaid(Seq.build(many, { title: 't' })).split('\n');
    assert.equal(kept.length, 1 + 2 + 50 + 1);
    assert.ok(kept.includes('U->>S: p50'));
    assert.ok(kept.includes('U->>S: p1'));
    assert.ok(!kept.includes('U->>S: p0'));
    // 글을 모은 세션은 참가자가 사용자와 세션뿐입니다.
    assert.deepEqual(Seq.toMermaid(Seq.build([], { title: 't' })).split('\n').slice(0, 3),
      ['sequenceDiagram', 'participant U as 사용자', 'participant S as t']);
    assert.equal(Seq.toMermaid(Seq.build([], {})).split('\n')[2], 'participant S as 세션');
  });

  await env.check('SeqModel.toMermaid: 이름과 글에 mermaid 문법 글자·줄바꿈·end·%%가 있어도 문장 하나가 한 줄이고 금친 글자가 남지 않습니다', () => {
    // 세미콜론·#·줄바꿈(CR LF와 유니코드 줄 구분자)·콜론·꺾쇠·중괄호·따옴표·역따옴표와,
    // 문장이 될 수 있는 글(`-->>X: end`, `%% Note over S:`)입니다.
    const LF = String.fromCharCode(10);
    const CRLF = String.fromCharCode(13, 10);
    const separator = String.fromCharCode(0x2028);
    const hostile = 'a;b#c' + LF + 'd:<e>f{g}"h`i -->>X: end %% Note over S: z' + CRLF +
      separator + 'w';
    const title = 't;#:<>"{}end %%';
    const model = Seq.build([
      // 여러 줄 글입니다(글은 첫 줄만 쓰고 나머지는 설명에 있습니다).
      item('user', 1000, hostile),
      // 한 줄 안에 문장이 될 수 있는 글이 있는 것입니다.
      item('user', 1050, 'd:<e>f{g}"h`i -->>X: end %% Note over S: z w'),
      item('assistant', 2000),
      item('user', 3000, 'x'.repeat(300)),
      item('user', 3100, '%% comment'),
      item('user', 3200, 'end'),
      // 도구 이름은 그대로 글로 가므로 줄바꿈(CR LF·U+2028) 처리를 봅니다.
      item('tool', 3300, 'B;ash#' + CRLF + separator + 'x'),
      item('tool', 3400, 'R<d>'),
      item('subagent_stop', 3500, 'E;nd %%'),
      item('notice', 3600, 'end'),
      item('session_end', 3700, 'e;nd'),
    ], { title });
    const text = Seq.toMermaid(model);
    assert.ok(text.endsWith('\n'), '끝에 줄바꿈이 있습니다');
    const lines = text.split('\n');
    assert.equal(lines.pop(), '');
    // 한 문장이 한 줄입니다(머리글 + 참가자 + 행).
    assert.equal(lines.length, 1 + 3 + model.rows.length);
    assert.equal(lines[0], 'sequenceDiagram');
    assert.equal(lines[1], 'participant U as 사용자');
    // 반각 표시는 모양이 같은 전각으로, 역따옴표는 빠집니다.
    assert.equal(lines[2], 'participant S as t；＃：＜＞＂｛｝end %%');
    assert.equal(lines[3], 'participant A1 as E；nd %%');
    // 문장의 머리는 늘 정해진 꼴이라 사용자 글이 문장이 되지 않습니다.
    const message = /^(U|S|A\d+)(-->>|->>)(U|S|A\d+): (.*)$/;
    const memo = /^Note (right of|over) S: (.*)$/;
    const alias = /^participant (U|S|A\d+) as (.*)$/;
    const unsafe = /[";#{}`<>]/;
    for (const line of lines.slice(1)) {
      assert.ok(!/^end$/.test(line), `줄 전체가 end가 아닙니다: ${line}`);
      assert.ok(!line.startsWith('%%'), '주석으로 시작하지 않습니다');
      // 줄 안에 줄바꿈(CR·LF·유니코드 줄 구분자 U+2028·U+2029)이 없습니다.
      assert.ok(![13, 10, 0x2028, 0x2029].some((code) => line.includes(String.fromCharCode(code))),
        '줄 안에 줄바꿈이 없습니다');
      // 아이디(U·S·A1…)와 화살표만 정해진 꼴이고 그 뒤의 글이 사용자·모델이 쓴 글입니다.
      const found = message.exec(line) || memo.exec(line) || alias.exec(line);
      assert.ok(found, `아는 문장입니다: ${JSON.stringify(line)}`);
      // 메시지는 `아이디·화살표·아이디·글`, 메모와 참가자는 `… as 글`의 글입니다.
      const body = found.length === 5 ? found[4] : found[2];
      assert.ok(!unsafe.test(body), `금친 글자가 없습니다: ${body}`);
    }
    assert.ok(!lines.slice(1).some((line) => /[<>]/.test(line.replace(/-->>|->>/g, ''))), '화살표 밖에 꺾쇠가 없습니다');
    assert.ok(lines.includes('U->>S: a；b＃c'), '여러 줄 글은 첫 줄만');
    // `-->>X:`도 전각 꺾쇠·콜론이 되어 문장이 되지 못합니다.
    assert.ok(lines.includes('U->>S: d：＜e＞f｛g｝＂hi --＞＞X： end %% Note over S： z w'), '문장이 될 수 있는 글');
    assert.ok(lines.includes('U->>S: %% comment'));
    assert.ok(lines.includes('U->>S: end'));
    assert.ok(lines.includes('S->>U: 알림 · end'));
    assert.ok(lines.includes('Note over S: 세션 끝 · e；nd'));
    assert.ok(lines.includes('A1-->>S: 끝'));
    assert.ok(lines.includes('Note right of S: 도구 2회 · B；ash＃ x, R＜d＞'));
    // 서브에이전트 끝만 `-->>`이고 나머지 메시지는 `->>`입니다.
    assert.deepEqual(lines.filter((line) => line.includes('-->')), ['A1-->>S: 끝']);
    assert.equal(lines.filter((line) => line.startsWith('U->>S:') || line.startsWith('S->>U:')).length,
      model.rows.filter((row) => ['user', 'assistant', 'notice'].includes(row.kind)).length);
    // 긴 글은 80글자에서 자릅니다(말줄임표 포함).
    const long = message.exec(lines.find((line) => line.startsWith('U->>S: x')))[4];
    assert.equal(Array.from(long).length, 80);
    assert.ok(long.endsWith('…'));
    assert.equal(Seq.toMermaid(Seq.build([{ at: iso(T0), seq: 1, session_id: 's-1', kind: 'user' }], { title: 't' }))
      .split('\n')[3], 'U->>S: (프롬프트 없음)');
  });
}

// ---- 라이브 흐름 (M7 2단계): 화면 ----

// 흐름 보기가 보낸 `/api/v1/activity` 요청입니다. 세션 상세의 대화 흐름(M7 4단계)도 같은
// 끝점을 세션으로 걸러 읽므로(`session=`) 그것은 세지 않습니다(seqCalls).
const flowCalls = (api) => api.calls
  .filter((call) => call.url.startsWith('/api/v1/activity') && !call.url.includes('session='))
  .map((call) => call.url);

// 흐름 요청 주소의 질의를 (시작·끝·길이(밀리초), 기기, 프로젝트)로 옮깁니다.
function flowSpan(url) {
  const params = new URLSearchParams(url.split('?')[1] || '');
  const from = Date.parse(params.get('from'));
  const to = Date.parse(params.get('to'));
  return { from, to, span: to - from, host: params.get('host') || '', project: params.get('project') || '' };
}

// 흐름 그림의 뿌리(`<svg>`)입니다. 아직 그리지 않았으면 `null`입니다.
function flowRoot(page) {
  return page.document.getElementById('flow-scroll').childNodes
    .find((node) => node.nodeType === 1) || null;
}

// 자손 가운데 `pick`가 참인 요소들입니다(차례대로).
function flowAll(node, pick) {
  const out = [];
  const visit = (at) => {
    for (const child of at.childNodes) {
      if (child.nodeType !== 1) continue;
      if (pick(child)) out.push(child);
      visit(child);
    }
  };
  visit(node);
  return out;
}

// 흐름 그림의 SVG 요소는 클래스를 속성으로만 둡니다(가짜 DOM은 `class` 속성과
// `className`을 따로 두므로 선택자 대신 속성으로 찾습니다).
const hasFlowClass = (node, name) => String(node.getAttribute('class') || '').split(/\s+/).includes(name);
const flowByClass = (node, name) => flowAll(node, (child) => hasFlowClass(child, name));
const flowLanes = (page) => flowByClass(flowRoot(page), 'flow-lane');
const flowLane = (page, id) => flowLanes(page).find((lane) => lane.dataset.session === id) || null;
const flowMarks = (lane) => flowAll(lane, (child) => child.hasAttribute('data-kind'));
const flowBands = (lane) => flowByClass(lane, 'cf-band').map((rect) => rect.getAttribute('class'));
const flowTips = (node) => node.childNodes.filter((child) => child.tagName === 'title');

// 표식 설명에 적히는 시각입니다. 페이지의 `formatClock`과 같은 규칙입니다(브라우저
// 시간대의 `HH:MM:SS`, 오늘이 아니면 `MM-DD`를 앞에).
function flowClockOf(today) {
  return (ms) => {
    const date = new Date(ms);
    const pad = (n) => String(n).padStart(2, '0');
    const time = pad(date.getHours()) + ':' + pad(date.getMinutes()) + ':' + pad(date.getSeconds());
    if (date.toDateString() === new Date(today).toDateString()) return time;
    return pad(date.getMonth() + 1) + '-' + pad(date.getDate()) + ' ' + time;
  };
}

// 화면에 적힌 시각(`HH:MM:SS` 또는 `MM-DD HH:MM:SS`, 브라우저 시간대)을 `near`에 가장
// 가까운 밀리초로 되돌립니다(flowClockOf의 거꾸로). 날짜가 없는 것은 `near`의 날짜
// 전후 하나씩을 두고 가장 가까운 것을 고릅니다(자정을 넘난 때).
function clockMs(text, near) {
  const parts = /^(\d\d-\d\d )?(\d\d):(\d\d):(\d\d)$/.exec(String(text));
  assert.ok(parts, `a clock text: ${text}`);
  const base = new Date(near);
  const time = [Number(parts[2]), Number(parts[3]), Number(parts[4])];
  const candidates = [];
  // 날짜가 있으면 해를 하나씩 앞뒤로, 없으면 날짜를 하루씩 앞뒤로 둡니다(자정·연도를
  // 넘나는 때). 그중 `near`에 가장 가까운 것입니다.
  for (let step = -1; step <= 1; step += 1) {
    const day = new Date(base.getFullYear() + (parts[1] ? step : 0), base.getMonth(), base.getDate() + step);
    const date = parts[1]
      ? [day.getFullYear(), Number(parts[1].slice(0, 2)) - 1, Number(parts[1].slice(3, 5))]
      : [day.getFullYear(), day.getMonth(), day.getDate()];
    candidates.push(new Date(...date, ...time).getTime());
  }
  return candidates.reduce((best, ms) => (Math.abs(ms - near) < Math.abs(best - near) ? ms : best));
}

// 흐름 보기 시험용 활동 데이터입니다. 시각은 `api.now`부터 셉니다. `seed`의 목록과 같은
// 세션입니다(s-mac-c는 `mac-c`, 나머지는 `mac-b`).
function seedFlow(api) {
  const { server, now, iso, activityItem, activitySession } = api;
  server.activity.sessions = [
    activitySession('s-wait', {
      title: '입력 대기 세션', project: '~/working/apps/project-a',
      state: 'working', state_since: iso(now - 9 * MINUTE), started_at: iso(now - HOUR),
    }),
    activitySession('s-mac-c', {
      host: 'mac-c', title: '미니 세션', project: '~/working/tools/ccwatch',
      state: 'working', state_since: iso(now - 8 * MINUTE), started_at: iso(now - 2 * HOUR),
    }),
    // 창 안에서 끝난 세션입니다. 응답의 상태는 창이 시작할 때(작업 중)의 것이고
    // 끝난 시각은 `ended_at`에 있습니다.
    activitySession('s-ended', {
      title: '끝난 세션', state: 'working', state_since: iso(now - 4 * HOUR),
      started_at: iso(now - 3 * HOUR), ended_at: iso(now - MINUTE),
    }),
  ];
  server.activity.items = [
    activityItem('s-wait', 'user', now - 5 * MINUTE, { value: '빌드해 줘', seq: 1 }),
    activityItem('s-wait', 'tool', now - 3 * MINUTE, { value: 'Read', seq: 2 }),
    activityItem('s-wait', 'tool', now - 3 * MINUTE + SECOND, { value: 'Bash', seq: 3 }),
    activityItem('s-wait', 'assistant', now - 150 * SECOND, { seq: 4 }),
    activityItem('s-wait', 'notice', now - MINUTE, { value: '권한이 필요합니다', seq: 5 }),
    activityItem('s-wait', 'subagent_stop', now - 40 * SECOND, { value: 'Explore', seq: 6 }),
    activityItem('s-mac-c', 'user', now - 4 * MINUTE, { host: 'mac-c', value: '미니 프롬프트', seq: 1 }),
    activityItem('s-mac-c', 'error', now - 2 * MINUTE, { host: 'mac-c', value: 'api_error', seq: 2 }),
    activityItem('s-ended', 'session_end', now - MINUTE, { value: 'exit', seq: 1 }),
  ];
}

async function flowScenario(env) {
  const api = env.makeApi();
  seed(api);
  seedFlow(api);
  const page = await openPage(env, api, '#/flow');
  const element = (id) => page.document.getElementById(id);
  const change = (node, value) => {
    node.value = value;
    node.dispatch('change');
  };
  const QUICK = ['flow-win-2m', 'flow-win-10m', 'flow-win-30m'];
  const clock = flowClockOf(api.now);
  // 320px 그림에서 제목 열은 140px라 트랙은 x=158부터 "지금" 선(304)까지 146px입니다.
  const NOW_X = 304;
  const LEFT_X = 158;

  await env.check('#/flow 는 목록 대신 흐름을 열고 지금부터 10분의 활동 데이터를 읽어 SVG로 그립니다', () => {
    assert.equal(element('flow-view').hidden, false);
    for (const id of ['list-view', 'detail-view', 'map-view', 'tl-view']) {
      assert.equal(element(id).hidden, true, id);
    }
    assert.equal(element('back').hidden, true);
    assert.equal(element('view-flow').getAttribute('aria-current'), 'page');
    for (const id of ['view-list', 'view-map', 'view-timeline']) {
      assert.equal(element(id).getAttribute('aria-current'), null, id);
    }
    // 창 폭은 주소에 남고 요청은 그대로 따릅니다(처음 한 번과 다시 접속한 뒤의 다시
    // 채우기가 있으므로 첫 요청을 봅니다).
    const spans = flowCalls(api).map(flowSpan);
    assert.ok(spans.length >= 1, 'the activity endpoint is read');
    assert.equal(spans[0].span, 10 * MINUTE);
    assert.ok(Math.abs(spans[0].to - Date.now()) < 5000, 'to is now');
    assert.deepEqual([spans[0].host, spans[0].project], ['', '']);
    assert.ok(spans.every((span) => span.span === 10 * MINUTE));
    assert.equal(page.location.hash, '#/flow?win=10m');
    assert.deepEqual(QUICK.map((id) => element(id).getAttribute('aria-pressed')),
      ['false', 'true', 'false']);
    assert.equal(element('flow-pause').textContent, '일시정지');
    assert.equal(element('flow-pause').getAttribute('aria-pressed'), 'false');
    assert.equal(element('flow-note').textContent, '지금 기준입니다. 활동이 생기면 저절로 바뀝니다.');
    const root = flowRoot(page);
    assert.ok(root, 'a picture is in the document');
    assert.equal(root.nodeName, 'svg');
    assert.equal(root.getAttribute('class'), 'ccwflow');
    assert.ok(root.ownerDocument === page.document, 'made in this document');
    // 하네스에는 용기 너비를 재는 수단이 없어 최소 너비로 그립니다.
    assert.equal(root.getAttribute('width'), '320');
    // 축: 왼쪽 끝이 10분 전이고 오른쪽 끝이 "지금"입니다.
    assert.equal(flowByClass(root, 'cf-since')[0].textContent, '10분 전');
    assert.equal(flowByClass(root, 'cf-now-label')[0].textContent, '지금');
    const nowLine = flowByClass(root, 'cf-now')[0];
    assert.equal(nowLine.getAttribute('x1'), nowLine.getAttribute('x2'));
    assert.equal(nowLine.getAttribute('x1'), '304');
    // 줄 순서는 기기 → 시작 시각입니다. 기기가 바뀌는 곳에 구분선이 있습니다.
    assert.deepEqual(flowLanes(page).map((lane) => lane.dataset.session), ['s-ended', 's-wait', 's-mac-c']);
    assert.deepEqual(flowByClass(root, 'cf-sep').map((line) => line.getAttribute('y1')), ['114']);
    assert.equal(flowByClass(root, 'cf-more')[0].textContent, '');
    assert.equal(flowByClass(root, 'cf-empty')[0].textContent, '');
  });

  await env.check('줄 이름은 기기 · 제목(아래에 기기)이고 누르면 세부 화면으로 가며, 설명에는 제목 전체와 기기 · 프로젝트 · id8이 있습니다', () => {
    const wait = flowLane(page, 's-wait');
    assert.ok(wait, 'the session has a lane');
    const link = flowByClass(wait, 'cf-link')[0];
    assert.equal(link.getAttribute('href'), '#/s/s-wait');
    // 제목 열은 140px라 320px 그림에서는 `기기 · 제목`이 잘립니다. 전체는 설명에 있습니다.
    assert.equal(flowByClass(wait, 'cf-label')[0].textContent, 'mac-b · 입력 대…');
    assert.equal(flowByClass(wait, 'cf-host')[0].textContent, 'mac-b');
    const tips = flowTips(link);
    assert.equal(tips.length, 1, 'the lane link keeps its tooltip');
    assert.equal(tips[0].textContent,
      '입력 대기 세션\nmac-b · ~/working/apps/project-a · s-wait');
    assert.equal(flowByClass(flowLane(page, 's-mac-c'), 'cf-label')[0].textContent, 'mac-c · 미니 세션');
    // 세로 자리는 줄 순서대로입니다(축 22px + 46px씩).
    assert.deepEqual(flowLanes(page).map((lane) => lane.getAttribute('style')), [
      'transform:translateY(22px)', 'transform:translateY(68px)', 'transform:translateY(114px)',
    ]);
    // 트랙의 가장자리로 나가는 표식은 잘립니다(클립은 트랙의 왼쪽부터입니다).
    const clip = flowByClass(flowRoot(page), 'cf-clip-rect')[0];
      assert.equal(clip.getAttribute('x'), String(LEFT_X - 1));
      assert.equal(flowByClass(wait, 'cf-track')[0].getAttribute('clip-path'), 'url(#flow-clip)');
    });

  await env.check('표식은 종류마다 모양이 다르고 설명에는 시각(브라우저 시간대)·종류·글이 있습니다. 1px 안의 도구 눈금은 하나입니다', () => {
    const wait = flowLane(page, 's-wait');
    // 층 차례대로입니다: 눈금(띠 안) → 승인 요청 → 나머지 표식.
    const marks = flowMarks(wait);
    assert.deepEqual(marks.map((mark) => mark.dataset.kind), ['tool', 'user', 'assistant', 'notice']);
    assert.deepEqual(marks.map((mark) => flowTips(mark)[0].textContent), [
      `도구 2회 · ${clock(api.now - 3 * MINUTE)}–${clock(api.now - 3 * MINUTE + SECOND)}\nRead, Bash`,
      `사용자 메시지 · ${clock(api.now - 5 * MINUTE)}\n빌드해 줘`,
      `Claude 응답 완료 · ${clock(api.now - 150 * SECOND)}`,
      `알림 · ${clock(api.now - MINUTE)}\n권한이 필요합니다`,
    ]);
    assert.ok(marks.every((mark) => flowTips(mark).length === 1), 'one tooltip per marker');
    const shapes = flowAll(wait, (child) => hasFlowClass(child, 'cf-shape') || hasFlowClass(child, 'cf-line'));
    assert.deepEqual(shapes.map((shape) => [shape.tagName, shape.getAttribute('class')]), [
      ['line', 'cf-line'],
      ['polygon', 'cf-shape cf-user'],
      ['circle', 'cf-shape cf-assistant'],
      ['polygon', 'cf-shape cf-notice'],
    ]);
    // 오래된 것이 왼쪽입니다(층 차례가 아니라 시각 차례: 사용자 5분 전 → 눈금 3분 전
    // → 응답 완료 2.5분 전 → 알림 1분 전). ▼의 첫 점은 왼쪽 위 모서리(가운데 − 4)이고
    // 꼭짓점(끝 점)은 띠 바로 위(10)를 가리킵니다.
    const user = Number(shapes[1].getAttribute('points').split(',')[0]) + 4;
    const tick = Number(shapes[0].getAttribute('x1'));
    const answer = Number(shapes[2].getAttribute('cx'));
    const notice = Number(shapes[3].getAttribute('points').split(',')[0]);
    assert.ok(user < tick && tick < answer && answer < notice,
      `오래된 것이 왼쪽: ${[user, tick, answer, notice].join(' < ')}`);
    const triangle = shapes[1].getAttribute('points').split(' ').map((point) => point.split(',').map(Number));
    assert.equal(triangle[2][1], 10, '▼의 꼭짓점은 띠 바로 위입니다');
    assert.equal(triangle[0][1], 5, '밑변은 꼭짓점에서 5px 위입니다(띠를 가리킵니다)');
    // 알림(1분 전)은 146px 트랙에서 지금에서 약 14.6px 왼쪽입니다.
    assert.ok(Math.abs(notice - (NOW_X - 14.6)) < 1, `${notice}`);
    // 눈금은 띠 안의 가는 세로선이고 픽셀 가운데에 놓입니다.
    assert.equal(shapes[0].getAttribute('x1'), shapes[0].getAttribute('x2'));
    assert.match(shapes[0].getAttribute('x1'), /\.5$/);
    assert.deepEqual([shapes[0].getAttribute('y1'), shapes[0].getAttribute('y2')], ['13.5', '19.5']);
    // 모양 주변의 빈 곳이 설명을 보여 주는 자리입니다.
    assert.ok(marks.every((mark) => flowByClass(mark, 'cf-hit').length === 1));
    // 오류는 ✕이고 글을 실립니다.
    const error = flowMarks(flowLane(page, 's-mac-c')).find((mark) => mark.dataset.kind === 'error');
    assert.equal(flowByClass(error, 'cf-shape')[0].tagName, 'path');
    assert.equal(flowTips(error)[0].textContent, `오류 · ${clock(api.now - 2 * MINUTE)}\napi_error`);
  });

  await env.check('상태 띠는 창이 시작할 때의 상태에서 지금 상태(목록의 행)로 이어지고, 끝난 세션은 끝난 시각부터 회색입니다', () => {
    // 응답의 세션 행은 9분 전부터 작업 중이고, 목록의 행은 1분 전부터 입력 대기입니다.
    const wait = flowLane(page, 's-wait');
    assert.deepEqual(flowBands(wait), ['cf-band s-working', 'cf-band s-waiting_input']);
    const [working, waiting] = flowByClass(wait, 'cf-band');
    assert.ok(Number(working.getAttribute('x')) > LEFT_X, '9분 전부터라 창의 시작보다 오른쪽입니다');
    assert.ok(Math.abs(Number(working.getAttribute('x')) + Number(working.getAttribute('width'))
      - Number(waiting.getAttribute('x'))) < 0.11, '구간이 이어집니다');
    assert.ok(Math.abs(Number(waiting.getAttribute('x')) + Number(waiting.getAttribute('width')) - NOW_X) < 0.11);
    assert.deepEqual([working.getAttribute('y'), working.getAttribute('height')], ['11', '11']);
    assert.ok(Number(working.getAttribute('width')) > Number(waiting.getAttribute('width')),
      '작업 중(8분)이 입력 대기(1분)보다 깁니다');
    // 끝난 세션: 창의 시작부터 끝난 시각(1분 전)까지는 응답의 상태, 그 뒤는 회색입니다.
    const ended = flowLane(page, 's-ended');
    assert.deepEqual(flowBands(ended), ['cf-band s-working', 'cf-band s-ended']);
    assert.equal(flowByClass(ended, 'cf-band')[0].getAttribute('x'), String(LEFT_X));
    assert.ok(hasFlowClass(ended, 'is-ended'));
    assert.ok(!hasFlowClass(wait, 'is-ended'));
    assert.deepEqual(flowMarks(ended), [], '세션 끝은 표식이 아니라 띠가 보입니다');
  });

  await env.check('끝 시각만 알고 있는 서브에이전트는 끝 시각에서 끝나는 짧은 갈래입니다', () => {
    const branches = flowByClass(flowLane(page, 's-wait'), 'cf-branch');
    assert.equal(branches.length, 1);
    assert.ok(!hasFlowClass(branches[0], 'is-open'));
    assert.equal(flowTips(branches[0])[0].textContent,
      `서브에이전트 끝 · ${clock(api.now - 40 * SECOND)} (시작 기록 없음)\nExplore`);
    const points = flowByClass(branches[0], 'cf-fork')[0].getAttribute('points').split(' ')
      .map((point) => point.split(',').map(Number));
    assert.equal(points.length, 3);
    const [[x1, y1], [bendX, bendY], [x2, y2]] = points;
    assert.deepEqual([y1, bendY, y2], [22, 33, 33], '띠 아래에서 갈라져 첫 층으로 내려갑니다');
    assert.ok(Math.abs((x2 - x1) - 6) < 0.11, `길이 ${x2 - x1}`);
    assert.ok(x1 < bendX && bendX < x2);
    assert.equal(flowByClass(branches[0], 'cf-tip').length, 1, '끝에 점이 있습니다');
  });

  await env.check('창 폭 단추(2분·10분·30분)는 주소·요청·그림을 따라갑니다', async () => {
    const since = () => flowByClass(flowRoot(page), 'cf-since')[0].textContent;
    let count = flowCalls(api).length;
    element('flow-win-30m').click();
    await settle();
    let asked = flowCalls(api)[count];
    assert.ok(asked, '30분을 다시 읽습니다');
    assert.equal(flowSpan(asked).span, 30 * MINUTE);
    assert.equal(page.location.hash, '#/flow?win=30m');
    assert.deepEqual(QUICK.map((id) => element(id).getAttribute('aria-pressed')), ['false', 'false', 'true']);
    assert.equal(since(), '30분 전');
    assert.equal(flowMarks(flowLane(page, 's-wait')).length, 4, '같은 항목이 넓은 창에도 있습니다');
    // 방문 기록의 새 항목이 아니라 같은 항목을 고칩니다.
    assert.equal(page.historyCalls.at(-1), '#/flow?win=30m');
    element('flow-win-2m').click();
    await settle();
    asked = flowCalls(api).at(-1);
    assert.equal(flowSpan(asked).span, 2 * MINUTE);
    assert.equal(page.location.hash, '#/flow?win=2m');
    assert.equal(since(), '2분 전');
    assert.deepEqual(QUICK.map((id) => element(id).getAttribute('aria-pressed')), ['true', 'false', 'false']);
    // 2분 창에는 1분 전의 알림과 40초 전의 갈래만 남습니다.
    assert.deepEqual(flowMarks(flowLane(page, 's-wait')).map((mark) => mark.dataset.kind), ['notice']);
    assert.equal(flowByClass(flowLane(page, 's-wait'), 'cf-branch').length, 1);
    assert.ok(flowLane(page, 's-ended'), '끝난 지 1분: 아직 창 안입니다');
    // 켜진 단추를 다시 눌러도 다시 읽지 않습니다.
    const seen = flowCalls(api).length;
    element('flow-win-2m').click();
    await settle();
    assert.equal(flowCalls(api).length, seen);
    element('flow-win-10m').click();
    await settle();
    assert.equal(flowSpan(flowCalls(api).at(-1)).span, 10 * MINUTE);
  });

  await env.check('기기·프로젝트는 목록 화면의 필터 값을 이어 쓰고 선택지도 같습니다. 바꾸면 주소·요청·그림·"목록" 탭이 따라갑니다', async () => {
    const options = (node) => node.options.map((option) => option.value);
    assert.deepEqual(options(element('flow-host')), ['', 'mac-b', 'mac-c']);
    assert.deepEqual(options(element('flow-project')), options(element('project-filter')));
    assert.equal(element('flow-host').value, '');
    let count = flowCalls(api).length;
    change(element('flow-host'), 'mac-c');
    await settle();
    const asked = flowCalls(api)[count];
    assert.ok(asked, 'fetched for the new host');
    assert.deepEqual([flowSpan(asked).host, flowSpan(asked).project], ['mac-c', '']);
    assert.equal(page.location.hash, '#/flow?win=10m&host=mac-c');
    assert.deepEqual(flowLanes(page).map((lane) => lane.dataset.session), ['s-mac-c']);
    assert.equal(element('view-list').href, '#/?host=mac-c');
    assert.equal(element('flow-host').value, 'mac-c');
    const project = '~/working/tools/ccwatch';
    const query = new URLSearchParams({ host: 'mac-c', project }).toString();
    change(element('flow-project'), project);
    await settle();
    const latest = flowSpan(flowCalls(api).at(-1));
    assert.deepEqual([latest.host, latest.project], ['mac-c', project]);
    assert.equal(page.location.hash, '#/flow?win=10m&' + query);
    assert.deepEqual(flowLanes(page).map((lane) => lane.dataset.session), ['s-mac-c']);
    assert.equal(element('flow-project').value, project);
    // 돌아가면 목록에 같은 필터가 걸려 있습니다.
    page.location.hash = element('view-list').href;
    await settle();
    assert.equal(element('flow-view').hidden, true);
    assert.equal(element('list-view').hidden, false);
    assert.equal(element('host-filter').value, 'mac-c');
    assert.equal(element('project-filter').value, project);
    assert.equal(element('view-list').getAttribute('aria-current'), 'page');
    assert.equal(element('view-flow').getAttribute('aria-current'), null);
    // 필터가 걸린 목록에서 흐름을 열면 같은 기기·프로젝트로 요청합니다.
    page.location.hash = '#/flow';
    await settle();
    assert.equal(element('flow-view').hidden, false);
    assert.deepEqual(flowLanes(page).map((lane) => lane.dataset.session), ['s-mac-c']);
    assert.equal(page.location.hash, '#/flow?win=10m&' + query);
    assert.equal(element('flow-project').value, project);
    // 흐름의 걸러냄 상자를 "전체"로 돌리면 모든 줄이 돌아옵니다.
    change(element('flow-host'), '');
    change(element('flow-project'), '');
    await settle(120);
    assert.equal(page.location.hash, '#/flow?win=10m');
    assert.deepEqual(flowLanes(page).map((lane) => lane.dataset.session), ['s-ended', 's-wait', 's-mac-c']);
  });

  await env.check('실시간 activity·session은 받는 즉시 그림에 들어가고 다시 읽지 않습니다. 기존 노드는 그대로 남습니다', async () => {
    const live = await openPage(env, api, '#/flow');
    const at = (id) => live.document.getElementById(id);
    await settle(150);
    const lane = () => flowLane(live, 's-wait');
    const user = flowMarks(lane()).find((mark) => mark.dataset.kind === 'user');
    const laneNode = flowLanes(live)[1];
    // 주기적으로 다시 그려도 줄·표식의 노드는 그대로입니다(자리 속성만 바뀝니다).
    await settle(250);
    assert.ok(flowLanes(live)[1] === laneNode, 'the lane keeps its node');
    assert.ok(flowMarks(lane()).includes(user), 'the marker keeps its node');
    const seen = flowCalls(api).length;
    const when = Date.now();
    live.live().emit('activity', api.activityItem('s-wait', 'approval', when, { value: 'Bash', title: '입력 대기 세션' }));
    await settle();
    assert.equal(flowCalls(api).length, seen, 'no refetch for a live item');
    const approval = flowMarks(lane()).find((mark) => mark.dataset.kind === 'approval');
    assert.ok(approval, 'the approval marker is drawn');
    assert.equal(flowTips(approval)[0].textContent, `승인 요청 · ${clock(when)}\nBash`);
    assert.equal(flowByClass(approval, 'cf-shape')[0].tagName, 'polygon');
    // 승인 요청은 알림과 겹쳐도 보이도록 다른 표식 뒤의 층에 있습니다.
    const track = flowByClass(lane(), 'cf-track')[0];
    assert.deepEqual(track.childNodes.map((node) => node.getAttribute('class')),
      ['cf-bands', 'cf-ticks', 'cf-approvals', 'cf-marks', 'cf-branches']);
    assert.ok(track.childNodes[2].childNodes.includes(approval));
    // 기기가 끊기면 허브는 그 기기의 살아 있는 세션 행을 "모름"으로 다시 보냅니다
    // (목록과 같은 규칙). 목록의 선택 상자도 그대로입니다.
    const macC = flowLane(live, 's-mac-c');
    assert.deepEqual(flowBands(macC), ['cf-band s-working']);
    api.server.hosts[1].status = 'offline';
    live.live().emit('host', api.server.hosts[1]);
    live.live().emit('session', Object.assign({}, api.server.sessions.get('s-mac-c'), { display_state: 'unknown' }));
    await settle();
    assert.deepEqual(flowBands(macC), ['cf-band s-working', 'cf-band s-unknown']);
    assert.deepEqual(at('flow-host').options.map((option) => option.value), ['', 'mac-b', 'mac-c']);
    // 깨어나면 허브는 기기만 다시 보냅니다. 저장된 상태로 돌아옵니다.
    api.server.hosts[1].status = 'online';
    live.live().emit('host', api.server.hosts[1]);
    await settle();
    assert.deepEqual(flowBands(macC), ['cf-band s-working'], '깨어나면 저장된 상태로 돌아옵니다');
    // 세션이 끝나면 띠가 끝난 색으로 바뀝니다.
    live.live().emit('session', api.row('s-wait', {
      display_state: 'ended', state: 'ended', state_since: api.iso(when), ended_at: api.iso(when),
    }));
    await settle();
    assert.deepEqual(flowBands(lane()), ['cf-band s-working', 'cf-band s-waiting_input', 'cf-band s-ended']);
    assert.ok(hasFlowClass(lane(), 'is-ended'));
    assert.equal(flowCalls(api).length, seen, 'still no refetch');
  });

  await env.check('새 세션은 실시간 session·activity로 줄이 생기고 등장 표시와 함께 "지금" 끝에 원이 한 번 퍼집니다', async () => {
    const live = await openPage(env, api, '#/flow');
    await settle(150);
    // 끝난 세션의 줄에는 is-ended만 있습니다. 등장 표시(is-new)는 없습니다.
    assert.deepEqual(flowLanes(live).map((lane) => lane.getAttribute('class')),
      ['flow-lane is-ended', 'flow-lane', 'flow-lane'],
      '처음 채운 줄에는 등장 효과가 없습니다');
    assert.deepEqual(flowByClass(flowRoot(live), 'flow-ring'), []);
    const when = Date.now();
    live.live().emit('session', api.row('s-new', {
      name: '새 세션', started_at: api.iso(when), state_since: api.iso(when),
    }));
    live.live().emit('activity', api.activityItem('s-new', 'session_start', when, { value: 'startup', title: '새 세션' }));
    await settle();
    assert.deepEqual(flowLanes(live).map((lane) => lane.dataset.session), ['s-ended', 's-wait', 's-mac-c', 's-new']);
    const born = flowLane(live, 's-new');
    assert.deepEqual(born.getAttribute('class').split(/\s+/), ['flow-lane', 'is-new']);
    assert.equal(flowByClass(born, 'cf-label')[0].textContent, 'mac-b · 새 세션');
    const ring = flowByClass(born, 'flow-ring');
    assert.equal(ring.length, 1);
    assert.equal(ring[0].getAttribute('cx'), '304');
    assert.deepEqual(flowBands(born), ['cf-band s-working']);
    // 오래된 세션의 행이 처음 올 때는(기기가 깨어난 때 등) 원이 퍼지지 않습니다.
    live.live().emit('session', api.row('s-idle', {
      display_state: 'idle', state: 'waiting_input', name: '오래된 세션',
    }));
    await settle();
    assert.ok(flowLane(live, 's-idle'), 'the lane appears');
    assert.deepEqual(flowByClass(flowLane(live, 's-idle'), 'flow-ring'), []);
    // 원은 잠시 뒤 사라집니다(등장 표시 클래스는 그대로 있습니다).
    await settle(1400);
    assert.deepEqual(flowByClass(flowLane(live, 's-new'), 'flow-ring'), []);
    assert.ok(hasFlowClass(flowLane(live, 's-new'), 'is-new'));
  });

  await env.check('SSE reset·다시 접속·탭이 다시 보이면 다시 읽고, 숨겨져 있는 동안에는 읽지도 그리지도 않습니다', async () => {
    // 숨겨진 동안 항목을 서버에 더하므로 다른 시험과 다른 가짜 허브를 씁니다.
    const hiddenApi = env.makeApi();
    seedFlow(hiddenApi);
    const live = await openPage(env, hiddenApi, '#/flow');
    await settle(150);
    const calls = () => flowCalls(hiddenApi).length;
    let seen = calls();
    live.live().emit('reset', { reason: 'lagged' });
    await settle();
    assert.equal(calls(), seen + 1, 'reset refills once');
    seen = calls();
    live.live().onopen();
    await settle();
    assert.equal(calls(), seen + 1, 'reconnecting refills once');
    // 숨겨집니다. 숨겨진 동안 온 항목은 모형에 들어가지만 그리지 않습니다.
    live.document.hidden = true;
    live.document.dispatchEvent('visibilitychange');
    const before = flowMarks(flowLane(live, 's-wait')).length;
    hiddenApi.server.activity.items.push(
      hiddenApi.activityItem('s-wait', 'user', Date.now(), { value: '숨겨진 동안', seq: 50 }));
    live.live().emit('activity', hiddenApi.activityItem('s-wait', 'assistant', Date.now(), { seq: 51 }));
    seen = calls();
    live.live().emit('reset', { reason: 'retained' });
    await settle(150);
    assert.equal(calls(), seen, 'nothing is fetched while hidden');
    assert.equal(flowMarks(flowLane(live, 's-wait')).length, before, 'nothing is drawn while hidden');
    // 다시 보이면 그 사이를 다시 읽습니다. 실시간으로 받은 것도 응답에 있지만 모형이
    // 같은 항목을 걸러내어 한 번만 그려집니다.
    live.document.hidden = false;
    live.document.dispatchEvent('visibilitychange');
    await settle();
    assert.equal(calls(), seen + 1, 'once when visible again');
    assert.deepEqual(flowMarks(flowLane(live, 's-wait')).map((mark) => mark.dataset.kind),
      ['tool', 'user', 'assistant', 'notice', 'user', 'assistant']);
    assert.equal(flowLanes(live).length, 3);
  });

  await env.check('읽는 동안 온 실시간 메시지는 응답 뒤에 넣어 한 번만 그려집니다', async () => {
    const slowApi = env.makeApi();
    seedFlow(slowApi);
    slowApi.server.activityDelayMs = 60;
    try {
      // 응답에 들어 있을 항목을 읽는 동안 실시간으로도 보냅니다(같은 시각·seq).
      const item = slowApi.activityItem('s-wait', 'assistant', Date.now() - 5 * SECOND, { seq: 30 });
      slowApi.server.activity.items.push(item);
      const slow = await openPage(env, slowApi, '#/');
      await settle();
      slow.location.hash = '#/flow';
      await settle(20);
      slow.live().emit('activity', item);
      await settle(150);
      const assistants = flowMarks(flowLane(slow, 's-wait'))
        .filter((mark) => mark.dataset.kind === 'assistant');
      assert.equal(assistants.length, 2, 'the seeded one and the new one, once each');
    } finally {
      slowApi.server.activityDelayMs = 0;
    }
  });

  await env.check('일시정지는 그림만 멈춥니다(데이터는 계속 받습니다). 다시 누르면 지금으로 돌아옵니다', async () => {
    const live = await openPage(env, api, '#/flow?win=2m');
    const at = (id) => live.document.getElementById(id);
    await settle(200);
    const marks = () => flowMarks(flowLane(live, 's-wait')).map((mark) => mark.dataset.kind);
    assert.deepEqual(marks(), ['notice']);
    at('flow-pause').click();
    await settle();
    assert.equal(at('flow-pause').textContent, '지금으로');
    assert.equal(at('flow-pause').getAttribute('aria-pressed'), 'true');
    assert.equal(at('flow-note').textContent, '일시정지 중입니다. 그림만 멈췄고 데이터는 계속 받습니다.');
    const shape = () => flowByClass(flowMarks(flowLane(live, 's-wait'))[0], 'cf-shape')[0];
    const frozen = shape().getAttribute('points');
    live.live().emit('activity', api.activityItem('s-wait', 'user', Date.now(), { value: '멈춘 동안', seq: 60 }));
    await settle(300);
    assert.deepEqual(marks(), ['notice'], '받은 항목은 그리지 않습니다');
    assert.equal(shape().getAttribute('points'), frozen, '자리도 멈춰 있습니다(2분 창은 0.3초에 0.4px 흐릅니다)');
    at('flow-pause').click();
    await settle();
    assert.equal(at('flow-pause').textContent, '일시정지');
    assert.equal(at('flow-pause').getAttribute('aria-pressed'), 'false');
    assert.equal(at('flow-note').textContent, '지금 기준입니다. 활동이 생기면 저절로 바뀝니다.');
    assert.deepEqual(marks(), ['notice', 'user'], '풀면 받아 둔 항목이 바로 그려집니다');
  });

  await env.check('활동 데이터를 읽지 못하면 알리고 "다시 시도"를 둡니다. 활동이 없으면 그렇게 알립니다', async () => {
    api.server.activityFail = true;
    const broken = await openPage(env, api, '#/flow');
    const at = (id) => broken.document.getElementById(id);
    const retry = () => at('flow-note').querySelector('button');
    assert.match(at('flow-note').textContent, /흐름을 불러오지 못했습니다/);
    assert.ok(at('flow-note').className.includes('is-error'));
    assert.equal(retry().textContent, '다시 시도');
    assert.deepEqual(flowLanes(broken), []);
    assert.equal(flowByClass(flowRoot(broken), 'cf-empty')[0].textContent, '', '읽기 전에는 "없습니다"가 아닙니다');
    api.server.activityFail = false;
    retry().click();
    await settle();
    assert.equal(retry(), null);
    assert.equal(at('flow-note').textContent, '지금 기준입니다. 활동이 생기면 저절로 바뀝니다.');
    assert.deepEqual(flowLanes(broken).map((lane) => lane.dataset.session), ['s-ended', 's-wait', 's-mac-c']);
    const quiet = env.makeApi();
    const empty = await openPage(env, quiet, '#/flow');
    await settle();
    assert.equal(flowByClass(flowRoot(empty), 'cf-empty')[0].textContent, '최근 10분간 활동한 세션이 없습니다.');
    quiet.server.activity.sessions = [quiet.activitySession('s', { title: '제목' })];
    quiet.server.activity.items = [quiet.activityItem('s', 'user', quiet.now - MINUTE, { value: '프롬프트' })];
    quiet.server.activity.truncated = true;
    empty.live().emit('reset', {});
    await settle();
    assert.equal(flowByClass(flowRoot(empty), 'cf-empty')[0].textContent, '');
    assert.equal(empty.document.getElementById('flow-note').textContent,
      '지금 기준입니다. 활동이 생기면 저절로 바뀝니다. 항목이 많아 최근 20,000개만 보입니다.');
  });

  await env.check('줄 이름을 누르면 세부 화면이 열리고 흐름의 갱신은 멈춥니다', async () => {
    const shown = await openPage(env, api, '#/flow');
    const at = (id) => shown.document.getElementById(id);
    await settle(150);
    const link = flowByClass(flowLane(shown, 's-wait'), 'cf-link')[0];
    shown.location.hash = link.getAttribute('href');
    await settle();
    assert.equal(at('detail-view').hidden, false);
    assert.equal(at('flow-view').hidden, true);
    assert.equal(at('view-list').getAttribute('aria-current'), 'page');
    assert.equal(at('view-flow').getAttribute('aria-current'), null);
    const seen = flowCalls(api).length;
    shown.live().emit('reset', {});
    shown.live().emit('activity', api.activityItem('s-wait', 'user', Date.now(), { value: 'x' }));
    await settle(200);
    assert.equal(flowCalls(api).length, seen, 'no refill while the detail is open');
    shown.location.hash = '#/flow';
    await settle();
    assert.equal(at('flow-view').hidden, false);
    assert.equal(flowCalls(api).length, seen + 1, 'refilled when the flow is opened again');
  });

  await env.check('허브 시계가 브라우저보다 앞서 있으면(브라우저 시계가 늦음) server_time으로 보정해 다시 읽습니다', async () => {
    api.server.activitySkewMs = 90 * SECOND;
    try {
      // 이 가짜 허브로 앞선 시험들이 요청을 보냈으므로 여기서부터의 요청만 봅니다.
      const count = flowCalls(api).length;
      await openPage(env, api, '#/flow');
      const spans = flowCalls(api).slice(count).map(flowSpan);
      assert.ok(spans.length >= 2, 'read again');
      assert.ok(Math.abs(spans[0].to - Date.now()) < 5000, 'the first request used the browser clock');
      const gap = spans[1].to - spans[0].to;
      assert.ok(gap > 85 * SECOND && gap < 95 * SECOND, `the second request follows the hub clock: ${gap}ms`);
      assert.equal(spans[1].span, 10 * MINUTE);
    } finally {
      api.server.activitySkewMs = 0;
    }
  });

  await env.check('줄은 40개까지이고 넘으면 "N개 더 — 필터를 좁히세요"를 적습니다', async () => {
    const many = env.makeApi();
    many.server.activity.sessions = Array.from({ length: 45 }, (_, index) => many.activitySession(
      'c-' + String(index).padStart(2, '0'), { host: index < 23 ? 'mac-c' : 'mac-b' },
    ));
    const capped = await openPage(env, many, '#/flow');
    assert.equal(flowLanes(capped).length, 40);
    assert.equal(flowByClass(flowRoot(capped), 'cf-more')[0].textContent, '5개 더 — 필터를 좁히세요');
    assert.equal(flowRoot(capped).getAttribute('height'), String(22 + 40 * 46 + 22 + 8));
    capped.document.getElementById('flow-host').value = 'mac-c';
    capped.document.getElementById('flow-host').dispatch('change');
    await settle();
    assert.equal(flowLanes(capped).length, 23);
    assert.equal(flowByClass(flowRoot(capped), 'cf-more')[0].textContent, '');
    assert.equal(flowRoot(capped).getAttribute('height'), String(22 + 23 * 46 + 8));
  });

  await env.check('주소의 #/flow?win=&host= 로 다시 열어도 그대로입니다. 쓸 수 없는 창 폭은 10분으로 두고 주소에 적습니다', async () => {
    const shared = await openPage(env, api, '#/flow?win=30m&host=mac-c');
    const at = (id) => shared.document.getElementById(id);
    assert.equal(shared.location.hash, '#/flow?win=30m&host=mac-c');
    assert.equal(at('flow-win-30m').getAttribute('aria-pressed'), 'true');
    assert.equal(at('flow-host').value, 'mac-c');
    assert.deepEqual(flowLanes(shared).map((lane) => lane.dataset.session), ['s-mac-c']);
    assert.deepEqual([flowSpan(flowCalls(api).at(-1)).span, flowSpan(flowCalls(api).at(-1)).host], [30 * MINUTE, 'mac-c']);
    const junk = await openPage(env, api, '#/flow?win=soon&host=mac-c');
    assert.equal(junk.location.hash, '#/flow?win=10m&host=mac-c');
    assert.equal(junk.document.getElementById('flow-win-10m').getAttribute('aria-pressed'), 'true');
    assert.equal(flowSpan(flowCalls(api).at(-1)).span, 10 * MINUTE);
  });

  await env.check('360px 화면에서 흐름의 조판과 단추가 화면 안에 들어가고 누르는 것은 44px 이상입니다 (배치 모형). 움직임 줄이기와 표식 색', () => {
    const layout = createLayout(env.html, page.document);
    for (const selector of ['.views a', '.seg button', '.btn', 'select']) {
      assert.ok(layout.hasDeclaration(selector, 'min-height', '44px', true), selector);
    }
    for (const id of ['view-flow', 'flow-title', 'flow-win-2m', 'flow-win-10m', 'flow-win-30m',
      'flow-pause', 'flow-host', 'flow-project', 'flow-note']) {
      const need = layout.forced(page.document.getElementById(id), layout.rootCtx).min;
      assert.ok(need <= layout.contentWidth, `${id} needs ${need}px`);
    }
    // 그림은 용기 너비에 맞추고 가로로 스크롤하지 않습니다(맵·타임라인의 .map-scroll이
    // 아닌 자기 용기입니다).
    assert.ok(env.html.includes('<div id="flow-scroll" class="flow-wrap"></div>'));
    assert.ok(layout.hasDeclaration('.flow-wrap svg', 'max-width', '100%', false));
    // 움직임 줄이기를 켜면 등장·퍼짐을 끄고 자리 이동만 합니다.
    const reduced = /@media \(prefers-reduced-motion: reduce\) \{([\s\S]*?)\n  \}/.exec(env.html);
    assert.ok(reduced, 'the page has a reduced-motion block');
    assert.ok(reduced[1].includes('.flow-lane { transition: none; }'));
    assert.ok(reduced[1].includes('.flow-lane.is-new, .flow-ring { animation: none; }'));
    assert.ok(env.html.includes('.flow-lane.is-new { animation: flow-appear .25s ease-out; }'));
    assert.ok(env.html.includes('animation: flow-pulse .9s ease-out both;'));
    // 표식 색은 팔레트에 정한 값입니다(밝은·어두운 테마). 승인 요청·오류는 상태 색을
    // 그대로 쓰고 띠는 상태 클래스의 색을 씁니다.
    const dark = env.html.indexOf('@media (prefers-color-scheme: dark)');
    for (const [name, light, darkValue] of [
      ['--flow-user', '#534AB7', '#AFA9EC'],
      ['--flow-assistant', '#0F6E56', '#5DCAA5'],
      ['--flow-notice', '#BA7517', '#EF9F27'],
    ]) {
      const lightAt = env.html.indexOf(`${name}: ${light};`);
      const darkAt = env.html.indexOf(`${name}: ${darkValue};`);
      assert.ok(lightAt > 0 && lightAt < dark, `${name} in the light theme`);
      assert.ok(darkAt > dark, `${name} in the dark theme`);
    }
    assert.ok(env.html.includes('.cf-approval { fill: none; stroke: var(--approval);'));
    assert.ok(env.html.includes('.cf-error { fill: none; stroke: var(--error);'));
    assert.ok(env.html.includes('.cf-band { fill: var(--c); }'));
    assert.ok(env.html.includes('.cf-line { stroke: var(--flow-on-band);'));
  });
}

// ---- 다시보기 (M7 3단계): 화면 ----

// 흐름 그림의 줄을 보이는 차례(세로 자리)대로 정리한 것입니다. 노드는 처음 그린 차례로
// 문서에 있으므로, 줄이 시간이 지나며 생기는 다시보기의 그림에서는 노드 차례와 다릅니다.
function flowOrder(page) {
  return flowLanes(page).map((lane) => ({
    y: Number(/translateY\((\d+)px\)/.exec(lane.getAttribute('style'))[1]),
    id: lane.dataset.session,
  })).sort((left, right) => left.y - right.y).map((lane) => lane.id);
}

// 흐름 그림의 모양입니다: 축 글자와 줄마다 (아이디·클래스·세로 자리), 띠 [상태 클래스,
// x, 너비], 표식 [종류, 가운데의 x, 설명](오래된 것부터), 갈래 [클래스, 꺾은선의 점]. 줄은
// 보이는 차례입니다. 자리가 조금이라도 다르면 다른 모양입니다.
function flowShape(page) {
  // 표식 모양의 가운데 x입니다. 세모는 첫 점(왼쪽 위)에서, ✕는 첫 점(왼쪽)에서 반너비만큼
  // 더합니다.
  const centerX = (mark) => {
    const figure = flowAll(mark, (child) =>
      hasFlowClass(child, 'cf-shape') || hasFlowClass(child, 'cf-line'))[0];
    const attribute = ['points', 'd', 'cx', 'x1']
      .map((name) => figure.getAttribute(name)).find((value) => value !== null);
    const first = Number(/-?[\d.]+/.exec(attribute)[0]);
    if (hasFlowClass(figure, 'cf-user')) return first + 4;
    return figure.tagName === 'path' ? first + 3 : first;
  };
  const order = flowOrder(page);
  return {
    since: flowByClass(flowRoot(page), 'cf-since')[0].textContent,
    empty: flowByClass(flowRoot(page), 'cf-empty')[0].textContent,
    lanes: flowLanes(page).map((lane) => ({
      id: lane.dataset.session,
      cls: lane.getAttribute('class'),
      y: lane.getAttribute('style'),
      label: flowByClass(lane, 'cf-label')[0].textContent,
      bands: flowByClass(lane, 'cf-band').map((rect) =>
        [rect.getAttribute('class'), rect.getAttribute('x'), rect.getAttribute('width')]),
      marks: flowMarks(lane).map((mark) =>
        [mark.dataset.kind, centerX(mark), flowTips(mark)[0].textContent])
        .sort((left, right) => left[1] - right[1]),
      forks: flowByClass(lane, 'cf-branch').map((branch) =>
        [branch.getAttribute('class'), flowByClass(branch, 'cf-fork')[0].getAttribute('points')]),
    })).sort((left, right) => order.indexOf(left.id) - order.indexOf(right.id)),
  };
}

// 다시보기의 조판입니다(다시보기에서만 보이는 것과 라이브에서만 보이는 것).
const REPLAY_ONLY = ['flow-ranges', 'flow-from-label', 'flow-to-label', 'flow-speeds',
  'flow-play', 'flow-seek-label', 'flow-live'];
const LIVE_ONLY = ['flow-pause', 'flow-replay'];
// 하네스의 320px 그림에서 트랙은 x=158부터 "지금" 선(304)까지입니다.
const REPLAY_LEFT_X = 158;
const REPLAY_NOW_X = 304;
// 10분 창에서 가상 시각의 `msAgo`밀리초 전에 있는 자리의 x입니다(0.1px까지, 페이지의
// flowNum과 같은 규칙).
const flowXof = (msAgo) => String(Math.round((REPLAY_NOW_X - (msAgo / (10 * MINUTE)) * (REPLAY_NOW_X - REPLAY_LEFT_X)) * 10) / 10);

// 다시보기 시험용 활동 데이터입니다. 범위는 `api.now`에서 70분 전부터 10분 전까지
// (1시간)이고, 이미 지나간 기간이라 실제 시간이 흘러도 그림이 저절로 바뀌지 않습니다.
// 지금 창(라이브 흐름)의 항목도 함께 있어 "지금으로"로 돌아올 때 씁니다. 범위의 시작
// (밀리초)를 돌려줍니다.
function seedReplay(api) {
  const { server, now, iso, activityItem, activitySession, row } = api;
  const from = now - 70 * MINUTE;
  const put = (id, extra) => server.sessions.set(id, row(id, extra));
  server.activity.sessions = [
    // 알파: 범위에 이미 있던 세션입니다.
    activitySession('r-alpha', {
      title: '알파 세션', state: 'working', state_since: iso(from - HOUR), started_at: iso(from - 2 * HOUR),
    }),
    // 베타(mac-c): 범위 안의 10분에 생겨 20분에 끝났습니다.
    activitySession('r-beta', {
      host: 'mac-c', title: '베타 세션', project: '~/working/tools/ccwatch',
      state: 'working', state_since: iso(from + 10 * MINUTE), started_at: iso(from + 10 * MINUTE),
      ended_at: iso(from + 20 * MINUTE),
    }),
    // 감마: 범위에 있다가 30분에 죽었습니다(응답의 상태는 범위가 시작할 때의 것입니다).
    activitySession('r-gamma', {
      title: '감마 세션', state: 'working', state_since: iso(from - HOUR),
      started_at: iso(from - 3 * HOUR), ended_at: iso(from + 30 * MINUTE),
    }),
  ];
  server.activity.items = [
    activityItem('r-alpha', 'user', from + 2 * MINUTE, { value: '진행 상황 알려줘', seq: 1 }),
    activityItem('r-alpha', 'tool', from + 5 * MINUTE, { value: 'Read', seq: 2 }),
    activityItem('r-alpha', 'assistant', from + 9 * MINUTE + 30 * SECOND, { seq: 3 }),
    activityItem('r-alpha', 'subagent_stop', from + 14 * MINUTE, { value: 'Explore', seq: 4 }),
    activityItem('r-beta', 'session_start', from + 10 * MINUTE, { host: 'mac-c', value: 'startup', seq: 1 }),
    activityItem('r-beta', 'error', from + 12 * MINUTE, { host: 'mac-c', value: 'api_error', seq: 2 }),
    activityItem('r-gamma', 'tool', from + 25 * MINUTE, { value: 'Bash', seq: 1 }),
    // 지금 창(라이브 흐름)의 항목입니다.
    activityItem('r-alpha', 'user', now - 5 * MINUTE, { value: '지금 프롬프트', seq: 5 }),
    activityItem('r-alpha', 'tool', now - 3 * MINUTE, { value: 'Bash', seq: 6 }),
  ];
  // 목록의 행(`flowAdoptList`가 라이브에서 잇는 것과 같은 규칙으로 다시보기도 잇습니다):
  // 알파는 범위 안의 50분에 입력 대기가 됐고(유휴가 되는 30분 뒤는 범위 밖), 감마는
  // 30분에 죽었습니다. 끝난 베타는 목록에 없습니다.
  put('r-alpha', {
    name: '알파 세션', display_state: 'waiting_input', state: 'waiting_input',
    state_since: iso(from + 50 * MINUTE), started_at: iso(from - 2 * HOUR),
  });
  put('r-beta', {
    host: 'mac-c', host_id: 2, project: '~/working/tools/ccwatch',
    display_state: 'ended', state: 'ended', ended_at: iso(from + 20 * MINUTE),
  });
  put('r-gamma', {
    display_state: 'dead', state: 'dead', state_since: iso(from + 30 * MINUTE),
    ended_at: iso(from + 30 * MINUTE), started_at: iso(from - 3 * HOUR),
  });
  return from;
}

// 다시보기의 주소입니다. 페이지가 적는 차례(`win`·`from`·`to`, 그 다음 `extra`)와 같습니다.
function replayHash(from, to, extra) {
  const params = new URLSearchParams(Object.assign({ win: '10m' }, extra || {}));
  const kept = new URLSearchParams();
  kept.set('win', params.get('win'));
  kept.set('from', new Date(from).toISOString());
  kept.set('to', new Date(to).toISOString());
  for (const key of ['host', 'project']) {
    if (params.has(key)) kept.set(key, params.get(key));
  }
  return '#/flow?' + kept.toString();
}

async function replayScenario(env) {
  const api = env.makeApi();
  const FROM = seedReplay(api);
  const TO = api.iso(FROM + 60 * MINUTE);
  const clock = flowClockOf(api.now);
  const hash = replayHash(FROM, Date.parse(TO));
  const page = await openPage(env, api, hash);
  const at = (id) => page.document.getElementById(id);
  const shown = (id) => at(id).hidden === false;
  const position = () => at('flow-at').textContent;
  const speeds = () => ['flow-speed-1', 'flow-speed-10', 'flow-speed-60', 'flow-speed-600']
    .map((id) => at(id).getAttribute('aria-pressed'));
  // 진행 막대를 범위의 시작에서 `offset`밀리초 뒤로 옮깁니다(멈춰 있을 때만 씁니다).
  const scrub = async (offset) => {
    at('flow-seek').value = String(offset);
    at('flow-seek').dispatch('input');
    await settle();
  };
  // 베타의 줄이 생길 때까지(가상 10분) 기다립니다. 재생 중일 때만 씁니다.
  const untilBorn = async () => {
    for (let count = 0; count < 80 && !flowLane(page, 'r-beta'); count += 1) await settle(25);
    return flowLane(page, 'r-beta');
  };

  await env.check('#/flow?from=&to= 는 다시보기를 열고 범위 전체를 한 번에 읽어 처음부터 재생합니다', () => {
    assert.equal(at('flow-view').hidden, false);
    assert.equal(at('view-flow').getAttribute('aria-current'), 'page');
    assert.equal(at('back').hidden, true);
    for (const id of REPLAY_ONLY) assert.equal(shown(id), true, `${id} is visible`);
    for (const id of LIVE_ONLY) assert.equal(shown(id), false, `${id} is hidden`);
    // 주소에는 창 폭·기간이 남고(배속과 재생 위치는 남기지 않습니다) 요청은 기간 전체에
    // 대해 한 번입니다.
    assert.equal(page.location.hash, hash);
    assert.equal(page.historyCalls.at(-1), hash);
    const calls = flowCalls(api);
    assert.equal(calls.length, 1, '범위 전체를 한 번 읽습니다');
    const span = flowSpan(calls[0]);
    assert.deepEqual([span.from, span.to, span.span, span.host, span.project],
      [FROM, Date.parse(TO), 60 * MINUTE, '', '']);
    // 시각 입력 상자에는 브라우저 시간대의 분 단위로 적혀 있습니다(타임라인과 같습니다).
    assert.equal(at('flow-from').value, localInput(FROM));
    assert.equal(at('flow-to').value, localInput(Date.parse(TO)));
    assert.deepEqual(['flow-range-1', 'flow-range-6', 'flow-range-24']
      .map((id) => at(id).getAttribute('aria-pressed')), ['false', 'false', 'false'],
      '끝이 지금이 아니라는 기간에는 켜진 빠른 선택이 없습니다');
    // 기본 배속은 60배이고 들어가자마자 재생합니다.
    assert.deepEqual(speeds(), ['false', 'false', 'true', 'false']);
    assert.equal(at('flow-play').textContent, '일시정지');
    assert.equal(at('flow-play').getAttribute('aria-pressed'), 'true');
    assert.equal(at('flow-note').textContent, '다시보기 중입니다. 실시간 활동은 그림에 넣지 않습니다.');
    assert.equal(at('flow-note').className, 'map-note');
    // 가상 시각은 목록과 같은 표기(브라우저 시간대 `HH:MM:SS`, 오늘이 아니면 `MM-DD`)로
    // 적히고 범위의 시작에서 조금 앞서 있습니다(60배라 40ms에 2.4초).
    assert.match(position(), /^(\d\d-\d\d )?\d\d:\d\d:\d\d$/);
    const shownAt = clockMs(position(), FROM);
    assert.ok(shownAt >= FROM - SECOND && shownAt < FROM + 5 * MINUTE, position());
    assert.equal(at('flow-seek').max, '3600000');
    assert.ok(Number(at('flow-seek').value) >= 0 && Number(at('flow-seek').value) < 5 * MINUTE);
    // 그림은 라이브와 같은 모양이고 오른쪽 끝이 가상 시각입니다. 범위의 시작에는 알파와
    // 감마(기기 → 시작 시각)만 있고 표식은 아직 없습니다.
    const shape = flowShape(page);
    assert.deepEqual(shape.lanes.map((lane) => [lane.id, lane.marks]), [['r-gamma', []], ['r-alpha', []]]);
    assert.deepEqual(shape.lanes[1].bands, [['cf-band s-working', '158', '146']]);
    assert.deepEqual(shape.lanes.map((lane) => lane.y),
      ['transform:translateY(22px)', 'transform:translateY(68px)']);
    assert.equal(shape.since, '10분 전');
    assert.equal(shape.empty, '');
    assert.equal(flowByClass(flowRoot(page), 'cf-now-label')[0].textContent, '지금');
    assert.equal(flowLanes(page).every((lane) => !hasFlowClass(lane, 'is-new')), true,
      '처음 채운 그림에는 등장 효과가 없습니다');
    // 60배에서는 줄의 자리 이동도 끕니다.
    assert.equal(at('flow-scroll').dataset.motion, 'off');
  });

  await env.check('일시정지·진행 막대: 가상 시각을 옮기면 그 시각까지의 그림을 그리고 멈춰 있으면 바뀌지 않습니다', async () => {
    at('flow-play').click();
    await settle();
    assert.equal(at('flow-play').textContent, '재생');
    assert.equal(at('flow-play').getAttribute('aria-pressed'), 'false');
    assert.equal(at('flow-note').textContent, '다시보기를 멈췄습니다.');
    const calls = flowCalls(api).length;
    const held = position();
    await settle(300);
    assert.equal(position(), held, '멈춰 있으면 가상 시각이 흐르지 않습니다');
    // 10분: 베타가 생깁니다(상태가 된 시각). 알파에는 2분·5분·9분 30초의 표식이 있습니다.
    await scrub(10 * MINUTE);
    assert.equal(position(), clock(FROM + 10 * MINUTE));
    assert.equal(at('flow-seek').value, String(10 * MINUTE));
    let shape = flowShape(page);
    assert.deepEqual(shape.lanes.map((lane) => lane.id), ['r-gamma', 'r-alpha', 'r-beta']);
    assert.deepEqual(shape.lanes[2].bands, [], '막 생긴 줄의 띠는 아직 길이가 없습니다');
    assert.equal(shape.lanes[1].label, 'mac-b · 알파 세션');
    assert.deepEqual(shape.lanes[1].marks.map((mark) => mark[0]), ['user', 'tool', 'assistant']);
    assert.deepEqual(shape.lanes[1].marks.map((mark) => mark[1]), [
      Number(flowXof(8 * MINUTE)), Math.round(Number(flowXof(5 * MINUTE)) - 0.5) + 0.5,
      Number(flowXof(30 * SECOND)),
    ], '눈금은 픽셀 가운데로 맞춥니다');
    assert.deepEqual(shape.lanes[1].marks.map((mark) => mark[2]), [
      `사용자 메시지 · ${clock(FROM + 2 * MINUTE)}\n진행 상황 알려줘`,
      `도구 · ${clock(FROM + 5 * MINUTE)}\nRead`,
      `Claude 응답 완료 · ${clock(FROM + 9 * MINUTE + 30 * SECOND)}`,
    ]);
    // 13분: 베타에 12분의 오류 ✕가 찍히고 띠는 10분부터입니다(1분은 14.6px).
    await scrub(13 * MINUTE);
    assert.equal(position(), clock(FROM + 13 * MINUTE));
    shape = flowShape(page);
    assert.deepEqual(shape.lanes[2].marks, [
      ['error', Number(flowXof(MINUTE)), `오류 · ${clock(FROM + 12 * MINUTE)}\napi_error`],
    ]);
    assert.deepEqual(shape.lanes[2].bands, [
      ['cf-band s-working', flowXof(3 * MINUTE), String(Math.round((304 - Number(flowXof(3 * MINUTE))) * 10) / 10)],
    ]);
    // 21분: 베타는 20분에 끝나 회색입니다.
    await scrub(21 * MINUTE);
    shape = flowShape(page);
    assert.deepEqual(shape.lanes[2].bands.map((band) => band[0]), ['cf-band s-working', 'cf-band s-ended']);
    assert.ok(hasFlowClass(flowLane(page, 'r-beta'), 'is-ended'));
    assert.equal(shape.lanes[1].forks.length, 1, '14분의 서브에이전트 끝은 아직 창 안에 있습니다');
    // 31분: 감마는 30분에 죽었습니다. 죽은 시각(목록의 행)과 끝난 시각이 같아서 라이브
    // 흐름과 같은 모양(회색)으로 보입니다. 알파는 50분까지 작업 중입니다. 20분에 끝난
    // 베타는 마지막 것이 창(10분) 밖으로 나가 사라졌습니다(라이브와 같은 규칙).
    await scrub(31 * MINUTE);
    shape = flowShape(page);
    assert.deepEqual(shape.lanes.map((lane) => lane.id), ['r-gamma', 'r-alpha']);
    assert.deepEqual(shape.lanes[0].bands.map((band) => band[0]), ['cf-band s-working', 'cf-band s-ended']);
    assert.ok(hasFlowClass(flowLane(page, 'r-gamma'), 'is-ended'));
    assert.deepEqual(shape.lanes[1].bands.map((band) => band[0]), ['cf-band s-working']);
    assert.deepEqual(shape.lanes[1].marks, [], '알파의 표식은 창 밖으로 나갔습니다');
    assert.deepEqual(shape.lanes[0].marks.map((mark) => mark[2]), [`도구 · ${clock(FROM + 25 * MINUTE)}\nBash`]);
    // 51분: 알파는 50분부터 입력 대기입니다(목록의 행).
    await scrub(51 * MINUTE);
    assert.deepEqual(flowBands(flowLane(page, 'r-alpha')), ['cf-band s-working', 'cf-band s-waiting_input']);
    // 뒤로(5분): 범위의 시작부터 다시 만들어 베타는 아직 없고 알파의 표식은 둘입니다.
    await scrub(5 * MINUTE);
    assert.equal(position(), clock(FROM + 5 * MINUTE));
    shape = flowShape(page);
    assert.deepEqual(shape.lanes.map((lane) => lane.id), ['r-gamma', 'r-alpha']);
    assert.deepEqual(shape.lanes[1].marks.map((mark) => mark[0]), ['user', 'tool']);
    assert.equal(flowCalls(api).length, calls, '진행 막대로 옮길 때는 다시 읽지 않습니다');
    // 끌기: 누르는 동안(pointerdown ~ pointerup)에는 재생 중이어도 시계가 멈춥니다.
    at('flow-play').click();
    await settle();
    assert.equal(at('flow-play').textContent, '일시정지');
    at('flow-seek').dispatch('pointerdown');
    await settle();
    assert.equal(at('flow-play').textContent, '재생', '끄는 동안에는 멈춰 있습니다');
    await scrub(20 * MINUTE);
    const dragging = position();
    await settle(250);
    assert.equal(position(), dragging);
    at('flow-seek').dispatch('pointerup');
    await settle();
    assert.equal(at('flow-play').textContent, '일시정지', '놓으면 다시 재생합니다');
    assert.equal(at('flow-note').textContent, '다시보기 중입니다. 실시간 활동은 그림에 넣지 않습니다.');
    at('flow-play').click();
    await settle();
  });

  await env.check('뒤로 끌어 다시 만든 그림은 앞으로 재생한 그림과 같습니다', async () => {
    await scrub(13 * MINUTE);
    const forward = flowShape(page);
    await scrub(31 * MINUTE);
    await scrub(13 * MINUTE);
    assert.deepEqual(flowShape(page), forward);
    // 앞으로(21분 → 27분)는 그 사이를 채우기만 합니다. 10배(등장·퍼짐을 내는 배속)에서도
    // 옮긴 직후의 그림에는 효과가 없습니다.
    at('flow-speed-10').click();
    await scrub(21 * MINUTE);
    await scrub(9 * MINUTE + 50 * SECOND);
    assert.equal(Boolean(flowLane(page, 'r-beta')), false, '베타는 아직 생기 전입니다');
    await scrub(10 * MINUTE + 30 * SECOND);
    const born = flowLane(page, 'r-beta');
    assert.ok(born, '앞으로 가면 그 사이가 채워집니다');
    assert.equal(hasFlowClass(born, 'is-new'), false, '옮긴 직후의 그림에는 등장 효과가 없습니다');
    assert.deepEqual(flowByClass(born, 'flow-ring'), []);
    at('flow-speed-60').click();
  });

  await env.check('끝에 닿으면 끝에서 멈추고, 끝에서 재생하면 처음부터입니다', async () => {
    await scrub(60 * MINUTE);
    assert.equal(position(), clock(FROM + 60 * MINUTE));
    assert.equal(at('flow-play').textContent, '재생');
    assert.equal(at('flow-note').textContent,
      '끝까지 재생했습니다. "지금으로"를 누르면 지금의 흐름으로 돌아갑니다.');
    assert.equal(at('flow-seek').value, '3600000');
    // 재생 중에 끝에 닿아도 같습니다(600배로 남은 6초를 흐릅니다).
    await scrub(60 * MINUTE - 6 * SECOND);
    at('flow-speed-600').click();
    at('flow-play').click();
    await settle(200);
    assert.equal(position(), clock(FROM + 60 * MINUTE));
    assert.equal(at('flow-play').textContent, '재생', '끝에서 멈춥니다');
    assert.match(at('flow-note').textContent, /^끝까지 재생했습니다/);
    // 끝에서 재생하면 처음부터입니다(60배라 프레임 하나에 1~6초 흐릅니다).
    at('flow-speed-60').click();
    at('flow-play').click();
    await settle();
    assert.equal(at('flow-play').textContent, '일시정지');
    const restart = clockMs(position(), FROM);
    assert.ok(restart >= FROM - SECOND && restart < FROM + 2 * MINUTE, `처음부터: ${position()}`);
    at('flow-play').click();
    await settle();
  });

  await env.check('배속은 1·10·60·600배이고 주소에 남기지 않습니다. 60·600배나 움직임 줄이기에서는 등장·퍼짐이 없습니다', async () => {
    assert.deepEqual(speeds(), ['false', 'false', 'true', 'false']);
    assert.equal(page.location.hash, hash, '배속은 주소에 없습니다');
    for (const [id, pressed] of [
      ['flow-speed-1', ['true', 'false', 'false', 'false']],
      ['flow-speed-600', ['false', 'false', 'false', 'true']],
      ['flow-speed-10', ['false', 'true', 'false', 'false']],
      ['flow-speed-60', ['false', 'false', 'true', 'false']],
    ]) {
      at(id).click();
      assert.deepEqual(speeds(), pressed, id);
    }
    // 10배: 재생하다가 생긴 줄은 등장 효과와 함께 나타나고 막 시작한 세션의 "지금" 끝에
    // 원이 한 번 퍼집니다. 자리 이동도 켜집니다.
    await scrub(9 * MINUTE + 50 * SECOND);
    at('flow-speed-10').click();
    at('flow-play').click();
    let born = await untilBorn();
    assert.ok(born, '재생하면서 베타의 줄이 생깁니다');
    assert.equal(hasFlowClass(born, 'is-new'), true, '10배에서는 등장 효과가 있습니다');
    assert.equal(flowByClass(born, 'flow-ring').length, 1, '막 시작한 세션에는 퍼짐이 있습니다');
    assert.equal(flowByClass(born, 'flow-ring')[0].getAttribute('cx'), '304');
    assert.equal(at('flow-scroll').dataset.motion, 'on');
    await settle(1500);
    assert.deepEqual(flowByClass(flowLane(page, 'r-beta'), 'flow-ring'), [], '퍼짐은 한 번 뿐입니다');
    at('flow-play').click();
    await settle();
    // 60배: 같은 자리에서 다시 재생해도 등장·퍼짐이 없고 자리 이동도 꺼집니다.
    await scrub(9 * MINUTE + 50 * SECOND);
    at('flow-speed-60').click();
    at('flow-play').click();
    born = await untilBorn();
    assert.ok(born, '줄은 생깁니다');
    assert.equal(hasFlowClass(born, 'is-new'), false, '60배에서는 등장 효과가 없습니다');
    assert.deepEqual(flowByClass(born, 'flow-ring'), []);
    assert.equal(at('flow-scroll').dataset.motion, 'off');
    at('flow-play').click();
    await settle();
    at('flow-speed-600').click();
    // 600배에서도 줄은 같은 자리에 같은 모양으로 그립니다(10초 앞이 프레임 하나입니다).
    await scrub(9 * MINUTE + 50 * SECOND);
    at('flow-play').click();
    born = await untilBorn();
    assert.ok(born, '줄은 생깁니다');
    assert.equal(hasFlowClass(born, 'is-new'), false);
    assert.deepEqual(flowByClass(born, 'flow-ring'), []);
    at('flow-play').click();
    await settle();
    // 운영 체제의 "움직임 줄이기"가 켜져 있으면 10배에서도 없습니다.
    const quietApi = env.makeApi();
    const quietFrom = seedReplay(quietApi);
    const quiet = await openPage(env, quietApi,
      replayHash(quietFrom, quietFrom + 60 * MINUTE), { matchMedia: () => ({ matches: true }) });
    const quietAt = (id) => quiet.document.getElementById(id);
    quietAt('flow-play').click();
    await settle();
    quietAt('flow-seek').value = String(9 * MINUTE + 50 * SECOND);
    quietAt('flow-seek').dispatch('input');
    await settle();
    quietAt('flow-speed-10').click();
    quietAt('flow-play').click();
    for (let count = 0; count < 80 && !flowLane(quiet, 'r-beta'); count += 1) await settle(25);
    const quietBorn = flowLane(quiet, 'r-beta');
    assert.ok(quietBorn, '줄은 생깁니다');
    assert.equal(hasFlowClass(quietBorn, 'is-new'), false, '움직임 줄이기에서는 등장 효과가 없습니다');
    assert.deepEqual(flowByClass(quietBorn, 'flow-ring'), []);
    assert.equal(quietAt('flow-scroll').dataset.motion, 'off');
    assert.deepEqual(flowByClass(flowRoot(quiet), 'flow-ring'), []);
    quietAt('flow-play').click();
  });

  await env.check('빠른 선택(1·6·24시간)과 시각 입력은 타임라인과 같은 도구로 기간을 바꿉니다. 24시간까지입니다', async () => {
    const before = Date.now();
    at('flow-range-1').click();
    await settle();
    // 지금부터 1시간이고 주소·요청·입력 상자가 따라가며 처음부터 재생합니다.
    const call = flowCalls(api).at(-1);
    assert.equal(flowSpan(call).span, 60 * MINUTE);
    assert.ok(flowSpan(call).to >= before && flowSpan(call).to <= Date.now());
    assert.equal(page.location.hash, replayHash(flowSpan(call).from, flowSpan(call).to));
    assert.equal(at('flow-from').value, localInput(flowSpan(call).from));
    assert.equal(at('flow-to').value, localInput(flowSpan(call).to));
    assert.deepEqual(['flow-range-1', 'flow-range-6', 'flow-range-24']
      .map((id) => at(id).getAttribute('aria-pressed')), ['true', 'false', 'false'],
      '지금으로 끝나는 1시간이므로 "1시간"이 켜집니다');
    assert.equal(at('flow-play').textContent, '일시정지', '새 기간은 처음부터 재생합니다');
    at('flow-play').click();
    await settle();
    // 24시간 기간에서 끝을 6시간 앞으로 옮겨 봅니다.
    at('flow-range-24').click();
    await settle();
    assert.equal(flowSpan(flowCalls(api).at(-1)).span, 24 * HOUR);
    at('flow-play').click();
    await settle();
    // 시각은 브라우저 시간대로 입력하고 보낼 때 UTC로 바꿉니다(입력 상자는 분 단위).
    // 한쪽만 바꾸면 다른 쪽은 그대로입니다(18시간 남짓의 기간).
    const moved = Math.floor((flowSpan(flowCalls(api).at(-1)).to - 6 * HOUR) / MINUTE) * MINUTE;
    at('flow-to').value = localInput(moved);
    at('flow-to').dispatch('change');
    await settle();
    const retimed = flowSpan(flowCalls(api).at(-1));
    assert.equal(retimed.to, moved);
    assert.ok(retimed.span <= 18 * HOUR && retimed.span > 18 * HOUR - MINUTE, String(retimed.span));
    assert.equal(at('flow-to').value, localInput(moved));
    assert.equal(page.location.hash, replayHash(retimed.from, moved));
    assert.equal(at('flow-play').textContent, '일시정지', '바꾼 기간은 처음부터 재생합니다');
    at('flow-play').click();
    await settle();
    // 24시간을 넘거나 거꾸로 된 기간은 받지 않고 그 사실을 알립니다(허브에 보내지도
    // 않습니다). 지금의 다시보기는 그대로입니다.
    const calls = flowCalls(api).length;
    const kept = page.location.hash;
    const invalid = '기간은 24시간까지이고 시작이 끝보다 앞서야 합니다.';
    for (const value of [localInput(moved - 24 * HOUR - MINUTE), localInput(moved + HOUR), '', 'soon']) {
      at('flow-from').value = value;
      at('flow-from').dispatch('change');
      await settle();
      assert.equal(at('flow-note').className, 'map-note is-error', JSON.stringify(value));
      assert.equal(at('flow-note').textContent, invalid, JSON.stringify(value));
    }
    assert.equal(flowCalls(api).length, calls, '받아들여지지 않은 기간은 보내지 않습니다');
    assert.equal(page.location.hash, kept);
    // 정확히 24시간은 받습니다.
    at('flow-from').value = localInput(moved - 24 * HOUR);
    at('flow-from').dispatch('change');
    await settle();
    assert.equal(flowSpan(flowCalls(api).at(-1)).span, 24 * HOUR);
    assert.equal(at('flow-note').textContent, '다시보기 중입니다. 실시간 활동은 그림에 넣지 않습니다.');
    assert.equal(at('flow-range-24').getAttribute('aria-pressed'), 'false', '끝이 지금이 아니라면 켜지지 않습니다');
    at('flow-play').click();
    await settle();
    // 빠른 선택은 지금부터 그 기간입니다.
    at('flow-range-6').click();
    await settle();
    assert.equal(flowSpan(flowCalls(api).at(-1)).span, 6 * HOUR);
    assert.equal(at('flow-play').textContent, '일시정지');
    assert.deepEqual(['flow-range-1', 'flow-range-6', 'flow-range-24']
      .map((id) => at(id).getAttribute('aria-pressed')), ['false', 'true', 'false']);
    at('flow-play').click();
    await settle();
  });

  await env.check('창 폭·기기·프로젝트는 다시보기에서도 주소에 남습니다. 창 폭을 바꾸면 다시 읽지 않고 그 자리에서 다시 만듭니다', async () => {
    // 처음의 기간(70분 전부터 10분 전까지)으로 돌아와 13분에 멈춰 둡니다.
    page.location.hash = hash;
    await settle();
    at('flow-play').click();
    await settle();
    await scrub(13 * MINUTE);
    const calls = flowCalls(api).length;
    at('flow-win-30m').click();
    await settle();
    assert.equal(flowCalls(api).length, calls, '범위 전체를 이미 받았으므로 다시 읽지 않습니다');
    assert.equal(flowByClass(flowRoot(page), 'cf-since')[0].textContent, '30분 전');
    assert.ok(page.location.hash.includes('win=30m&'), page.location.hash);
    assert.equal(at('flow-win-30m').getAttribute('aria-pressed'), 'true');
    at('flow-win-10m').click();
    await settle();
    assert.equal(flowCalls(api).length, calls);
    assert.equal(flowByClass(flowRoot(page), 'cf-since')[0].textContent, '10분 전');
    // 기기를 바꾸면 그 기기의 범위 전체를 다시 읽습니다. 재생 위치는 그대로입니다.
    const held = position();
    at('flow-host').value = 'mac-c';
    at('flow-host').dispatch('change');
    await settle();
    const call = flowCalls(api).at(-1);
    assert.equal(flowCalls(api).length, calls + 1);
    assert.equal(flowSpan(call).host, 'mac-c');
    assert.ok(page.location.hash.includes('host=mac-c'), page.location.hash);
    assert.equal(position(), held, '재생 위치는 그대로입니다');
    assert.deepEqual(flowOrder(page), ['r-beta']);
    assert.equal(at('view-list').href, '#/?host=mac-c');
    at('flow-host').value = '';
    at('flow-host').dispatch('change');
    await settle();
    assert.equal(page.location.hash.indexOf('host='), -1);
    // 창 폭을 넓혔을 때 좁은 창에서 버린 표식이 돌아옵니다(2분·5분·9분 30초의 표식).
    await scrub(21 * MINUTE);
    assert.deepEqual(flowMarks(flowLane(page, 'r-alpha')), [], '10분 창(11~21분)에는 알파의 표식이 없습니다');
    at('flow-win-30m').click();
    await settle();
    // 도구 눈금은 다른 층에 있어 문서에서 앞에 옵니다.
    assert.deepEqual(flowMarks(flowLane(page, 'r-alpha')).map((mark) =>
      `${mark.dataset.kind} ${flowTips(mark)[0].textContent}`), [
      `tool 도구 · ${clock(FROM + 5 * MINUTE)}\nRead`,
      `user 사용자 메시지 · ${clock(FROM + 2 * MINUTE)}\n진행 상황 알려줘`,
      `assistant Claude 응답 완료 · ${clock(FROM + 9 * MINUTE + 30 * SECOND)}`,
    ]);
    assert.equal(flowCalls(api).length, calls + 2);
  });

  await env.check('항목이 상한을 넘어 잘렸으면 그 사실을 알리고 받은 것을 재생합니다', async () => {
    const cutApi = env.makeApi();
    const from = seedReplay(cutApi);
    cutApi.server.activity.truncated = true;
    const cut = await openPage(env, cutApi, replayHash(from, from + 60 * MINUTE));
    const cutAt = (id) => cut.document.getElementById(id);
    assert.equal(cutAt('flow-note').textContent,
      '다시보기 중입니다. 실시간 활동은 그림에 넣지 않습니다. 항목이 많아 앞부분 일부가 빠졌습니다 — 범위를 줄이세요.');
    cutAt('flow-play').click();
    await settle();
    assert.equal(cutAt('flow-note').textContent,
      '다시보기를 멈췄습니다. 항목이 많아 앞부분 일부가 빠졌습니다 — 범위를 줄이세요.');
    cutAt('flow-seek').value = String(13 * MINUTE);
    cutAt('flow-seek').dispatch('input');
    await settle();
    assert.deepEqual(flowOrder(cut), ['r-gamma', 'r-alpha', 'r-beta'],
      '받은 항목은 그대로 재생합니다');
    assert.deepEqual(flowMarks(flowLane(cut, 'r-beta')).map((mark) => mark.dataset.kind), ['error']);
  });

  await env.check('허브가 기간을 받지 않으면(400) 그 이유를 숨기지 않고 적습니다. 범위를 고치면 다시 재생합니다', async () => {
    // 주소로 받은 25시간 기간입니다. 화면은 24시간까지를 미리 알 수 없어 요청을 보내고
    // 허브의 답을 그대로 보입니다. 라이브 흐름으로 넘어가 버리지 않습니다.
    const refusedApi = env.makeApi();
    const from = seedReplay(refusedApi);
    const long = await openPage(env, refusedApi, replayHash(from - 25 * HOUR, from + HOUR));
    const longAt = (id) => long.document.getElementById(id);
    assert.equal(longAt('flow-note').className, 'map-note is-error');
    assert.equal(longAt('flow-note').textContent,
      '허브가 이 기간을 받지 않았습니다: 기간은 24시간까지입니다. 범위를 줄이세요. (range_too_long)');
    assert.equal(flowCalls(refusedApi).length, 1);
    assert.equal(long.location.hash, replayHash(from - 25 * HOUR, from + HOUR));
    assert.equal(longAt('flow-play').textContent, '재생', '재생할 것이 없으므로 멈춰 있습니다');
    assert.deepEqual(flowLanes(long), []);
    // 기간 단추로 고치면 다시 재생합니다.
    longAt('flow-range-1').click();
    await settle();
    assert.equal(longAt('flow-note').textContent, '다시보기 중입니다. 실시간 활동은 그림에 넣지 않습니다.');
    assert.equal(longAt('flow-play').textContent, '일시정지');
    assert.equal(flowCalls(refusedApi).length, 2);
    // 본문에 사람이 읽는 `message`가 있으면 그것을 먼저 적습니다. 없으면 코드에 맞은
    // 설명을 적습니다. 모르는 코드도 코드로 알립니다.
    const whyApi = env.makeApi();
    const whyFrom = seedReplay(whyApi);
    const open = async (body) => {
      whyApi.server.activityRefusal = { status: 400, body };
      return openPage(env, whyApi, replayHash(whyFrom, whyFrom + HOUR));
    };
    const told = await open({ error: 'before_recorded_history', message: '기록은 12-10부터 있습니다.' });
    assert.equal(told.document.getElementById('flow-note').textContent,
      '허브가 이 기간을 받지 않았습니다: 기록은 12-10부터 있습니다. (before_recorded_history)');
    const coded = await open({ error: 'before_recorded_history' });
    assert.equal(coded.document.getElementById('flow-note').textContent,
      '허브가 이 기간을 받지 않았습니다: 기록 시작보다 이른 기간입니다. 뒤의 기간을 고르세요. (before_recorded_history)');
    const unknown = await open({ error: 'odd_one' });
    assert.equal(unknown.document.getElementById('flow-note').textContent,
      '허브가 이 기간을 받지 않았습니다: 기간을 고쳐 보세요. (odd_one)');
    // 거꾸로 된 기간도 허브가 거절하면 그 답을 보입니다.
    whyApi.server.activityRefusal = null;
    const inverted = await openPage(env, whyApi, replayHash(whyFrom + HOUR, whyFrom));
    assert.equal(inverted.document.getElementById('flow-note').textContent,
      '허브가 이 기간을 받지 않았습니다: 시작이 끝보다 앞서야 합니다. (inverted_range)');
    // 400이 아닌 실패는 라이브와 같이 "다시 시도"를 둡니다.
    const brokenApi = env.makeApi();
    const brokenFrom = seedReplay(brokenApi);
    brokenApi.server.activityFail = true;
    const broken = await openPage(env, brokenApi, replayHash(brokenFrom, brokenFrom + HOUR));
    const brokenNote = broken.document.getElementById('flow-note');
    assert.match(brokenNote.textContent, /흐름을 불러오지 못했습니다/);
    assert.equal(brokenNote.querySelector('button').textContent, '다시 시도');
    assert.equal(brokenNote.className, 'map-note is-error');
    brokenApi.server.activityFail = false;
    brokenNote.querySelector('button').click();
    await settle();
    assert.equal(broken.document.getElementById('flow-note').textContent,
      '다시보기 중입니다. 실시간 활동은 그림에 넣지 않습니다.');
  });

  await env.check('다시보기 동안에는 SSE activity·session·reset을 그림에 넣지 않습니다(연결은 그대로입니다)', async () => {
    await scrub(13 * MINUTE);
    const before = flowShape(page);
    const calls = flowCalls(api).length;
    const source = page.live();
    assert.ok(source, '실시간 연결은 열려 있습니다');
    // 범위 안의 시각을 가진 항목과 목록의 행이 와도 그림은 바뀌지 않습니다.
    page.live().emit('activity', api.activityItem('r-alpha', 'approval', FROM + 13 * MINUTE, { value: 'Bash', seq: 90 }));
    page.live().emit('session', api.row('r-alpha', {
      name: '알파 세션', display_state: 'errored', state: 'errored', state_since: api.iso(FROM + 13 * MINUTE),
    }));
    page.live().emit('host', api.server.hosts[0]);
    page.live().emit('reset', { reason: 'lagged' });
    await settle(200);
    assert.deepEqual(flowShape(page), before, '그림은 그대로입니다');
    assert.equal(flowCalls(api).length, calls, 'reset에도 다시 읽지 않습니다');
    assert.equal(page.live(), source, '같은 연결입니다');
    assert.equal(source.closed, false);
    assert.deepEqual(flowBands(flowLane(page, 'r-alpha')), ['cf-band s-working']);
    // 다시 접속해도(onopen) 다시 읽지 않습니다.
    source.onopen();
    await settle();
    assert.equal(flowCalls(api).length, calls);
    assert.deepEqual(flowShape(page), before);
  });

  await env.check('"지금으로"는 주소에서 from·to를 덜어 라이브 흐름으로 돌아가고 2단계처럼 다시 채웁니다', async () => {
    const calls = flowCalls(api).length;
    at('flow-live').click();
    await settle(80);
    // 주소에서 from·to가 빠집니다. 창 폭(앞 시험이 30분으로 바꿨습니다)은 그대로입니다.
    assert.equal(page.location.hash, '#/flow?win=30m');
    assert.equal(at('flow-win-30m').getAttribute('aria-pressed'), 'true');
    for (const id of REPLAY_ONLY) assert.equal(shown(id), false, `${id} is hidden`);
    for (const id of LIVE_ONLY) assert.equal(shown(id), true, `${id} is visible`);
    assert.equal(at('flow-pause').textContent, '일시정지');
    assert.equal(at('flow-note').textContent, '지금 기준입니다. 활동이 생기면 저절로 바뀝니다.');
    assert.equal(flowCalls(api).length, calls + 1, '라이브 흐름의 창을 다시 읽습니다');
    const live = flowSpan(flowCalls(api).at(-1));
    assert.equal(live.span, 30 * MINUTE, '창 폭(30분)은 그대로입니다');
    assert.ok(Math.abs(live.to - Date.now()) < 5000);
    assert.equal(at('flow-scroll').dataset.motion, 'on');
    // 라이브의 그림입니다: 다시보기의 그림 자리를 비우고 지금 창의 항목과 목록의 행(지금
    // 상태)으로 다시 그립니다. 다시보기에만 있던 표식은 없습니다.
    const alpha = flowLane(page, 'r-alpha');
    assert.ok(alpha, '알파의 줄이 있습니다');
    const prompt = flowMarks(alpha).find((mark) => mark.dataset.kind === 'user');
    assert.equal(flowTips(prompt)[0].textContent, `사용자 메시지 · ${clock(api.now - 5 * MINUTE)}\n지금 프롬프트`);
    // 30분 창에서는 20분 전(목록의 행)까지 작업 중이고 그 뒤 입력 대기입니다.
    assert.deepEqual(flowBands(alpha), ['cf-band s-working', 'cf-band s-waiting_input']);
    assert.equal(flowMarks(alpha).some((mark) => flowTips(mark)[0].textContent.endsWith('\n진행 상황 알려줘')), false);
    // 라이브에서는 실시간을 다시 받습니다.
    page.live().emit('activity', api.activityItem('r-alpha', 'assistant', Date.now(), { seq: 91 }));
    await settle();
    assert.ok(flowMarks(alpha).some((mark) => mark.dataset.kind === 'assistant'));
    // "다시보기" 단추는 지난 1시간을 다시보기로 엽니다(주소가 바뀝니다).
    const before = Date.now();
    at('flow-replay').click();
    await settle(80);
    assert.equal(flowCalls(api).length, calls + 2);
    const replayed = flowSpan(flowCalls(api).at(-1));
    assert.equal(replayed.span, 60 * MINUTE);
    // 끝은 serverNow()(시계 보정 포함)라 밀리초 단위로 Date.now()와 어긋날 수 있습니다.
    assert.ok(replayed.to >= before - 2000 && replayed.to <= Date.now() + 2000);
    assert.equal(page.location.hash, replayHash(replayed.from, replayed.to, { win: '30m' }));
    for (const id of REPLAY_ONLY) assert.equal(shown(id), true, `${id} is visible`);
    for (const id of LIVE_ONLY) assert.equal(shown(id), false, `${id} is hidden`);
    assert.equal(at('flow-play').textContent, '일시정지');
    assert.deepEqual(['flow-range-1', 'flow-range-6', 'flow-range-24']
      .map((id) => at(id).getAttribute('aria-pressed')), ['true', 'false', 'false']);
    // 이 기간에는 지금 창의 항목이 들어 있습니다(끝까지 가면 보입니다).
    at('flow-play').click();
    await settle();
    await scrub(60 * MINUTE);
    const alphaShape = flowShape(page).lanes.find((lane) => lane.id === 'r-alpha');
    assert.deepEqual(alphaShape.marks.map((mark) => mark[2]), [
      `사용자 메시지 · ${clock(api.now - 5 * MINUTE)}\n지금 프롬프트`,
      `도구 · ${clock(api.now - 3 * MINUTE)}\nBash`,
    ]);
    assert.equal(at('flow-note').textContent,
      '끝까지 재생했습니다. "지금으로"를 누르면 지금의 흐름으로 돌아갑니다.');
  });

  await env.check('읽을 수 없거나 하나만 있는 from·to는 주소에서 덜어 라이브 흐름으로 엽니다. 창 폭·기기와 함께 남습니다', async () => {
    const routes = [
      ['#/flow?from=soon&to=' + encodeURIComponent(TO), '#/flow?win=10m'],
      ['#/flow?from=' + encodeURIComponent(api.iso(FROM)), '#/flow?win=10m'],
      ['#/flow?to=' + encodeURIComponent(TO), '#/flow?win=10m'],
      ['#/flow?from=&to=' + encodeURIComponent(TO), '#/flow?win=10m'],
    ];
    for (const [asked, kept] of routes) {
      const live = await openPage(env, api, asked);
      assert.equal(live.location.hash, kept, asked);
      assert.equal(live.document.getElementById('flow-play').hidden, true, asked);
      assert.equal(live.document.getElementById('flow-pause').hidden, false, asked);
      assert.equal(flowSpan(flowCalls(api).at(-1)).span, 10 * MINUTE, asked);
    }
    // 창 폭·기기·프로젝트와 함께 남고 요청도 그대로 따릅니다.
    const shared = await openPage(env, api,
      replayHash(FROM, Date.parse(TO), { win: '30m', host: 'mac-c', project: '~/working/tools/ccwatch' }));
    const sharedAt = (id) => shared.document.getElementById(id);
    assert.equal(shared.location.hash,
      replayHash(FROM, Date.parse(TO), { win: '30m', host: 'mac-c', project: '~/working/tools/ccwatch' }));
    const call = flowSpan(flowCalls(api).at(-1));
    assert.deepEqual([call.span, call.host, call.project], [60 * MINUTE, 'mac-c', '~/working/tools/ccwatch']);
    assert.equal(sharedAt('flow-win-30m').getAttribute('aria-pressed'), 'true');
    assert.equal(sharedAt('flow-host').value, 'mac-c');
    assert.equal(sharedAt('flow-project').value, '~/working/tools/ccwatch');
    assert.equal(sharedAt('view-list').href, '#/?host=mac-c&' +
      new URLSearchParams({ project: '~/working/tools/ccwatch' }).toString());
    sharedAt('flow-play').click();
    await settle();
    assert.equal(flowByClass(flowRoot(shared), 'cf-since')[0].textContent, '30분 전');
    sharedAt('flow-seek').value = String(13 * MINUTE);
    sharedAt('flow-seek').dispatch('input');
    await settle();
    assert.deepEqual(flowOrder(shared), ['r-beta']);
    // 다른 화면에 다녀오면 같은 기간의 같은 자리에서 이어 재생합니다(멈춰 있던 채로).
    shared.location.hash = sharedAt('view-list').href;
    await settle();
    shared.location.hash = replayHash(FROM, Date.parse(TO), { win: '30m', host: 'mac-c', project: '~/working/tools/ccwatch' });
    await settle();
    assert.equal(sharedAt('flow-play').textContent, '재생', '멈춰 있던 채로 돌아옵니다');
    assert.equal(sharedAt('flow-at').textContent, clock(FROM + 13 * MINUTE));
    assert.deepEqual(flowOrder(shared), ['r-beta']);
    // 돌아온 뒤에 재생하면 멈춘 자리에서 흐릅니다(다녀온 동안은 세지 않습니다: 60배라
    // 프레임 하나에 몇 초만 흘렀습니다).
    sharedAt('flow-play').click();
    await settle();
    const resumed = clockMs(sharedAt('flow-at').textContent, FROM + 13 * MINUTE);
    assert.ok(resumed >= FROM + 13 * MINUTE && resumed < FROM + 13 * MINUTE + 30 * SECOND,
      sharedAt('flow-at').textContent);
  });

  await env.check('탭이 숨겨져 있는 동안에는 가상 시계가 멈춰 있고 다시 보여도 다시 읽지 않습니다', async () => {
    const calls = flowCalls(api).length;
    const held = position();
    assert.equal(at('flow-play').textContent, '재생', '앞 시험이 끝에서 멈춰 두었습니다');
    // 멈춰 있을 때: 다시 보이면 그대로입니다(라이브 흐름이라면 그 사이를 다시 읽습니다).
    page.document.hidden = true;
    page.document.dispatchEvent('visibilitychange');
    await settle(120);
    page.document.hidden = false;
    page.document.dispatchEvent('visibilitychange');
    await settle();
    assert.equal(flowCalls(api).length, calls);
    assert.equal(position(), held);
    // 재생 중일 때(끝에서 재생하면 처음부터): 숨겨져 있는 동안의 실제 시간은 세지 않습니다.
    at('flow-speed-600').click();
    at('flow-play').click();
    await settle(30);
    const before = Number(at('flow-seek').value);
    page.document.hidden = true;
    page.document.dispatchEvent('visibilitychange');
    await settle(300);
    page.document.hidden = false;
    page.document.dispatchEvent('visibilitychange');
    await settle(16);
    const after = Number(at('flow-seek').value);
    // 300ms를 셌다면 600배로 3분(180000) 앞섰을 것입니다. 다시 보인 뒤 프레임 하나
    // 만큼(16~30ms × 600 ≈ 10~18초, 여유를 두어 40초)만 흘렀습니다.
    assert.ok(after - before < 40 * SECOND, `${before} → ${after}`);
    assert.equal(flowCalls(api).length, calls);
    at('flow-play').click();
    await settle();
    at('flow-speed-60').click();
    // 숨겨져 있는 동안 응답이 와도(기간을 바꾼 것) 다시 보이면 다시 읽지 않습니다.
    at('flow-range-6').click();
    page.document.hidden = true;
    page.document.dispatchEvent('visibilitychange');
    await settle(150);
    page.document.hidden = false;
    page.document.dispatchEvent('visibilitychange');
    await settle();
    assert.equal(flowCalls(api).length, calls + 1, '6시간 기간은 한 번만 읽습니다');
    assert.equal(flowSpan(flowCalls(api).at(-1)).span, 6 * HOUR);
    assert.equal(flowByClass(flowRoot(page), 'cf-since')[0].textContent, '30분 전');
  });

  await env.check('360px 화면에서 다시보기의 조판이 화면 안에 들어가고 누르는 것은 44px 이상입니다 (배치 모형)', async () => {
    const wide = await openPage(env, env.makeApi(), replayHash(FROM, Date.parse(TO)));
    const layout = createLayout(env.html, wide.document);
    for (const id of ['flow-title', 'flow-win-2m', 'flow-win-10m', 'flow-win-30m', 'flow-range-1',
      'flow-range-6', 'flow-range-24', 'flow-from-label', 'flow-to-label', 'flow-speed-1',
      'flow-speed-10', 'flow-speed-60', 'flow-speed-600', 'flow-play', 'flow-seek-label',
      'flow-live', 'flow-host', 'flow-project', 'flow-note']) {
      const need = layout.forced(wide.document.getElementById(id), layout.rootCtx).min;
      assert.ok(need <= layout.contentWidth, `${id} needs ${need}px`);
    }
    // 누르는 것은 44px 이상입니다(단추·선택 상자·시각 입력·진행 막대).
    for (const selector of ['.seg button', '.btn', 'select', '.map-at input']) {
      assert.ok(layout.hasDeclaration(selector, 'min-height', '44px', true), selector);
    }
    assert.ok(layout.hasDeclaration('.flow-seek input', 'width', '100%', false));
    assert.ok(layout.hasDeclaration('.flow-wrap[data-motion="off"] .flow-lane', 'transition', 'none', false));
  });
}

// ---- 대화 흐름 (M7 4단계): 세션 상세의 "대화 흐름" ----

// 대화 흐름 시험용 활동 데이터입니다(`seed`의 s-wait). 시각은 `api.now`부터 셉니다.
// 서브에이전트 끝에는 시작 기록이 없습니다(운영 데이터의 대부분). s-mac-c의 항목은 다른
// 세션의 것입니다. 첫 사용자 메시지의 시각을 돌려줍니다.
function seedSeq(api) {
  const { server, now, iso, activityItem, activitySession } = api;
  const start = now - 10 * MINUTE;
  // `seed`가 둔 s-wait 행(이름은 그대로)의 시작 시각만 3시간 전으로 둡니다.
  server.sessions.set('s-wait', Object.assign({}, server.sessions.get('s-wait') || api.row('s-wait'),
    { started_at: iso(now - 3 * HOUR) }));
  server.activity.sessions = [
    activitySession('s-wait', { title: '입력 대기 세션', started_at: iso(now - 3 * HOUR) }),
    activitySession('s-mac-c', { host: 'mac-c', title: '미니 세션' }),
  ];
  const wait = (kind, at, value, seq) => activityItem('s-wait', kind, at,
    Object.assign({ seq }, value === undefined ? {} : { value }));
  server.activity.items = [
    wait('user', start, '빌드해 줘', 1),
    wait('tool', start + 20 * SECOND, 'Read', 2),
    wait('tool', start + 21 * SECOND, 'Bash', 3),
    wait('tool', start + 22 * SECOND, 'Read', 4),
    wait('assistant', start + 133 * SECOND, undefined, 5),
    wait('subagent_stop', start + 140 * SECOND, 'Explore', 6),
    wait('notice', start + 150 * SECOND, '권한이 필요합니다', 7),
    activityItem('s-mac-c', 'user', now - 4 * MINUTE, { host: 'mac-c', value: '미니 프롬프트', seq: 1 }),
  ];
  return start;
}

// 세션 상세의 대화 흐름이 보낸 `/api/v1/activity` 요청입니다(세션으로 걸렀습니다).
const seqCalls = (api) => api.calls
  .filter((call) => call.url.startsWith('/api/v1/activity?session=')).map((call) => call.url);

function seqSpan(url) {
  const params = new URLSearchParams(url.split('?')[1] || '');
  const from = Date.parse(params.get('from'));
  const to = Date.parse(params.get('to'));
  return { session: params.get('session'), from, to, span: to - from };
}

// 대화 흐름 그림의 뿌리(`<svg>`)입니다. `part`는 'head'(세로줄 머리글) 또는 'body'(몸통)이고
// 아직 그리지 않았으면 `null`입니다.
function seqRoot(page, part) {
  const box = page.document.getElementById(part === 'head' ? 'seq-head' : 'seq-scroll');
  return box.childNodes.find((node) => node.nodeType === 1 && node.tagName === 'svg') || null;
}

const seqLanes = (page) => {
  const root = seqRoot(page, 'head');
  return root ? flowByClass(root, 'cs-lane') : [];
};
const seqLines = (page) => {
  const root = seqRoot(page, 'body');
  return root ? flowByClass(root, 'cs-line') : [];
};
const seqKinds = (page) => seqLines(page).map((line) => line.dataset.kind);
const seqPart = (line, name) => {
  const node = flowByClass(line, name)[0];
  return node ? node.textContent : null;
};
const seqArrow = (line) => flowByClass(line, 'cs-arrow')[0] || null;

async function seqScenario(env) {
  const api = env.makeApi();
  seed(api);
  const start = seedSeq(api);
  const page = await openPage(env, api, '#/s/s-wait');
  const view = readers(page);
  const element = view.element;
  const clock = flowClockOf(api.now);

  await env.check('대화 흐름: 상세를 열면 그 세션의 활동을 지금까지의 24시간만 읽어 시퀀스 다이어그램을 그립니다', () => {
    assert.equal(element('seq-title').textContent, '대화 흐름');
    const spans = seqCalls(api).map(seqSpan);
    assert.ok(spans.length >= 1);
    assert.ok(spans.every((span) => span.session === 's-wait' && span.span === 24 * HOUR),
      '세션으로 걸러 하루씩 읽습니다');
    assert.ok(Math.abs(spans[0].to - api.now) < 5000, '첫 창의 끝은 지금입니다');
    assert.equal(element('seq-scroll').hidden, false);
    assert.equal(element('seq-note').hidden, true);
    // 세로줄 머리글: 사용자, 세션 제목(허브가 정한 제목), 서브에이전트 종류. 설명에는 전체 글이
    // 있습니다.
    assert.deepEqual(seqLanes(page).map((lane) => seqPart(lane, 'cs-lane-label')),
      ['사용자', '입력 대기 세션', 'Explore']);
    assert.deepEqual(seqLanes(page).map((lane) => flowTips(lane)[0].textContent),
      ['사용자', '입력 대기 세션', '서브에이전트 · Explore']);
    assert.deepEqual(seqKinds(page), ['user', 'tools', 'assistant', 'agent_stop', 'notice']);
    const [ask, tools, reply, stop, notice] = seqLines(page);
    assert.equal(seqPart(ask, 'cs-label'), '빌드해 줘');
    assert.deepEqual([seqPart(tools, 'cs-twist'), seqPart(tools, 'cs-tools')],
      ['▸', '도구 3회 · Read, Bash']);
    assert.equal(seqPart(reply, 'cs-label'), '응답 · 2분 13초');
    assert.equal(seqPart(stop, 'cs-label'), '끝');
    assert.equal(seqPart(notice, 'cs-label'), '알림 · 권한이 필요합니다');
    // 색은 흐름 그림의 표식 색을 쓰는 종류 클래스입니다. 서브에이전트 끝(-->>)은 점선입니다.
    assert.deepEqual([ask, reply, notice, stop].map((line) => seqArrow(line).getAttribute('class')), [
      'cs-arrow cs-k-user', 'cs-arrow cs-k-assistant', 'cs-arrow cs-k-notice',
      'cs-arrow cs-k-agent_stop is-dashed',
    ]);
    assert.equal(flowByClass(stop, 'cs-head')[0].getAttribute('class'), 'cs-head is-open cs-k-agent_stop');
    assert.equal(flowByClass(ask, 'cs-head')[0].getAttribute('class'), 'cs-head is-solid cs-k-user');
    // 화살표는 세로줄을 잇습니다(사용자 ↔ 세션 ↔ 서브에이전트). 세로줄은 그림 전체(끝만 있는
    // 서브에이전트는 끝 화살표 주변)입니다.
    // 자정 직후에 돌면 10분 전 기록이 "어제"가 되어 시각 열이 날짜만큼 넓어지고(UI의
    // seqTimeWidth) 세로줄이 오른쪽으로 밀립니다. 어느 쪽이든 같은 배치인지 봅니다.
    const dated = seqLines(page).some((line) => /^\d\d-\d\d /.test(seqPart(line, 'cs-time') || ''));
    assert.deepEqual([ask, reply, stop].map((line) => [seqArrow(line).getAttribute('x1'), seqArrow(line).getAttribute('x2')]),
      dated ? [['164', '413'], ['419', '170'], ['526', '425']] : [['134', '400'], ['406', '140'], ['519', '412']]);
    const lives = flowByClass(seqRoot(page, 'body'), 'cs-life');
    assert.deepEqual(lives.map((line) => [line.getAttribute('x1'), line.getAttribute('y1'), line.getAttribute('y2')]),
      dated ? [['164', '0', '174'], ['419', '0', '174'], ['526', '84', '120']]
        : [['134', '0', '174'], ['406', '0', '174'], ['519', '84', '120']]);
    // 시각은 왼쪽에 목록과 같은 표기(브라우저 시간대)로 있습니다. 설명은 `종류 · 시각`와 글입니다.
    assert.deepEqual(seqLines(page).map((line) => seqPart(line, 'cs-time')), [
      clock(start), clock(start + 20 * SECOND), clock(start + 133 * SECOND),
      clock(start + 140 * SECOND), clock(start + 150 * SECOND),
    ]);
    assert.equal(flowTips(ask)[0].textContent, '사용자 메시지 · ' + clock(start) + '\n빌드해 줘');
    assert.equal(flowTips(tools)[0].textContent,
      '도구 3회 · ' + clock(start + 20 * SECOND) + '–' + clock(start + 22 * SECOND) + '\nRead, Bash');
    assert.equal(flowTips(reply)[0].textContent,
      'Claude 응답 완료 · ' + clock(start + 133 * SECOND) + '\n직전 사용자 메시지부터 2분 13초');
    assert.equal(flowTips(stop)[0].textContent,
      '서브에이전트 끝 · ' + clock(start + 140 * SECOND) + '\nExplore\n(시작 기록 없음)');
    assert.equal(flowTips(notice)[0].textContent,
      '알림 · ' + clock(start + 150 * SECOND) + '\n권한이 필요합니다');
    // 단추: 기록이 있으니 내려받을 수 있고, 접힌 주고받기가 없고, 시작 시각(3시간 전)이 읽은
    // 창 안에 있으니 더 읽을 것이 없습니다.
    assert.equal(element('seq-mermaid').disabled, false);
    assert.equal(element('seq-expand').hidden, true);
    assert.equal(element('seq-more').hidden, true);
  });

  await env.check('도구 묶음 한 줄을 누르면 호출마다 시각과 이름이 펼쳐지고 다시 누르면(키보드도) 접힙니다', () => {
    const [ask, tools, reply, stop, notice] = seqLines(page);
    assert.equal(tools.getAttribute('class'), 'cs-line cs-tools-group');
    assert.equal(tools.getAttribute('role'), 'button');
    assert.equal(tools.getAttribute('tabindex'), '0');
    assert.equal(tools.getAttribute('aria-expanded'), 'false');
    assert.equal(tools.getAttribute('aria-label'), '도구 3회 · Read, Bash');
    tools.click();
    assert.deepEqual(seqKinds(page),
      ['user', 'tools', 'tool', 'tool', 'tool', 'assistant', 'agent_stop', 'notice']);
    assert.equal(tools.getAttribute('aria-expanded'), 'true');
    assert.equal(seqPart(tools, 'cs-twist'), '▾');
    assert.deepEqual(seqLines(page).slice(2, 5).map((line) => [seqPart(line, 'cs-time'), seqPart(line, 'cs-call')]), [
      [clock(start + 20 * SECOND), 'Read'],
      [clock(start + 21 * SECOND), 'Bash'],
      [clock(start + 22 * SECOND), 'Read'],
    ]);
    assert.equal(flowTips(seqLines(page)[3])[0].textContent,
      '도구 · ' + clock(start + 21 * SECOND) + '\nBash');
    // 앞뒤의 행은 같은 노드이고(떠 있는 설명이 유지됩니다) 펼친 만큼(17px씩) 내려갑니다.
    assert.ok(seqLines(page)[0] === ask);
    assert.ok(seqLines(page).at(-1) === notice);
    assert.equal(reply.getAttribute('transform'), 'translate(0,115)');
    assert.equal(stop.getAttribute('transform'), 'translate(0,147)');
    // Enter로 접습니다.
    tools.listeners.get('keydown')[0].call(tools, { key: 'Enter', preventDefault() {} });
    assert.deepEqual(seqKinds(page), ['user', 'tools', 'assistant', 'agent_stop', 'notice']);
    assert.equal(reply.getAttribute('transform'), 'translate(0,64)');
    assert.equal(tools.getAttribute('aria-expanded'), 'false');
    // 다른 키는 아무 일도 하지 않습니다.
    tools.listeners.get('keydown')[0].call(tools, { key: 'a', preventDefault() {} });
    assert.equal(tools.getAttribute('aria-expanded'), 'false');
  });

  await env.check('"이전 더 보기"는 앞의 24시간을 읽어 앞에 끼웁니다. 창의 시작이 세션의 시작 시각 앞에 닿으면 단추가 사라집니다', async () => {
    const old = env.makeApi();
    seed(old);
    seedSeq(old);
    const began = old.now - 30 * HOUR;
    old.server.sessions.get('s-wait').started_at = old.iso(began);
    old.server.activity.items.push(
      old.activityItem('s-wait', 'user', began + MINUTE, { value: '옛 프롬프트', seq: 100 }));
    const shown = await openPage(env, old, '#/s/s-wait');
    const at = (id) => shown.document.getElementById(id);
    const box = at('seq-scroll');
    assert.deepEqual(seqKinds(shown), ['user', 'tools', 'assistant', 'agent_stop', 'notice']);
    assert.equal(at('seq-more').hidden, false, '시작 시각(30시간 전)이 읽은 창보다 앞입니다');
    const first = seqSpan(seqCalls(old)[0]);
    box.scrollTop = 100;
    at('seq-more').click();
    assert.equal(at('seq-more').textContent, '불러오는 중…');
    assert.equal(at('seq-more').disabled, true);
    await settle();
    // 앞의 24시간 창: 끝이 지금까지 읽은 창의 시작과 같습니다(허브의 창은 시작을 빼고 끝을
    // 넣으므로 빠지거나 겹치는 항목이 없습니다).
    const asked = seqCalls(old).map(seqSpan).filter((span) => span.to === first.from);
    assert.equal(asked.length, 1);
    assert.equal(asked[0].from, first.from - 24 * HOUR);
    assert.deepEqual(seqKinds(shown), ['user', 'user', 'tools', 'assistant', 'agent_stop', 'notice']);
    assert.equal(seqPart(seqLines(shown)[0], 'cs-label'), '옛 프롬프트');
    assert.equal(at('seq-more').hidden, true, '시작 시각 앞에 닿았습니다');
    assert.equal(at('seq-expand').hidden, true);
    // 앞에 끼운 만큼(사용자 행 32px) 보고 있던 자리가 내려갑니다.
    assert.equal(box.scrollTop, 132);
  });

  await env.check('살아 있는 세션: 실시간 activity 가운데 이 세션 것만 아래에 붙고, 맨 아래에 붙어 있었을 때만 따라 내려갑니다', async () => {
    const live = env.makeApi();
    seed(live);
    seedSeq(live);
    const shown = await openPage(env, live, '#/s/s-wait');
    const at = (id) => shown.document.getElementById(id);
    const box = at('seq-scroll');
    const kinds = () => ['user', 'tools', 'assistant', 'agent_stop', 'notice'];
    assert.deepEqual(seqKinds(shown), kinds());
    const now = Date.now();
    // 다른 세션의 항목은 받지 않습니다.
    shown.live().emit('activity',
      live.activityItem('s-mac-c', 'user', now, { host: 'mac-c', value: '미니 프롬프트', seq: 90 }));
    assert.deepEqual(seqKinds(shown), kinds());
    // 용기를 위로 올려 본 상태입니다(맨 아래에서 700px 위). 새 행이 붙어도 자리를 지킵니다.
    box.clientHeight = 200;
    box.scrollHeight = 1000;
    box.scrollTop = 100;
    box.dispatch('scroll');
    shown.live().emit('activity', live.activityItem('s-wait', 'tool', now, { value: 'Edit', seq: 50 }));
    assert.deepEqual(seqKinds(shown), kinds().concat(['tools']));
    assert.equal(box.scrollTop, 100, '올려 본 중에는 자리를 지킵니다');
    // 같은 항목(시각·seq·종류)은 두 번 들어가지 않습니다.
    const again = live.activityItem('s-wait', 'user', now + SECOND, { value: '이어서', seq: 51 });
    shown.live().emit('activity', again);
    shown.live().emit('activity', again);
    assert.deepEqual(seqKinds(shown), kinds().concat(['tools', 'user']));
    assert.equal(box.scrollTop, 100);
    // 맨 아래로 돌아오면(여유 48px 이내) 다시 따라 내려갑니다.
    box.scrollTop = 752;
    box.dispatch('scroll');
    shown.live().emit('activity', live.activityItem('s-wait', 'assistant', now + 2 * SECOND, { seq: 52 }));
    assert.deepEqual(seqKinds(shown), kinds().concat(['tools', 'user', 'assistant']));
    assert.equal(box.scrollTop, 1000, '맨 아래로 내려갑니다');
    assert.equal(seqPart(seqLines(shown).at(-1), 'cs-label'), '응답 · 1초');
  });

  await env.check('활동 데이터를 읽지 못하면 오류 코드를 적고 "다시 시도"를 둡니다. 상세 화면의 나머지는 그대로입니다', async () => {
    const broken = env.makeApi();
    seed(broken);
    seedSeq(broken);
    broken.server.activityFail = true;
    const shown = await openPage(env, broken, '#/s/s-wait');
    const view = readers(shown);
    const at = (id) => shown.document.getElementById(id);
    const note = at('seq-note');
    assert.equal(note.className, 'seq-note is-error');
    assert.equal(note.textContent, '대화 흐름을 불러오지 못했습니다 (internal error)다시 시도');
    assert.equal(at('seq-scroll').hidden, true);
    assert.deepEqual(seqLines(shown), []);
    assert.equal(at('seq-mermaid').disabled, true);
    assert.equal(at('seq-more').hidden, true);
    // 머리글·명령·계보·타임라인은 그대로입니다.
    assert.equal(shown.document.getElementById('detail-status').hidden, true);
    assert.equal(view.element('detail-head').querySelector('.dtitle').textContent, '입력 대기 세션');
    assert.equal(view.kids(view.element('timeline')).length, 5);
    const reads = seqCalls(broken).length;
    broken.server.activityFail = false;
    note.querySelector('button').click();
    await settle();
    assert.equal(seqCalls(broken).length, reads + 1);
    assert.equal(at('seq-note').hidden, true);
    assert.equal(at('seq-scroll').hidden, false);
    assert.deepEqual(seqKinds(shown), ['user', 'tools', 'assistant', 'agent_stop', 'notice']);
    assert.equal(at('seq-mermaid').disabled, false);

    // "이전 더 보기"를 허브가 거절하면(400) 이유와 코드를 적고 더 읽을 것이 없게 합니다.
    const deep = env.makeApi();
    seed(deep);
    seedSeq(deep);
    const began = deep.now - 10 * 24 * HOUR;
    deep.server.sessions.get('s-wait').started_at = deep.iso(began);
    const refused = await openPage(env, deep, '#/s/s-wait');
    const here = (id) => refused.document.getElementById(id);
    assert.equal(here('seq-more').hidden, false);
    deep.server.activityRefusal = { status: 400, body: { error: 'before_recorded_history' } };
    here('seq-more').click();
    await settle();
    const why = here('seq-note');
    assert.equal(why.className, 'seq-note is-error');
    assert.equal(why.textContent,
      '앞 기간을 불러오지 못했습니다: 기록 시작보다 이른 기간입니다. 더 앞의 기록은 없습니다. (before_recorded_history)');
    assert.equal(why.querySelector('button'), null, '다시 읽어도 같은 답이므로 "다시 시도"가 없습니다');
    assert.equal(here('seq-more').hidden, true);
    assert.deepEqual(seqKinds(refused), ['user', 'tools', 'assistant', 'agent_stop', 'notice'], '그림은 그대로입니다');
  });

  await env.check('기록이 없으면 "이 범위에 대화 기록이 없습니다"를 적고 내려받기는 막힙니다', async () => {
    const quiet = env.makeApi();
    seed(quiet);
    const shown = await openPage(env, quiet, '#/s/s-cli');
    const at = (id) => shown.document.getElementById(id);
    assert.equal(at('seq-note').hidden, false);
    assert.equal(at('seq-note').textContent, '이 범위에 대화 기록이 없습니다');
    assert.equal(at('seq-note').className, 'seq-note');
    assert.equal(at('seq-scroll').hidden, true);
    assert.deepEqual(seqLines(shown), []);
    assert.deepEqual(seqLanes(shown), []);
    assert.equal(at('seq-mermaid').disabled, true);
    assert.equal(at('seq-more').hidden, true, '시작 시각(1시간 전)이 읽은 창 안에 있습니다');
    assert.equal(at('seq-expand').hidden, true);
    // 시작 시각이 읽은 창보다 앞이면 앞 기간을 볼 수 있다고 적습니다.
    quiet.server.sessions.get('s-sdk').started_at = quiet.iso(quiet.now - 40 * HOUR);
    shown.location.hash = '#/s/s-sdk';
    await settle();
    assert.equal(at('seq-note').textContent,
      '이 범위에 대화 기록이 없습니다 — "이전 더 보기"로 앞 기간을 볼 수 있습니다.');
    assert.equal(at('seq-more').hidden, false);
  });

  await env.check('"이전 N개 펼치기": 읽은 것 가운데 최근 50번의 주고받기만 보이고 나머지는 접힙니다', async () => {
    const busy = env.makeApi();
    seed(busy);
    const base = busy.now - 2 * HOUR;
    const items = [];
    for (let index = 0; index < 55; index += 1) {
      items.push(busy.activityItem('s-wait', 'user', base + index * 2 * MINUTE,
        { value: '주고받기 ' + index, seq: index * 2 + 1 }));
      items.push(busy.activityItem('s-wait', 'assistant', base + index * 2 * MINUTE + MINUTE,
        { seq: index * 2 + 2 }));
    }
    busy.server.activity.items = items;
    const shown = await openPage(env, busy, '#/s/s-wait');
    const at = (id) => shown.document.getElementById(id);
    const kinds = seqKinds(shown);
    assert.equal(kinds.length, 100);
    assert.deepEqual([kinds[0], kinds[1], kinds[98], kinds[99]], ['user', 'assistant', 'user', 'assistant']);
    assert.equal(seqPart(seqLines(shown)[0], 'cs-label'), '주고받기 5');
    assert.equal(at('seq-expand').hidden, false);
    assert.equal(at('seq-expand').textContent, '이전 5개 펼치기');
    // 두 번째 주고받기부터는 사용자 메시지 행 위에 구분선이 있습니다(첫 줄에는 없습니다).
    assert.equal(flowByClass(seqLines(shown)[0], 'cs-sep').length, 0);
    assert.equal(flowByClass(seqLines(shown)[2], 'cs-sep').length, 1);
    assert.equal(at('seq-more').hidden, true);
    at('seq-expand').click();
    assert.equal(seqKinds(shown).length, 110);
    assert.equal(seqPart(seqLines(shown)[0], 'cs-label'), '주고받기 0');
    assert.equal(at('seq-expand').hidden, true);
    assert.equal(seqPart(seqLines(shown)[0], 'cs-time'), flowClockOf(busy.now)(base));
  });

  await env.check('mermaid 내려받기: 보이는 행을 sequenceDiagram 글로 ccwatch-<id8>-<UTC 시각>.mmd에 내립니다', async () => {
    const downloads = [];
    const made = [];
    class FakeBlob {
      constructor(parts, options) {
        this.parts = parts;
        this.type = options.type;
      }
    }
    const fakeUrl = {
      createObjectURL: (blob) => {
        downloads.push(blob);
        return 'blob:ccwatch-1';
      },
      revokeObjectURL: (url) => downloads.push('revoked ' + url),
    };
    const saved = await openPage(env, api, '#/s/s-wait', { URL: fakeUrl, Blob: FakeBlob });
    const create = saved.document.createElement.bind(saved.document);
    saved.document.createElement = (tag) => {
      const node = create(tag);
      if (tag === 'a') made.push(node);
      return node;
    };
    const button = saved.document.getElementById('seq-mermaid');
    assert.equal(button.textContent, 'mermaid 내려받기');
    assert.equal(button.disabled, false);
    button.click();
    assert.equal(downloads.length, 1, 'Blob 주소는 바로 돌려주지 않습니다');
    assert.equal(downloads[0].type, 'text/plain;charset=utf-8');
    assert.equal(made.length, 1);
    assert.match(made[0].download, /^ccwatch-s-wait-\d{8}-\d{6}\.mmd$/);
    assert.equal(made[0].href, 'blob:ccwatch-1');
    assert.ok(!saved.document.body.childNodes.includes(made[0]), '링크는 누른 뒤 치워집니다');
    assert.equal(downloads[0].parts[0], [
      'sequenceDiagram',
      'participant U as 사용자',
      'participant S as 입력 대기 세션',
      'participant A1 as Explore',
      'U->>S: 빌드해 줘',
      'Note right of S: 도구 3회 · Read, Bash',
      'S->>U: 응답 · 2분 13초',
      'A1-->>S: 끝',
      'S->>U: 알림 · 권한이 필요합니다',
      '',
    ].join('\n'));
    await settle(1100);
    assert.equal(downloads[1], 'revoked blob:ccwatch-1');
  });

  await env.check('첫 그림은 살아 있는 세션이면 맨 아래(가장 최근)에, 끝난 세션은 끝난 시각까지 읽고 위에 맞춥니다', async () => {
    const alive = env.makeApi();
    seed(alive);
    seedSeq(alive);
    alive.server.activityDelayMs = 40;
    const live = env.boot(env.script, env.html, '#/s/s-wait', alive);
    await settle(15);
    const liveBox = live.document.getElementById('seq-scroll');
    assert.equal(live.document.getElementById('seq-note').textContent, '대화 흐름을 불러오는 중입니다.');
    liveBox.clientHeight = 200;
    liveBox.scrollHeight = 1000;
    liveBox.scrollTop = 0;
    await settle(120);
    assert.deepEqual(seqKinds(live), ['user', 'tools', 'assistant', 'agent_stop', 'notice']);
    assert.equal(liveBox.scrollTop, 1000, '맨 아래에서 시작합니다');

    const done = env.makeApi();
    seed(done);
    done.server.activityDelayMs = 40;
    const endAt = done.now - MINUTE;
    done.server.activity.items = [
      done.activityItem('s-ended', 'user', endAt - MINUTE, { value: '마지막 프롬프트', seq: 1 }),
      done.activityItem('s-ended', 'session_end', endAt - SECOND, { value: 'exit', seq: 2 }),
    ];
    const ended = env.boot(env.script, env.html, '#/s/s-ended', done);
    await settle(15);
    const endBox = ended.document.getElementById('seq-scroll');
    endBox.clientHeight = 200;
    endBox.scrollHeight = 1000;
    endBox.scrollTop = 0;
    await settle(120);
    assert.deepEqual(seqKinds(ended), ['user', 'session_end']);
    assert.equal(seqPart(seqLines(ended)[1], 'cs-label'), '세션 끝 · exit');
    assert.equal(seqSpan(seqCalls(done)[0]).to, endAt, '끝난 시각까지 읽습니다');
    assert.equal(endBox.scrollTop, 0, '위에서 시작합니다');
  });

  await env.check('읽는 사이 다른 세션을 열면 늦게 온 응답은 버리고 앞 세션의 그림을 남기지 않습니다', async () => {
    const slow = env.makeApi();
    seed(slow);
    seedSeq(slow);
    slow.server.activityDelayMs = 60;
    const shown = env.boot(env.script, env.html, '#/s/s-wait', slow);
    await settle(15);
    shown.location.hash = '#/s/s-cli';
    await settle(220);
    assert.equal(shown.document.getElementById('seq-note').textContent, '이 범위에 대화 기록이 없습니다');
    assert.deepEqual(seqLines(shown), []);
    assert.deepEqual(seqLanes(shown), []);
    assert.deepEqual([...new Set(seqCalls(slow).map((url) => seqSpan(url).session))], ['s-wait', 's-cli']);
  });

  await env.check('SSE reset·다시 접속·탭이 다시 보이면 놓쳤을 수 있는 최근 하루를 다시 읽습니다. 못 읽으면 그림은 그대로 둡니다', async () => {
    const sync = env.makeApi();
    seed(sync);
    seedSeq(sync);
    const shown = await openPage(env, sync, '#/s/s-wait');
    const at = (id) => shown.document.getElementById(id);
    const kinds = () => ['user', 'tools', 'assistant', 'agent_stop', 'notice'];
    const reads = () => seqCalls(sync).length;
    const before = reads();
    // 같은 항목이 다시 와도 겹치지 않습니다.
    shown.live().emit('reset', {});
    await settle();
    assert.equal(reads(), before + 1);
    shown.live().onopen();
    await settle();
    assert.equal(reads(), before + 2);
    // 탭이 숨겨진 동안에는 읽지 않고 다시 보이면 한 번 읽습니다.
    shown.document.hidden = true;
    shown.document.dispatchEvent('visibilitychange');
    await settle();
    assert.equal(reads(), before + 2);
    shown.document.hidden = false;
    shown.document.dispatchEvent('visibilitychange');
    await settle();
    assert.equal(reads(), before + 3);
    assert.deepEqual(seqKinds(shown), kinds());
    // 읽는 동안 신호가 연달아 오면 끝난 뒤 한 번만 더 읽습니다.
    sync.server.activityDelayMs = 30;
    const seen = reads();
    shown.live().emit('reset', {});
    shown.live().emit('reset', {});
    await settle(130);
    assert.equal(reads(), seen + 2);
    sync.server.activityDelayMs = 0;
    // 다시 읽다가 실패하면 그림은 그대로 두고 그 사실만 알립니다. "다시 시도"는 최근 하루를
    // 다시 읽습니다(앞 기간이 아닙니다).
    sync.server.activityRefusal = { status: 500, body: { error: 'internal error' } };
    shown.live().emit('reset', {});
    await settle();
    assert.equal(at('seq-note').textContent, '최근 활동을 다시 읽지 못했습니다 (internal error)다시 시도');
    assert.deepEqual(seqKinds(shown), kinds());
    sync.server.activityRefusal = null;
    const failed = reads();
    at('seq-note').querySelector('button').click();
    await settle();
    assert.equal(reads(), failed + 1);
    assert.ok(Math.abs(seqSpan(seqCalls(sync).at(-1)).to - Date.now()) < 5000, '끝이 지금인 창입니다');
    assert.equal(at('seq-note').hidden, true);
    // 목록으로 돌아가면 읽지 않습니다.
    shown.location.hash = '#/';
    await settle();
    const left = reads();
    shown.live().emit('reset', {});
    shown.live().emit('activity', sync.activityItem('s-wait', 'user', Date.now(), { value: 'x', seq: 99 }));
    await settle();
    assert.equal(reads(), left);
  });

  await env.check('대화 흐름의 조판: 색은 흐름 그림의 표식 색 변수를 쓰고 좁은 화면에서도 화면 안에 듭니다 (배치 모형)', () => {
    const layout = createLayout(env.html, page.document);
    for (const [selector, variable] of [
      ['.cs-k-user', '--flow-user'], ['.cs-k-assistant', '--flow-assistant'],
      ['.cs-k-notice', '--flow-notice'], ['.cs-k-approval', '--flow-notice'],
      ['.cs-k-error', '--error'],
    ]) {
      assert.ok(layout.hasDeclaration(selector, '--c', 'var(' + variable + ')', false), selector);
    }
    assert.ok(layout.hasDeclaration('.cs-arrow', 'stroke', 'var(--c)', false));
    assert.ok(layout.hasDeclaration('.cs-head.is-solid', 'fill', 'var(--c)', false));
    // 머리글은 용기 위에 붙어 있고 용기는 세로로만 제한 높이를 가집니다(가로로는 스크롤).
    assert.ok(layout.hasDeclaration('.seq-scroll', 'overflow', 'auto', false));
    assert.ok(layout.hasDeclaration('.seq-head', 'position', 'sticky', false));
    assert.ok(layout.hasDeclaration('.seq-note', 'overflow-wrap', 'anywhere', false));
    assert.ok(layout.hasDeclaration('.btn', 'min-height', '44px', true));
    // 360px 화면에서 제목·단추·안내 줄이 본문 안에 듭니다.
    for (const id of ['seq-title', 'seq-expand', 'seq-more', 'seq-mermaid', 'seq-note', 'seq-scroll']) {
      const need = layout.forced(element(id), layout.rootCtx).min;
      assert.ok(need <= layout.contentWidth, `${id} needs ${need}px`);
    }
    const errored = createLayout(env.html, page.document);
    const note = element('seq-note');
    const before = [note.hidden, note.className, note.childNodes.length];
    note.hidden = false;
    note.className = 'seq-note is-error';
    note.replaceChildren(note.ownerDocument.createElement('span'), note.ownerDocument.createElement('button'));
    note.childNodes[0].textContent = '앞 기간을 불러오지 못했습니다: 기록 시작보다 이른 기간입니다. (before_recorded_history)';
    note.childNodes[1].className = 'btn';
    note.childNodes[1].textContent = '다시 시도';
    const need = errored.forced(note, errored.rootCtx).min;
    note.replaceChildren();
    note.hidden = before[0];
    note.className = before[1];
    assert.ok(need <= errored.contentWidth, `seq-note (error) needs ${need}px`);
  });
}

// ---- 토큰 사용량 (M8 2단계): 순수 블록 `UsageModel` ----

const DAY_MS = 24 * HOUR;

// 누계입니다. `total`은 네 부분의 합이고 사고(`thinking`)는 출력의 일부입니다.
function countersOf(input, output, cacheCreation, cacheRead, thinking, messages) {
  return {
    input,
    output,
    cache_creation: cacheCreation,
    cache_read: cacheRead,
    thinking,
    messages,
    total: input + output + cacheCreation + cacheRead,
  };
}

// 표의 행들을 열쇠→칸 글의 사전으로 옮깁니다.
function tableCells(table) {
  return table.rows.map((row) => {
    const cells = {};
    table.columns.forEach((column, at) => {
      cells[column.key] = row.cells[at];
    });
    return cells;
  });
}

async function usageModelScenario(env) {
  const model = env.usageModel;

  await env.check('UsageModel: 천 단위 구분과 K·M·B 줄임은 허브 그림의 눈금 글자와 같은 값입니다', () => {
    // 허브 `map::svg_usage`의 시험(`numbers_are_grouped_and_abbreviated`)과 같은 표입니다.
    for (const [n, grouped, short] of [
      [0, '0', '0'], [7, '7', '7'], [999, '999', '999'],
      [1000, '1,000', '1K'], [1024, '1,024', '1K'], [1234, '1,234', '1.2K'],
      [12345, '12,345', '12.3K'], [123456, '123,456', '123.5K'],
      [999949, '999,949', '999.9K'], [999950, '999,950', '1M'],
      [1000000, '1,000,000', '1M'], [1234567, '1,234,567', '1.2M'],
      [12345678, '12,345,678', '12.3M'], [123456789, '123,456,789', '123.5M'],
      [999999999, '999,999,999', '1B'], [1234567890, '1,234,567,890', '1.2B'],
      [999949999999, '999,949,999,999', '999.9B'],
      [1234567890123, '1,234,567,890,123', '1,234.6B'],
    ]) {
      assert.equal(model.group(n), grouped, `group ${n}`);
      assert.equal(model.compact(n), short, `compact ${n}`);
    }
    // 음수·글자·없는 값은 0이고 소수는 버립니다.
    for (const odd of [-5, 'x', undefined, null, NaN]) {
      assert.equal(model.group(odd), '0', String(odd));
      assert.equal(model.compact(odd), '0', String(odd));
    }
    assert.equal(model.group(12.9), '12');
    assert.equal(model.parts.map((part) => part.key).join(','), 'input,cache_creation,cache_read,output');
    assert.equal(model.parts.map((part) => part.label).join(','), '입력,캐시 생성,캐시 읽기,출력');
    assert.equal(model.sessionsShown, 20);
    assert.equal(model.maxMs, 400 * DAY_MS);
  });

  await env.check('UsageModel: 표는 묶는 기준마다 이름 열이 다르고 모델 옆에는 제공자가 옵니다', () => {
    const rows = {
      provider: [
        { provider: 'Anthropic', ...countersOf(1, 2, 3, 4, 1, 1) },
        { provider: '기타', ...countersOf(8, 0, 0, 0, 0, 1) },
      ],
      model: [
        { model: 'claude-opus-5-5', provider: 'Anthropic', ...countersOf(1, 2, 3, 4, 1, 1) },
        { model: 'mixtral', provider: '기타', ...countersOf(8, 0, 0, 0, 0, 1) },
      ],
      host: [{ host: 'mac-b', ...countersOf(5, 0, 0, 0, 0, 2) }],
      day: [{ day: '2026-12-11', ...countersOf(5, 0, 0, 0, 0, 2) }],
      session: [
        { host: 'mac-b', session_id: 'caafa479-2eb5-46ea-a355-7cb7625fe2e2', known: true, ...countersOf(9, 0, 0, 0, 0, 1) },
        { host: 'mac-c', session_id: '0f0f0f0f-1111-4222-8333-444444444444', known: false, ...countersOf(1, 0, 0, 0, 0, 1) },
      ],
    };
    const labels = (table) => table.columns.map((column) => column.label);
    const texts = (table) => table.rows.map((row) => row.cells.map((cell) => cell.text));
    const numbers = ['입력', '캐시 생성', '캐시 읽기', '출력', '사고', '응답 수', '합계'];
    const provider = model.table({ group: 'provider', groups: rows.provider });
    assert.deepEqual(labels(provider), ['제공자'].concat(numbers));
    assert.deepEqual(texts(provider), [
      ['Anthropic', '1', '3', '4', '2', '1', '1', '10'],
      ['기타', '8', '0', '0', '0', '0', '1', '8'],
    ]);
    const byModel = model.table({ group: 'model', groups: rows.model });
    assert.deepEqual(labels(byModel), ['제공자', '모델'].concat(numbers), '모델 옆에 제공자');
    assert.deepEqual(texts(byModel)[0], ['Anthropic', 'claude-opus-5-5', '1', '3', '4', '2', '1', '1', '10']);
    assert.deepEqual(texts(byModel)[1].slice(0, 2), ['기타', 'mixtral']);
    // 제공자를 모르는 모델 행은 빈 글자입니다.
    const bare = model.table({ group: 'model', groups: [{ model: 'x', ...countersOf(1, 0, 0, 0, 0, 1) }] });
    assert.deepEqual(texts(bare), [['', 'x', '1', '0', '0', '0', '0', '1', '1']]);
    assert.deepEqual(labels(model.table({ group: 'host', groups: rows.host })), ['기기'].concat(numbers));
    assert.deepEqual(labels(model.table({ group: 'day', groups: rows.day })), ['날짜'].concat(numbers));
    // 이름 열은 긴 글을 꺾고(사용자와 모델이 쓴 글) 숫자 열은 꺾지 않습니다.
    const cells = tableCells(byModel)[0];
    assert.equal(cells.provider.wrap, true);
    assert.equal(cells.model.wrap, true);
    assert.equal(cells.input.wrap, false);
    assert.equal(cells.input.num, true);
    assert.equal(cells.provider.num, false);
    assert.equal(cells.total.strong, true);
    // 숫자 칸은 천 단위 구분입니다.
    const big = model.table({ group: 'host', groups: [{ host: 'h', ...countersOf(1234567, 0, 0, 0, 0, 3) }] });
    assert.equal(tableCells(big)[0].input.text, '1,234,567');
    assert.equal(tableCells(big)[0].total.text, '1,234,567');
    // 응답이 없거나 모양이 다르면 빈 표입니다(기준은 제공자).
    const none = model.table(null);
    assert.deepEqual(labels(none), ['제공자'].concat(numbers));
    assert.deepEqual(none.rows, []);
    assert.equal(model.table({ group: 'hour', groups: [] }).group, 'provider');
    assert.deepEqual(model.table({ group: 'model' }).rows, []);
  });

  await env.check('UsageModel: 세션으로 묶으면 합계가 큰 20개만 보이고 hub가 모르는 세션은 링크가 아닙니다', () => {
    const groups = Array.from({ length: 25 }, (_, at) => ({
      host: 'mac-b',
      session_id: 's' + String(at).padStart(2, '0') + '-0000-0000-0000-000000000000',
      known: at % 2 === 0,
      ...countersOf(100 - at, 0, 0, 0, 0, 1),
    }));
    const table = model.table({ group: 'session', groups });
    assert.deepEqual(table.columns.map((column) => column.label).slice(0, 2), ['기기', '세션']);
    assert.equal(table.rows.length, 20);
    assert.equal(table.hidden, 5, '남은 다섯은 안내에 적을 수 있습니다');
    const cells = tableCells(table);
    assert.equal(cells[0].session.text, 's00-0000');
    assert.equal(cells[0].session.href, '#/s/s00-0000-0000-0000-000000000000');
    assert.equal(cells[0].session.dim, false);
    assert.equal(cells[0].session.title, 's00-0000-0000-0000-000000000000', '설명에 전체 id');
    // hub가 모르는 세션(채우기로만 들어온 세션)은 링크 없이 그 사실을 적습니다.
    assert.equal(cells[1].session.text, 's01-0000 (hub에 없는 세션)');
    assert.equal(cells[1].session.href, '');
    assert.equal(cells[1].session.dim, true);
    // 세션 id에 주소 특수 문자가 있어도 percent 표기합니다.
    const odd = model.table({
      group: 'session',
      groups: [{ host: 'h', session_id: 'a/b?c#d', known: true, ...countersOf(1, 0, 0, 0, 0, 1) }],
    });
    assert.equal(tableCells(odd)[0].session.href, '#/s/a%2Fb%3Fc%23d');
    // 20개 이하면 `hidden`은 0입니다.
    assert.equal(model.table({ group: 'session', groups: groups.slice(0, 20) }).hidden, 0);
  });

  await env.check('UsageModel: 합계 칸은 합계·네 부분·사고·응답 수이고 캐시 읽기를 숨기면 합계에서 뺍니다', () => {
    const total = countersOf(1200000, 8000, 210000, 6100000, 2840, 17);
    const shown = model.tiles(total, false);
    assert.deepEqual(shown.map((tile) => [tile.key, tile.label, tile.text]), [
      ['total', '합계', '7.5M'], ['input', '입력', '1.2M'], ['cache_creation', '캐시 생성', '210K'],
      ['cache_read', '캐시 읽기', '6.1M'], ['output', '출력', '8K'],
      ['thinking', '사고', '2.8K'], ['messages', '응답 수', '17'],
    ]);
    assert.deepEqual(shown.map((tile) => tile.dim), [false, false, false, false, false, false, false]);
    assert.equal(shown[0].full, '7,518,000');
    assert.equal(shown[4].full, '8,000');
    assert.deepEqual(shown.filter((tile) => tile.note).map((tile) => tile.note), ['출력에 포함']);
    const hidden = model.tiles(total, true);
    assert.equal(hidden[0].text, '1.4M', '합계 1,418,000');
    assert.equal(hidden[0].full, '1,418,000');
    assert.deepEqual(hidden.map((tile) => tile.dim), [false, false, false, true, false, false, false]);
    assert.deepEqual(hidden.slice(1).map((tile) => tile.text), shown.slice(1).map((tile) => tile.text),
      '부분 칸의 숫자는 그대로입니다(흐리게 보일 뿐입니다)');
    // 응답이 없으면 모두 0입니다.
    assert.deepEqual(model.tiles(null, false).map((tile) => tile.text), ['0', '0', '0', '0', '0', '0', '0']);
    assert.equal(model.total(total, false), 7518000);
    assert.equal(model.total(total, true), 1418000);
    assert.equal(model.total(undefined, true), 0);
  });

  await env.check('UsageModel: 목록의 토큰 열은 줄임 표기이고 설명은 네 부분·사고·모델별 내역입니다', () => {
    const usage = {
      models: [
        { model: 'claude-opus-5-5', provider: 'Anthropic', ...countersOf(12, 3401, 49033, 841736, 2840, 17) },
        { model: 'glm-5.4', provider: 'Z.ai', ...countersOf(700, 20, 30, 40, 10, 2) },
      ],
      ...countersOf(712, 3421, 49063, 841776, 2850, 19),
    };
    // 열은 줄임 표기(712+3,421+49,063+841,776 = 894,972)이고 설명은 천 단위 구분입니다.
    assert.equal(model.cell(usage), '895K');
    assert.equal(model.tip(usage), [
      '입력 712',
      '캐시 생성 49,063',
      '캐시 읽기 841,776',
      '출력 3,421',
      '사고 2,850 (출력에 포함)',
      'Anthropic · claude-opus-5-5: 894.2K',
      'Z.ai · glm-5.4: 790',
    ].join('\n'));
    // 제공자가 없는 모델 행(옛 허브)은 모델 이름만 적습니다.
    const bare = { models: [{ model: 'x', ...countersOf(1000, 0, 0, 0, 0, 1) }], ...countersOf(1000, 0, 0, 0, 0, 1) };
    assert.equal(model.tip(bare).split('\n').at(-1), 'x: 1K');
    // 사용량이 없는 세션은 대시입니다.
    assert.equal(model.cell(null), '—');
    assert.equal(model.cell(undefined), '—');
  });

  await env.check('UsageModel: 주소 조각과 요청의 질의는 기간·기준·걸러내기를 같은 차례로 적습니다', () => {
    const now = Date.UTC(2026, 11, 11, 12, 0, 0);
    const tab = model.parse(
      'from=2026-12-01T00:00:00.000Z&to=2026-12-11T00:00:00.000Z&group=model&provider=Z.ai&host=mac-c&hide=1', now);
    assert.deepEqual(tab, {
      from: '2026-12-01T00:00:00.000Z', to: '2026-12-11T00:00:00.000Z',
      group: 'model', provider: 'Z.ai', host: 'mac-c', hide: true,
    });
    // 주소에는 숨김이 남지만 표의 요청에는 없습니다(허브가 모르는 매개변수입니다).
    assert.equal(model.hash(tab),
      '#/usage?from=2026-12-01T00%3A00%3A00.000Z&to=2026-12-11T00%3A00%3A00.000Z&group=model&provider=Z.ai&host=mac-c&hide=1');
    assert.equal(model.query(tab),
      'from=2026-12-01T00%3A00%3A00.000Z&to=2026-12-11T00%3A00%3A00.000Z&group=model&provider=Z.ai&host=mac-c');
    // 그림의 요청은 묶는 기준 대신 깃발을 싣습니다.
    assert.equal(model.pictureQuery(tab, { hide: true }),
      'from=2026-12-01T00%3A00%3A00.000Z&to=2026-12-11T00%3A00%3A00.000Z&provider=Z.ai&host=mac-c&hide_cache_read=1');
    assert.equal(model.pictureQuery(tab, {}),
      'from=2026-12-01T00%3A00%3A00.000Z&to=2026-12-11T00%3A00%3A00.000Z&provider=Z.ai&host=mac-c');
    const plain = Object.assign({}, tab, { provider: '', host: '' });
    assert.equal(model.pictureQuery(plain, { hide: true, download: true }),
      'from=2026-12-01T00%3A00%3A00.000Z&to=2026-12-11T00%3A00%3A00.000Z&hide_cache_read=1&download=1');
    assert.equal(model.pictureQuery(plain, { hourly: true, download: true }),
      'from=2026-12-01T00%3A00%3A00.000Z&to=2026-12-11T00%3A00%3A00.000Z&hourly=1&download=1');
    // 세션 상세의 그림은 세션 id만 싣습니다. 기간과 막대의 단위는 적지 않습니다. 허브가
    // 그 세션의 처음·마지막 묶음으로 정합니다(페이지가 세션 JSON의 `started_at`으로
    // 정하면 오프라인에서 작업한 뒤 나중에 보낸 세션은 그림이 비게 됩니다).
    assert.equal(model.sessionQuery('a/b?c', false), 'session=a%2Fb%3Fc');
    assert.equal(model.sessionQuery('s1', true), 'session=s1&download=1');
    assert.equal(model.sessionQuery('s1', false).includes('download'), false);
    // 걸러내기 값은 percent 표기로 돌아옵니다.
    const odd = model.parse('from=2026-12-01T00:00:00.000Z&to=2026-12-11T00:00:00.000Z&provider=%EA%B8%B0%ED%83%80', now);
    assert.equal(odd.provider, '기타');
    assert.ok(model.query(odd).endsWith('&provider=%EA%B8%B0%ED%83%80'));
  });

  await env.check('UsageModel: 주소의 기간은 없거나 쓸 수 없으면 끝에서 30일이고 모르는 기준은 제공자입니다', () => {
    const now = Date.UTC(2026, 11, 11, 12, 0, 0);
    const iso = (ms) => new Date(ms).toISOString();
    const fresh = model.parse('', now);
    assert.deepEqual(fresh, { from: iso(now - 30 * DAY_MS), to: iso(now), group: 'provider', provider: '', host: '', hide: false });
    assert.deepEqual(model.parse(undefined, now), fresh);
    // 거꾸로 된 기간·400일 초과·읽을 수 없는 시작: 끝은 지키고 시작은 끝에서 30일.
    for (const query of [
      'from=2026-12-12T00:00:00.000Z&to=2026-12-11T00:00:00.000Z',
      'from=2025-01-01T00:00:00.000Z&to=2026-12-11T00:00:00.000Z',
      'from=soon&to=2026-12-11T00:00:00.000Z',
      'to=2026-12-11T00:00:00.000Z',
      'from=2026-12-11T00:00:00.000Z&to=2026-12-11T00:00:00.000Z',
    ]) {
      const tab = model.parse(query, now);
      assert.equal(tab.to, '2026-12-11T00:00:00.000Z', query);
      assert.equal(tab.from, '2026-11-11T00:00:00.000Z', query);
    }
    // 정확히 400일은 받습니다(2025-11-06 12시부터 2026-12-11 12시까지).
    const edge = model.parse('from=2025-11-06T12:00:00.000Z&to=2026-12-11T12:00:00.000Z', now);
    assert.equal(edge.from, '2025-11-06T12:00:00.000Z');
    // 끝을 읽을 수 없으면 지금입니다.
    const junk = model.parse('from=2026-12-01T00:00:00.000Z&to=yesterday&group=hour&hide=1', now);
    assert.equal(junk.to, iso(now));
    assert.equal(junk.from, iso(now - 30 * DAY_MS));
    assert.equal(junk.group, 'provider');
    assert.equal(junk.hide, true, '숨김은 기간과 상관없이 남습니다');
    assert.equal(model.parse('hide=0', now).hide, false);
    assert.equal(model.parse('hide=true', now).hide, false);
    for (const group of ['provider', 'model', 'host', 'day', 'session']) {
      assert.equal(model.parse('group=' + group, now).group, group);
    }
  });

  await env.check('UsageModel: 빠른 선택은 오늘(자정부터)·7일·30일이고 켜진 단추는 지금으로 끝나는 기간에만 켜집니다', () => {
    const noon = new Date(2026, 11, 11, 12, 34, 56).getTime();
    const iso = (ms) => new Date(ms).toISOString();
    const today = model.range('today', noon);
    assert.equal(today.to, noon);
    assert.equal(today.from, new Date(2026, 11, 11, 0, 0, 0, 0).getTime(), '브라우저 시간대의 자정');
    assert.equal(model.range('7', noon).from, noon - 7 * DAY_MS);
    assert.equal(model.range('30', noon).from, noon - 30 * DAY_MS);
    const tab = (from, to) => ({ from: iso(from), to: iso(to), group: 'provider', provider: '', host: '', hide: false });
    assert.equal(model.quick(tab(today.from, noon), noon), 'today');
    assert.equal(model.quick(tab(noon - 7 * DAY_MS, noon), noon), '7');
    assert.equal(model.quick(tab(noon - 30 * DAY_MS, noon), noon), '30');
    // 직접 입력한 기간과 지난 기간에는 켜진 단추가 없습니다.
    assert.equal(model.quick(tab(noon - 3 * DAY_MS, noon), noon), '');
    assert.equal(model.quick(tab(noon - 7 * DAY_MS + 5000, noon), noon), '');
    assert.equal(model.quick(tab(noon - 8 * DAY_MS, noon - DAY_MS), noon), '', '끝이 지난 기간');
    assert.equal(model.quick(tab(today.from, noon), noon + 2 * MINUTE), '', '2분 뒤에는 더는 지금이 아닙니다');
    assert.equal(model.quick(Object.assign({}, tab(noon, noon), { from: '', to: '' }), noon), '', '읽을 수 없는 기간');
    // 지금으로 끝나는 기간은 1분 안까지 "지금"입니다.
    assert.equal(model.quick(tab(noon - 7 * DAY_MS, noon), noon + 59 * 1000), '7');
    // 기간이 이틀 이하이면 그림을 1시간 막대로 그립니다("오늘"이 날짜 막대이면 막대가
    // 하나뿐입니다). 이틀을 넘으면 하루 막대입니다.
    assert.equal(model.hourlyMaxMs, 48 * HOUR);
    assert.equal(model.hourly(tab(noon - DAY_MS, noon)), true);
    assert.equal(model.hourly(tab(noon - 48 * HOUR, noon)), true, '정확히 이틀');
    assert.equal(model.hourly(tab(noon - 48 * HOUR - 1000, noon)), false);
    assert.equal(model.hourly(tab(noon - 7 * DAY_MS, noon)), false);
    assert.equal(model.hourly(Object.assign({}, tab(noon, noon), { from: '', to: '' })), false);
  });

  await env.check('UsageModel: 세션 상세 그림의 기간과 막대 단위는 허브가 정하므로 페이지에 그 계산이 없습니다', () => {
    // 기기가 허브에 닿지 않은 채 작업한 뒤 나중에 보낸 세션을 흉내 냅니다. 묶음이 세션
    // JSON의 `started_at`(허브가 세션을 처음 알게 된 시각)보다 앞서 있습니다. 페이지가
    // 기간을 정하면 그림이 비게 되므로 기간을 보내지 않고 허브의 답을 그대로 놓습니다.
    const offline = env.makeApi();
    const rows = [
      offline.usageRow('s-off', 'glm-5.4', offline.now - 30 * HOUR, { input: 5000 }),
      offline.usageRow('s-off', 'glm-5.4', offline.now - 29 * HOUR, { input: 1000 }),
      offline.usageRow('s-off', '<synthetic>', offline.now - 40 * HOUR, { messages: 2 }),
    ];
    offline.server.usageRows = rows;
    offline.server.sessions.set('s-off', offline.row('s-off', { started_at: offline.iso(offline.now - HOUR) }));
    // 허브(가짜)의 기간: 처음 묶음(30시간 전)부터 마지막 묶음(29시간 전)의 한 시간 뒤까지.
    const span = offline.usageSpan('session=s-off');
    assert.equal(new Date(span.from).toISOString(), rows[0].bucket);
    assert.equal(span.to - span.from, 2 * HOUR);
    // 묶음이 없는 세션은 끝에서 30일입니다.
    const none = offline.usageSpan('session=nobody');
    assert.equal(none.to - none.from, 30 * DAY_MS);
  });
}

// ---- 토큰 사용량 (M8 2단계): `#/usage` 탭·목록의 열·상세의 부분 ----

// 사용량 시험용 묶음들입니다: 세션, 모델, 지금부터 몇 시간 전, (입력, 출력, 캐시
// 생성, 캐시 읽기, 사고, 응답 수), 기기. 묶음은 UTC 정시입니다.
const USAGE_ROWS = [
  ['s-wait', 'claude-sonnet-5-5', 2, [1200000, 8000, 210000, 6100000, 2840, 17], 'mac-b'],
  ['s-wait', 'glm-5.4', 25, [300000, 2000, 45000, 1500000, 100, 4], 'mac-b'],
  ['s-cli', 'qwen3-coder', 72, [2400000, 31000, 380000, 12900000, 5000, 22], 'mac-b'],
  ['s-mac-c', 'claude-opus-5-5', 144, [9000000, 120000, 1100000, 400000000, 9000, 130], 'mac-c'],
  // 40일 전이라 기본 기간(30일)과 7일 밖입니다.
  ['s-wait', 'claude-sonnet-5-5', 960, [100, 1, 1, 1, 1, 1], 'mac-b'],
];

function seedUsage(api) {
  const counters = (values) => ({
    input: values[0], output: values[1], cache_creation: values[2], cache_read: values[3],
    thinking: values[4], messages: values[5],
  });
  const rows = USAGE_ROWS.map(([session, modelName, hoursAgo, values, host]) =>
    api.usageRow(session, modelName, api.now - hoursAgo * HOUR, Object.assign({ host }, counters(values))));
  // Claude Code의 내부 자리표시자 `<synthetic>`도 저장돼 있습니다(토큰이 모두 0).
  // 읽기에서 빠지므로 세션 JSON의 합계에도 없습니다.
  rows.push(api.usageRow('s-wait', '<synthetic>', api.now - HOUR, { host: 'mac-b', messages: 3 }));
  api.server.usageRows = rows;
  const usageFor = (session) => api.usageOf(
    rows.filter((row) => row.session_id === session && row.model !== '<synthetic>').map((row) => [row.model, row]));
  for (const session of ['s-wait', 's-cli', 's-mac-c']) {
    api.server.sessions.get(session).usage = usageFor(session);
  }
}

// 사용량 요청 주소의 매개변수입니다.
function usageParams(url) {
  return new URLSearchParams(String(url).split('?')[1] || '');
}

async function usageScenario(env) {
  const api = env.makeApi();
  seed(api);
  seedUsage(api);
  const page = await openPage(env, api, '#/usage');
  const view = readers(page);
  const element = (id) => page.document.getElementById(id);
  const change = view.change;
  const urlsOf = (prefix) => api.calls.map((call) => call.url).filter((url) => url.startsWith(prefix));
  const jsonCalls = () => urlsOf('/api/v1/usage?');
  const svgCalls = () => urlsOf('/api/v1/usage.svg?');
  const picture = (id) => element(id).childNodes.find((node) => node.nodeType === 1) || null;
  // 가짜 그림의 글들입니다. 첫 글은 받은 질의이고 나머지는 범례(부분의 열쇠)입니다.
  const pictureTexts = (id) => {
    const root = picture(id);
    return root ? root.getElementsByTagName('text').map((node) => node.textContent) : [];
  };
  const tiles = () => view.kids(element('usage-totals')).map((node) => ({
    text: node.querySelector('.n').textContent,
    label: node.querySelector('.l').textContent,
    title: node.title,
    dim: node.className.split(/\s+/).includes('is-dim'),
    swatch: node.querySelector('.sw') ? node.querySelector('.sw').className : '',
  }));
  const table = (headId, bodyId) => ({
    head: view.kids(element(headId)).flatMap((tr) => view.kids(tr).map(view.text)),
    rows: view.kids(element(bodyId)).map((tr) => view.kids(tr).map(view.text)),
  });
  const hashParams = () => new URLSearchParams(page.location.hash.split('?')[1]);
  const headers = ['입력', '캐시 생성', '캐시 읽기', '출력', '사고', '응답 수', '합계'];

  await env.check('#/usage 는 사용량 탭을 열고 표·그림·선택 상자를 함께 읽습니다', () => {
    assert.equal(element('usage-view').hidden, false);
    for (const id of ['list-view', 'map-view', 'tl-view', 'flow-view', 'detail-view']) {
      assert.equal(element(id).hidden, true, id);
    }
    assert.equal(element('view-usage').getAttribute('aria-current'), 'page');
    assert.equal(element('view-list').getAttribute('aria-current'), null);
    assert.equal(element('view-timeline').getAttribute('aria-current'), null);
    assert.equal(element('back').hidden, true);
    // 기본은 지금부터 30일·제공자별입니다. 주소에 남고 방문 기록의 새 항목이 아닙니다.
    const params = hashParams();
    assert.ok(page.location.hash.startsWith('#/usage?from='), page.location.hash);
    assert.ok(Math.abs(Date.parse(params.get('to')) - Date.parse(params.get('from')) - 30 * DAY_MS) < 2000);
    assert.equal(params.get('group'), 'provider');
    assert.equal(params.has('hide'), false);
    assert.equal(page.historyCalls.at(-1), page.location.hash);
    // 요청은 표·그림·선택 상자용 둘(제공자·기기, 걸러내기 없음)입니다.
    const json = jsonCalls();
    assert.equal(json.length, 3, json.join('\n'));
    assert.deepEqual(json.map((url) => usageParams(url).get('group')), ['provider', 'provider', 'host']);
    assert.ok(json.every((url) => !usageParams(url).has('provider') && !usageParams(url).has('host')));
    assert.ok(json.every((url) => usageParams(url).get('from') === params.get('from')));
    assert.equal(svgCalls().length, 1);
    const asked = usageParams(svgCalls()[0]);
    assert.equal(asked.get('from'), params.get('from'));
    assert.equal(asked.get('to'), params.get('to'));
    assert.equal(asked.has('group'), false, '그림은 묶는 기준을 보지 않습니다');
    assert.equal(asked.has('hide_cache_read'), false, '기본은 캐시 읽기 보임');
    assert.equal(asked.has('hourly'), false, '30일은 하루 막대입니다');
    // 그림은 맵·타임라인과 같은 방식으로 문서 안에 들어 있습니다.
    const root = picture('usage-scroll');
    assert.ok(root, 'a picture is in the document');
    assert.equal(root.nodeName, 'svg');
    assert.equal(root.getAttribute('class'), 'ccwus');
    assert.match(pictureTexts('usage-scroll')[0], /^query=from=/);
    assert.equal(element('usage-range-30d').getAttribute('aria-pressed'), 'true');
  });

  element('usage-range-7d').click();
  await settle();

  await env.check('빠른 선택(7일)은 지금부터 7일 전까지이고 주소·단추·입력 상자가 따라갑니다', () => {
    const params = hashParams();
    const to = Date.parse(params.get('to'));
    const from = Date.parse(params.get('from'));
    assert.ok(Math.abs(to - Date.now()) < 5000, '끝은 지금');
    assert.ok(Math.abs(to - from - 7 * DAY_MS) < 2000, '길이는 7일');
    assert.equal(element('usage-range-7d').getAttribute('aria-pressed'), 'true');
    assert.equal(element('usage-range-30d').getAttribute('aria-pressed'), 'false');
    assert.equal(element('usage-range-today').getAttribute('aria-pressed'), 'false');
    assert.equal(element('usage-from').value, localInput(from));
    assert.equal(element('usage-to').value, localInput(to));
    // 기간이 바뀌었으니 표·그림·선택 상자를 다시 읽습니다.
    assert.equal(jsonCalls().length, 6);
    assert.ok(jsonCalls().slice(3).every((url) => usageParams(url).get('from') === params.get('from')));
    assert.equal(svgCalls().length, 2);
    assert.equal(element('view-usage').getAttribute('aria-current'), 'page');
  });

  await env.check('합계 칸과 표는 7일 기간의 합계를 보여 주고 선택 상자는 그 기간의 데이터로 채워집니다', () => {
    // 합계 435,296,000 = 입력 12,900,000 + 캐시 생성 1,735,000 + 캐시 읽기 420,500,000 +
    // 출력 161,000. 숫자는 줄임이고 설명은 천 단위 구분입니다.
    const shown = tiles();
    assert.deepEqual(shown.map((tile) => [tile.label, tile.text]), [
      ['합계', '435.3M'], ['입력', '12.9M'], ['캐시 생성', '1.7M'], ['캐시 읽기', '420.5M'],
      ['출력', '161K'], ['사고 (출력에 포함)', '16.9K'], ['응답 수', '173'],
    ]);
    assert.equal(shown[0].title, '합계 435,296,000');
    assert.equal(shown[1].title, '입력 12,900,000');
    // 부분 칸에만 색 조각이 있습니다(허브 그림의 부분과 같은 색 변수).
    assert.deepEqual(shown.map((tile) => tile.swatch), [
      '', 'sw u-k-input', 'sw u-k-cache_creation', 'sw u-k-cache_read', 'sw u-k-output', '', '',
    ]);
    assert.ok(shown.every((tile) => !tile.dim));
    // 표는 묶는 기준(제공자)의 이름순이고 숫자는 천 단위 구분입니다.
    assert.deepEqual(table('usage-thead', 'usage-rows'), {
      head: ['제공자'].concat(headers),
      rows: [
        ['Anthropic', '10,200,000', '1,310,000', '406,100,000', '128,000', '11,840', '147', '417,738,000'],
        ['Qwen', '2,400,000', '380,000', '12,900,000', '31,000', '5,000', '22', '15,711,000'],
        ['Z.ai', '300,000', '45,000', '1,500,000', '2,000', '100', '4', '1,847,000'],
      ],
    });
    assert.equal(element('usage-table-note').textContent, '');
    // 제공자·기기 선택 상자는 같은 기간의 데이터로 채워집니다(걸러내기 없이).
    assert.deepEqual(element('usage-provider').options.map((option) => option.value), ['', 'Anthropic', 'Qwen', 'Z.ai']);
    assert.deepEqual(element('usage-host').options.map((option) => option.value), ['', 'mac-b', 'mac-c']);
    assert.equal(element('usage-provider').value, '');
    assert.equal(element('usage-host').value, '');
    // 안내: 지금까지의 기간이고 그림과 표의 날짜는 허브 시간대 기준입니다.
    assert.match(element('usage-note').textContent, /지금까지의 기간입니다/);
    assert.match(element('usage-note').textContent, /허브 시간대\(UTC\)/);
    assert.deepEqual(pictureTexts('usage-scroll').slice(1), ['input', 'cache_creation', 'cache_read', 'output']);
  });

  await env.check('묶는 기준을 모델로 바꾸면 모델 옆에 제공자 열이 생기고 표의 요청만 다시 갑니다', async () => {
    const before = svgCalls().length;
    const jsonBefore = jsonCalls().length;
    change(element('usage-group'), 'model');
    assert.equal(jsonCalls().length, jsonBefore + 1);
    assert.equal(usageParams(jsonCalls().at(-1)).get('group'), 'model');
    assert.equal(svgCalls().length, before, '그림은 묶는 기준과 상관없이 그대로입니다');
    assert.ok(page.location.hash.includes('&group=model'));
    await settle();
    const shown = table('usage-thead', 'usage-rows');
    assert.deepEqual(shown.head, ['제공자', '모델'].concat(headers));
    assert.deepEqual(shown.rows, [
      ['Anthropic', 'claude-opus-5-5', '9,000,000', '1,100,000', '400,000,000', '120,000', '9,000', '130', '410,220,000'],
      ['Anthropic', 'claude-sonnet-5-5', '1,200,000', '210,000', '6,100,000', '8,000', '2,840', '17', '7,518,000'],
      ['Z.ai', 'glm-5.4', '300,000', '45,000', '1,500,000', '2,000', '100', '4', '1,847,000'],
      ['Qwen', 'qwen3-coder', '2,400,000', '380,000', '12,900,000', '31,000', '5,000', '22', '15,711,000'],
    ]);
    assert.equal(tiles()[0].text, '435.3M', '합계는 기준과 상관없습니다');
  });

  await env.check('제공자·기기로 걸러내면 표·그림·합계·주소가 같이 걸러집니다', async () => {
    change(element('usage-provider'), 'Anthropic');
    assert.ok(page.location.hash.includes('&group=model&provider=Anthropic'));
    assert.equal(usageParams(jsonCalls().at(-1)).get('provider'), 'Anthropic');
    assert.equal(usageParams(svgCalls().at(-1)).get('provider'), 'Anthropic');
    await settle();
    assert.deepEqual(table('usage-thead', 'usage-rows').rows.map((row) => row[1]), ['claude-opus-5-5', 'claude-sonnet-5-5']);
    assert.equal(tiles()[0].text, '417.7M');
    assert.match(pictureTexts('usage-scroll')[0], /provider=Anthropic/);

    change(element('usage-host'), 'mac-c');
    assert.ok(page.location.hash.endsWith('&provider=Anthropic&host=mac-c'));
    await settle();
    assert.deepEqual(table('usage-thead', 'usage-rows').rows, [
      ['Anthropic', 'claude-opus-5-5', '9,000,000', '1,100,000', '400,000,000', '120,000', '9,000', '130', '410,220,000'],
    ]);
    assert.equal(usageParams(svgCalls().at(-1)).get('host'), 'mac-c');
    // 내려받기 링크도 보는 기간과 걸러냄을 따라갑니다.
    assert.ok(element('usage-download').href.startsWith('/api/v1/usage.svg?'));
    const download = usageParams(element('usage-download').href);
    assert.equal(download.get('download'), '1');
    assert.equal(download.get('provider'), 'Anthropic');
    assert.equal(download.get('host'), 'mac-c');
    assert.equal(download.get('group'), null, '그림에는 기준이 없습니다');
    assert.equal(download.get('from'), hashParams().get('from'));
    // 걸러내기를 풉니다.
    change(element('usage-host'), '');
    change(element('usage-provider'), '');
    change(element('usage-group'), 'provider');
    assert.equal(page.location.hash.includes('provider='), false);
  });
  await settle();

  await env.check('"캐시 읽기 숨기기"는 그림과 합계 칸에서만 캐시 읽기를 뺍니다', async () => {
    assert.equal(element('usage-hide').checked, false, '기본은 보임');
    element('usage-hide').checked = true;
    element('usage-hide').dispatch('change');
    assert.ok(page.location.hash.endsWith('&hide=1'));
    assert.equal(usageParams(svgCalls().at(-1)).get('hide_cache_read'), '1');
    assert.equal(usageParams(jsonCalls().at(-1)).has('hide'), false, '표의 요청에는 없습니다');
    assert.ok(element('usage-download').href.includes('hide_cache_read=1&download=1'));
    await settle();
    const shown = tiles();
    assert.equal(shown[0].text, '14.8M', '합계에서 캐시 읽기를 뺍니다');
    assert.equal(shown[0].title, '합계 14,796,000');
    assert.deepEqual(shown.map((tile) => tile.dim), [false, false, false, true, false, false, false]);
    assert.equal(shown[3].text, '420.5M', '캐시 읽기 칸은 숫자를 그대로 보이고 흐려집니다');
    assert.deepEqual(shown.slice(1).map((tile) => tile.text), ['12.9M', '1.7M', '420.5M', '161K', '16.9K', '173']);
    assert.deepEqual(pictureTexts('usage-scroll').slice(1), ['input', 'cache_creation', 'output'], '그림의 범례에서 빠집니다');
    // 표의 행은 바뀌지 않습니다(캐시 읽기 열과 합계 열도 그대로입니다).
    assert.deepEqual(table('usage-thead', 'usage-rows').rows[0], ['Anthropic', '10,200,000', '1,310,000', '406,100,000', '128,000', '11,840', '147', '417,738,000']);
    // 다시 끄면 돌아옵니다.
    element('usage-hide').checked = false;
    element('usage-hide').dispatch('change');
    assert.equal(page.location.hash.includes('hide='), false);
    await settle();
    assert.equal(tiles()[0].text, '435.3M', '숨기기를 끄면 합계가 돌아옵니다');
  });

  await env.check('세션으로 묶으면 합계가 큰 20개만 보이고 남은 수와 hub가 모르는 세션을 알립니다', async () => {
    // hub가 모르는 세션(채우기로만 들어온)이 스물둘 더 있습니다.
    const extra = Array.from({ length: 22 }, (_, at) =>
      api.usageRow('u-' + String(at).padStart(2, '0'), 'glm-5.4', api.now - 5 * HOUR, { input: 1000 - at * 10 }));
    api.server.usageRows = api.server.usageRows.concat(extra);
    change(element('usage-group'), 'session');
    assert.equal(usageParams(jsonCalls().at(-1)).get('group'), 'session');
    await settle();
    const shown = table('usage-thead', 'usage-rows');
    assert.deepEqual(shown.head, ['기기', '세션'].concat(headers));
    assert.equal(shown.rows.length, 20);
    assert.deepEqual(shown.rows.slice(0, 4), [
      ['mac-c', 's-mac-c', '9,000,000', '1,100,000', '400,000,000', '120,000', '9,000', '130', '410,220,000'],
      ['mac-b', 's-cli', '2,400,000', '380,000', '12,900,000', '31,000', '5,000', '22', '15,711,000'],
      ['mac-b', 's-wait', '1,500,000', '255,000', '7,600,000', '10,000', '2,940', '21', '9,365,000'],
      // 묶음 하나(입력 1,000, 응답 1)입니다. 다른 누계는 0입니다.
      ['mac-b', 'u-00 (hub에 없는 세션)', '1,000', '0', '0', '0', '0', '1', '1,000'],
    ]);
    // 아는 세션은 상세 화면으로 가는 링크이고 모르는 세션은 링크가 아닙니다.
    const rows = view.kids(element('usage-rows'));
    assert.equal(rows[0].querySelector('a').href, '#/s/s-mac-c');
    assert.equal(rows[2].querySelector('a').href, '#/s/s-wait');
    assert.ok(rows[3].querySelector('a') === null);
    assert.equal(rows[3].childNodes[1].className, 'wrap is-dim');
    assert.equal(rows[3].childNodes[1].title, 'u-00');
    // 이름 열은 꺾이고(사용자와 모델이 쓴 글) 숫자 열은 꺾이지 않습니다.
    assert.equal(rows[0].childNodes[1].className, 'wrap');
    assert.equal(rows[0].childNodes[2].className, 'num');
    assert.equal(rows[0].childNodes[8].className, 'num is-strong');
    assert.match(element('usage-table-note').textContent,
      /^세션 25개 가운데 합계가 큰 20개입니다\. 더 보려면 기간을 줄이거나 제공자·기기로 걸러내세요\.$/);
    // 합계 칸은 상위 20개가 아니라 기간 전체의 합계입니다(435,296,000 + 스물둘 19,690).
    assert.equal(tiles()[0].title, '합계 435,315,690');
  });

  await env.check('"오늘"은 브라우저 시간대의 자정부터 지금까지입니다', async () => {
    element('usage-range-today').click();
    assert.equal(element('usage-range-today').getAttribute('aria-pressed'), 'true');
    assert.equal(element('usage-range-7d').getAttribute('aria-pressed'), 'false');
    await settle();
    const params = hashParams();
    const from = new Date(params.get('from'));
    const to = Date.parse(params.get('to'));
    assert.equal(from.getHours(), 0);
    assert.equal(from.getMinutes(), 0);
    assert.equal(new Date(to).toDateString(), from.toDateString());
    assert.ok(to - from.getTime() >= 0 && to - from.getTime() < DAY_MS);
    assert.equal(usageParams(svgCalls().at(-1)).get('from'), params.get('from'));
    assert.equal(usageParams(svgCalls().at(-1)).get('hourly'), '1', '하루 미만은 1시간 막대입니다');
    // 묶음은 2시간 전부터 있으므로 자정 직후라면 오늘 기록이 없을 수도 있습니다.
    const empty = tiles()[0].text === '0';
    assert.equal(element('usage-note').textContent.includes('사용량 기록이 없습니다'), empty);
    element('usage-range-30d').click();
  });
  await settle();

  await env.check('30일 기간에는 40일 전 묶음이 없고 선택 상자는 기간이 같으면 다시 읽지 않습니다', async () => {
    assert.equal(tiles()[0].title, '합계 435,315,690', '40일 전 묶음(합계 103)은 빠집니다');
    const jsonBefore = jsonCalls().length;
    change(element('usage-group'), 'day');
    await settle();
    assert.equal(jsonCalls().length, jsonBefore + 1, '선택 상자용 요청은 기간이 같아 더 가지 않습니다');
    // 묶음이 있는 날짜만 돌아옵니다(허브와 같습니다). 시각에 따라 3~5일입니다.
    const days = table('usage-thead', 'usage-rows');
    assert.deepEqual(days.head, ['날짜'].concat(headers));
    assert.ok(days.rows.length >= 3 && days.rows.length <= 5, days.rows.map((row) => row[0]).join(','));
    assert.ok(days.rows.every((row) => /^\d{4}-\d\d-\d\d$/.test(row[0])));
    change(element('usage-group'), 'host');
    await settle();
    assert.deepEqual(table('usage-thead', 'usage-rows').rows.map((row) => [row[0], row[7]]), [
      ['mac-b', '25,095,690'],
      ['mac-c', '410,220,000'],
    ]);
    change(element('usage-group'), 'provider');
  });
  await settle();

  await env.check('직접 입력한 기간은 브라우저 시간대로 읽어 UTC로 보내며 쓸 수 없으면 알립니다', async () => {
    // 20시간 전부터(끝은 그대로). 이틀 이하라 그림은 1시간 막대입니다.
    const from = Date.now() - 20 * HOUR;
    element('usage-from').value = localInput(from);
    element('usage-from').dispatch('change');
    // 입력은 분 단위라 그 만큼만 어긋납니다.
    assert.ok(Math.abs(Date.parse(hashParams().get('from')) - from) < 60 * 1000);
    await settle();
    assert.equal(usageParams(svgCalls().at(-1)).get('from'), hashParams().get('from'));
    assert.equal(usageParams(svgCalls().at(-1)).get('hourly'), '1', '이틀 이하의 기간은 1시간 막대입니다');
    assert.ok(element('usage-download').href.includes('&hourly=1&download=1'), element('usage-download').href);
    assert.deepEqual(element('usage-provider').options.map((option) => option.value), ['', 'Anthropic', 'Z.ai'],
      '기간이 바뀌면 선택 상자도 그 기간의 데이터로 다시 채워집니다(20시간 안에는 Qwen 묶음이 없습니다)');
    // 거꾸로 된 기간(시작이 끝보다 뒤): 알리고 주소·그림·표는 그대로입니다.
    const hash = page.location.hash;
    const before = jsonCalls().length;
    const pictureBefore = pictureTexts('usage-scroll')[0];
    element('usage-to').value = localInput(from - DAY_MS);
    element('usage-to').dispatch('change');
    assert.match(element('usage-note').textContent, /기간은 400일까지이고 시작이 끝보다 앞서야 합니다\./);
    assert.ok(element('usage-note').className.includes('is-error'));
    assert.equal(page.location.hash, hash);
    await settle();
    assert.equal(jsonCalls().length, before, '다시 읽지 않습니다');
    assert.equal(pictureTexts('usage-scroll')[0], pictureBefore);
    assert.equal(element('usage-to').value, localInput(Date.parse(hashParams().get('to'))),
      '입력 상자는 조판의 값으로 되돌아옵니다');
    // 읽을 수 없는 입력과 400일을 넘는 기간도 같습니다.
    for (const value of ['', 'not-a-date']) {
      element('usage-from').value = value;
      element('usage-from').dispatch('change');
      assert.match(element('usage-note').textContent, /400일까지이고/);
      assert.equal(page.location.hash, hash);
    }
    element('usage-from').value = localInput(Date.now() - 401 * DAY_MS);
    element('usage-from').dispatch('change');
    assert.match(element('usage-note').textContent, /400일까지이고/);
    assert.equal(page.location.hash, hash);
    // 조판을 바꾸면 안내는 지워집니다.
    change(element('usage-group'), 'model');
    await settle();
    assert.doesNotMatch(element('usage-note').textContent, /400일까지이고/);
  });

  await env.check('주소에 적힌 조판으로 다시 열어도 같고 지난 기간은 창을 옮기지 않습니다', async () => {
    const from = new Date(api.now - 10 * DAY_MS).toISOString();
    const to = new Date(api.now - 20 * HOUR).toISOString();
    const asked = new URLSearchParams({ from, to, group: 'model', provider: 'Z.ai', hide: '1' });
    const again = await openPage(env, api, '#/usage?' + asked.toString());
    const at = (id) => again.document.getElementById(id);
    assert.equal(at('usage-view').hidden, false);
    assert.equal(at('usage-group').value, 'model');
    assert.equal(at('usage-provider').value, 'Z.ai');
    assert.equal(at('usage-host').value, '');
    assert.equal(at('usage-hide').checked, true);
    assert.equal(again.location.hash, '#/usage?' + asked.toString(), '지난 기간은 그대로입니다');
    assert.match(at('usage-note').textContent, /기간: .+ ~ .+ \(브라우저 시간대\)/);
    assert.match(at('usage-note').textContent, /허브 시간대\(UTC\)/);
    for (const id of ['usage-range-today', 'usage-range-7d', 'usage-range-30d']) {
      assert.equal(at(id).getAttribute('aria-pressed'), 'false', id);
    }
    // 10일 전부터 20시간 전까지: 25시간·72시간·144시간 전 묶음이 들어가고 2시간·5시간
    // 전 묶음은 빠집니다. 제공자 Z.ai로 거르면 glm-5.4 하나입니다.
    const againView = readers(again);
    const rows = againView.kids(at('usage-rows')).map((tr) => againView.kids(tr).map(againView.text));
    assert.deepEqual(rows, [['Z.ai', 'glm-5.4', '300,000', '45,000', '1,500,000', '2,000', '100', '4', '1,847,000']]);
    assert.equal(at('usage-totals').querySelector('.n').textContent, '347K', '숨긴 합계 347,000');
    assert.equal(againView.kids(at('usage-totals'))[0].title, '합계 347,000');
    assert.deepEqual(at('usage-provider').options.map((option) => option.value), ['', 'Anthropic', 'Qwen', 'Z.ai']);
    assert.equal(at('usage-download').href,
      '/api/v1/usage.svg?' + new URLSearchParams({ from, to, provider: 'Z.ai', hide_cache_read: '1', download: '1' }).toString());
  });

  await env.check('지금으로 끝나는 기간은 열 때 끝을 지금으로 옮기고 길이는 그대로 둡니다', async () => {
    const late = env.makeApi();
    seed(late);
    // 주소를 적은 뒤 1초 넘게 지나서 열면 창이 그만큼 앞으로 갑니다.
    await settle(1100);
    const stale = '#/usage?' + new URLSearchParams({
      from: new Date(late.now - 7 * DAY_MS).toISOString(),
      to: new Date(late.now).toISOString(),
    }).toString();
    const shifted = await openPage(env, late, stale);
    const params = new URLSearchParams(shifted.location.hash.split('?')[1]);
    assert.ok(Math.abs(Date.parse(params.get('to')) - Date.parse(params.get('from')) - 7 * DAY_MS) < 2000, '길이는 그대로');
    assert.ok(Date.parse(params.get('to')) - late.now >= 1000, '끝이 지금입니다');
    assert.notEqual(shifted.location.hash, stale);
    assert.equal(shifted.document.getElementById('usage-range-7d').getAttribute('aria-pressed'), 'true');
  });

  await env.check('읽지 못하면 알리고 "다시 시도"를 둡니다. 그림만 실패하면 표는 그대로입니다', async () => {
    // 그림의 기준(기간·걸러내기·숨김)을 바꿔 그림을 다시 받게 합니다.
    const toggleHide = () => {
      const box = element('usage-hide');
      box.checked = !box.checked;
      box.dispatch('change');
    };
    api.server.usageFail = true;
    change(element('usage-group'), 'host');
    await settle();
    assert.match(element('usage-note').textContent, /사용량을 불러오지 못했습니다\./);
    assert.equal(element('usage-note').className, 'map-note is-error');
    assert.equal(view.kids(element('usage-rows')).length, 0, '못 읽은 표는 비워 둡니다');
    // 기준만 바뀐 것이면 그림은 그대로 맞으니(묶는 기준은 그림에 없습니다) 남아 있습니다.
    assert.ok(picture('usage-scroll'), '기준만 바뀐 때는 있는 그림을 둡니다');
    api.server.usageFail = false;
    assert.equal(element('usage-note').querySelector('button').textContent, '다시 시도');
    element('usage-note').querySelector('button').click();
    await settle();
    assert.doesNotMatch(element('usage-note').textContent, /불러오지 못했습니다/);
    assert.deepEqual(table('usage-thead', 'usage-rows').rows.map((row) => row[0]), ['mac-b'], '짧은 기간(20시간) 안에는 mac-b 묶음만 있습니다');

    // 그림만 실패합니다(숨김을 켜 그림의 기준을 바꿉니다).
    api.server.usageSvgFail = true;
    toggleHide();
    await settle();
    assert.match(element('usage-note').textContent, /그림을 불러오지 못했습니다\. 표는 표시됩니다\./);
    assert.ok(table('usage-thead', 'usage-rows').rows.length > 0, '표는 표시됩니다');
    assert.ok(picture('usage-scroll') === null, '기준이 바뀌어 못 받은 그림은 비웁니다');
    api.server.usageSvgFail = false;
    element('usage-note').querySelector('button').click();
    await settle();
    assert.ok(picture('usage-scroll'));
    assert.doesNotMatch(element('usage-note').textContent, /불러오지 못했습니다/);

    // 형식이 다른 응답·해석되지 않는 그림은 넣지 않습니다(맵과 같은 규칙).
    for (const answer of [
      { status: 200, body: '<html><body>not a picture</body></html>', type: 'text/html; charset=utf-8' },
      { status: 200, body: '<svg xmlns="http://www.w3.org/2000/svg"><g></svg>', type: 'image/svg+xml' },
      { status: 400, body: { error: 'range_too_long' }, type: 'application/json' },
    ]) {
      api.server.usageSvg = answer;
      toggleHide();
      await settle();
      assert.match(element('usage-note').textContent, /그림을 불러오지 못했습니다/, JSON.stringify(answer).slice(0, 40));
      assert.ok(picture('usage-scroll') === null);
    }
    api.server.usageSvg = null;
    toggleHide();
    await settle();
    assert.ok(picture('usage-scroll'));
    assert.match(element('usage-note').textContent, /지금까지의 기간입니다/);
  });

  await env.check('그림 안의 사건 처리기 속성과 스크립트는 빼고 넣습니다', async () => {
    api.server.usageSvg = '<svg xmlns="http://www.w3.org/2000/svg" class="ccwus" onload="alert(1)">' +
      '<script>alert(2)</script>' +
      '<g class="cu-bar" onclick="alert(3)"><title>12-11</title>' +
      '<rect class="cu-seg cu-k-input" ONMOUSEOVER="alert(4)" width="24" height="4"/></g>' +
      '<foreignObject><div xmlns="http://www.w3.org/1999/xhtml">x</div></foreignObject></svg>';
    // 다른 페이지에서 처음부터 받습니다.
    const guarded = await openPage(env, api, '#/usage');
    api.server.usageSvg = null;
    const root = guarded.document.getElementById('usage-scroll').childNodes.find((node) => node.nodeType === 1);
    assert.ok(root);
    assert.equal(root.getAttribute('onload'), null);
    assert.equal(root.querySelectorAll('script')[0], undefined);
    assert.equal(root.querySelectorAll('foreignObject')[0], undefined);
    const bar = root.querySelector('g');
    assert.equal(bar.getAttribute('onclick'), null);
    assert.equal(bar.querySelector('rect').getAttribute('onmouseover'), null);
    assert.equal(bar.querySelector('title').textContent, '12-11');
    api.server.usageSvg = null;
    change(element('usage-group'), 'provider');
    await settle();
  });

  await env.check('읽는 중에 조판을 바꾸면 옛 조판의 응답은 버리고 끝난 뒤 한 번 더 읽습니다', async () => {
    api.server.usageDelayMs = 80;
    try {
      change(element('usage-group'), 'model');
      await settle(20);
      assert.match(element('usage-note').textContent, /불러오는 중입니다/);
      const before = jsonCalls().length;
      change(element('usage-group'), 'day');
      await settle(20);
      assert.equal(jsonCalls().length, before, '받는 동안은 요청이 겹치지 않습니다');
      await settle(150);
      assert.equal(jsonCalls().length, before + 1, '끝난 뒤 한 번 더 읽습니다');
      assert.equal(usageParams(jsonCalls().at(-1)).get('group'), 'day');
      assert.equal(table('usage-thead', 'usage-rows').head[0], '날짜', '마지막 조판의 표입니다');
      assert.doesNotMatch(element('usage-note').textContent, /불러오는 중/);
    } finally {
      api.server.usageDelayMs = 0;
    }
  });

  await env.check('탭이 숨겨져 있으면 읽지 않고 다시 보이면 한 번 읽습니다', async () => {
    const before = jsonCalls().length;
    page.document.hidden = true;
    change(element('usage-group'), 'host');
    await settle();
    assert.equal(jsonCalls().length, before, '숨겨진 동안에는 읽지 않습니다');
    page.document.hidden = false;
    page.document.dispatchEvent('visibilitychange');
    await settle();
    assert.ok(jsonCalls().length > before);
    assert.equal(usageParams(jsonCalls().at(-1)).get('group'), 'host');
    assert.equal(table('usage-thead', 'usage-rows').head[0], '기기');
    // 숨겨진 동안 "다시 읽자"던 신호는 두 번 이상 요청을 만들지 않습니다.
    assert.ok(jsonCalls().length <= before + 2, String(jsonCalls().length - before));
  });

  await env.check('목록에 "토큰" 열이 있고 마우스 설명에 네 부분·사고·모델별 내역이 보입니다', async () => {
    page.location.hash = '#/';
    await settle();
    assert.equal(element('usage-view').hidden, true);
    assert.equal(element('list-view').hidden, false);
    assert.equal(element('view-list').getAttribute('aria-current'), 'page');
    assert.equal(element('view-usage').getAttribute('aria-current'), null);
    assert.ok(env.html.includes('<th class="num col-tok">토큰</th>'));
    const token = (id) => {
      const cells = view.kids(view.rowOf(id));
      return cells[cells.length - 1];
    };
    // 열은 줄임 표기(입력+캐시 생성+캐시 읽기+출력)이고 설명은 천 단위 구분입니다.
    // 세션의 합계는 기간과 상관없이 그 세션의 모든 묶음입니다(40일 전 묶음 포함).
    const wait = token('s-wait');
    assert.equal(wait.className, 'num tok');
    assert.equal(wait.textContent, '9.4M');
    assert.equal(wait.dataset.label, '토큰');
    assert.equal(wait.title, [
      '입력 1,500,100',
      '캐시 생성 255,001',
      '캐시 읽기 7,600,001',
      '출력 10,001',
      '사고 2,941 (출력에 포함)',
      'Anthropic · claude-sonnet-5-5: 7.5M',
      'Z.ai · glm-5.4: 1.8M',
    ].join('\n'));
    assert.equal(token('s-cli').textContent, '15.7M');
    assert.equal(token('s-mac-c').textContent, '410.2M');
    // 사용량이 없는 세션은 대시입니다.
    const idle = token('s-idle');
    assert.equal(idle.textContent, '—');
    assert.equal(idle.className, 'num tok is-empty');
    assert.equal(idle.title, '');
    // 실시간 `session` 메시지에는 사용량이 없습니다. 마지막으로 읽은 값을 남겨 열이
    // 대시로 깜빡이지 않습니다.
    page.live().emit('session', api.row('s-wait', { display_state: 'working', state: 'working', last_tool: 'Bash' }));
    assert.equal(token('s-wait').textContent, '9.4M');
    assert.equal(token('s-wait').title, wait.title);
  });

  await env.check('세션 상세에 "사용량" 부분이 있습니다: 제공자·모델별 표와 그 세션의 시간별 그림', async () => {
    page.location.hash = '#/s/s-wait';
    await settle();
    assert.equal(element('detail-view').hidden, false);
    assert.equal(element('detail-usage').hidden, false);
    assert.deepEqual(view.kids(element('usage-detail-thead')).flatMap((tr) => view.kids(tr).map(view.text)),
      ['제공자', '모델'].concat(headers));
    assert.deepEqual(
      view.kids(element('usage-detail-rows')).map((tr) => view.kids(tr).map(view.text)),
      [
        ['Anthropic', 'claude-sonnet-5-5', '1,200,100', '210,001', '6,100,001', '8,001', '2,841', '18', '7,518,103'],
        ['Z.ai', 'glm-5.4', '300,000', '45,000', '1,500,000', '2,000', '100', '4', '1,847,000'],
      ]);
    // 그림 요청: 그 세션의 묶음만 부르고 기간·막대 단위는 적지 않습니다. 허브가 그
    // 세션의 처음·마지막 묶음으로 정합니다(가짜 허브도 같은 규칙: `usageSpan`).
    const asks = urlsOf('/api/v1/usage.svg?').filter((url) => usageParams(url).get('session') === 's-wait');
    assert.equal(asks.length, 1, asks.join('\n'));
    assert.equal(asks[0], '/api/v1/usage.svg?session=s-wait');
    // s-wait의 묶음은 2시간 전·25시간 전·40일 전이라 기간은 40일이 넘고 막대는
    // 하루 단위입니다. 묶음이 있는 날은 2일(앞의 둘이 같은 날일 때) 내지 3일입니다.
    const span = api.usageSpan('session=s-wait');
    assert.ok(api.now - span.from > 39 * DAY_MS);
    const bars = picture('usage-detail-scroll').getElementsByTagName('g').length;
    assert.ok(bars === 2 || bars === 3, String(bars));
    assert.equal(pictureTexts('usage-detail-scroll')[0], 'query=session=s-wait');
    assert.equal(element('usage-detail-note').hidden, false);
    assert.match(element('usage-detail-note').textContent, /^이 세션의 사용량 기록 전체입니다\./);
    assert.match(element('usage-detail-note').textContent, /허브 시간대 기준입니다/);
    const download = usageParams(element('usage-detail-download').href);
    assert.equal(element('usage-detail-download').href, '/api/v1/usage.svg?session=s-wait&download=1');
    assert.equal(element('usage-detail-download').textContent, 'SVG 내려받기');
  });

  await env.check('사용량이 없는 세션에서는 부분이 숨겨지고 그림을 읽지 않습니다', async () => {
    page.location.hash = '#/s/s-idle';
    await settle();
    assert.equal(element('detail-view').hidden, false);
    assert.equal(element('detail-usage').hidden, true);
    assert.equal(
      urlsOf('/api/v1/usage.svg?').filter((url) => usageParams(url).get('session') === 's-idle').length,
      0);
  });

  await env.check('세션 그림의 요청은 세션의 시작 시각·끝 시각과 상관없이 세션 id뿐입니다', async () => {
    // 기간을 허브가 정하므로 세션 JSON의 시각이 무엇이든 요청은 같습니다.
    for (const change of [
      { started_at: api.iso(api.now - 3 * DAY_MS) },
      { started_at: api.iso(api.now - 3 * DAY_MS), ended_at: api.iso(api.now - DAY_MS), display_state: 'ended', state: 'ended' },
      { started_at: '' },
    ]) {
      Object.assign(api.server.sessions.get('s-cli'), change);
      page.location.hash = '#/s/s-wait';
      await settle();
      page.location.hash = '#/s/s-cli';
      await settle();
      const ask = urlsOf('/api/v1/usage.svg?').filter((url) => usageParams(url).get('session') === 's-cli').at(-1);
      assert.equal(ask, '/api/v1/usage.svg?session=s-cli', JSON.stringify(change));
      assert.ok(picture('usage-detail-scroll'), 'the picture is in the document');
    }
    // 오프라인에서 작업한 뒤 나중에 보낸 세션입니다. 묶음(3일 전)이 허브가 세션을 처음
    // 알게 된 시각(1시간 전)보다 앞서 있어도 그림은 그 묶음을 보입니다.
    const late = env.makeApi();
    seed(late);
    late.server.usageRows = [late.usageRow('s-off', 'glm-5.4', late.now - 3 * DAY_MS, { input: 2400000 })];
    late.server.sessions.set('s-off', late.row('s-off', { started_at: late.iso(late.now - HOUR) }));
    late.server.sessions.get('s-off').usage = late.usageOf([['glm-5.4', late.server.usageRows[0]]]);
    const delayed = await openPage(env, late, '#/s/s-off');
    const lateRoot = delayed.document.getElementById('usage-detail-scroll').childNodes
      .find((node) => node.nodeType === 1);
    assert.ok(lateRoot, 'the picture is not empty');
    assert.equal(lateRoot.getElementsByTagName('g').length, 1, 'the bucket three days ago is drawn');
    assert.match(delayed.document.getElementById('usage-detail-note').textContent, /사용량 기록 전체입니다/);
  });

  await env.check('상세 그림을 읽지 못하면 표는 두고 안내와 "다시 시도"를 보이고 합계가 바뀌면 다시 읽습니다', async () => {
    api.server.usageSvgFail = true;
    // 다른 세션을 보고 있다가 s-cli를 엽니다(같은 세션을 다시 열면 아무 일도 일어나지
    // 않습니다).
    page.location.hash = '#/s/s-wait';
    await settle();
    page.location.hash = '#/s/s-cli';
    await settle();
    assert.equal(element('detail-usage').hidden, false, '표는 있습니다');
    assert.equal(view.kids(element('usage-detail-rows')).length, 1);
    assert.ok(picture('usage-detail-scroll') === null);
    assert.equal(element('usage-detail-note').className, 'map-note is-error');
    assert.match(element('usage-detail-note').textContent, /사용량 그림을 불러오지 못했습니다\./);
    api.server.usageSvgFail = false;
    const asks = () => urlsOf('/api/v1/usage.svg?').filter((url) => usageParams(url).get('session') === 's-cli');
    const before = asks().length;
    assert.equal(element('usage-detail-note').querySelector('button').textContent, '다시 시도');
    element('usage-detail-note').querySelector('button').click();
    await settle();
    assert.ok(picture('usage-detail-scroll'));
    assert.doesNotMatch(element('usage-detail-note').textContent, /불러오지 못했습니다/);

    // 실시간 신호로 세션 JSON을 다시 읽어도 합계가 같으면 그림을 다시 읽지 않습니다.
    page.live().emit('session', api.row('s-cli', { display_state: 'ended', state: 'ended' }));
    await settle(1300);
    assert.equal(asks().length, before + 1, '합계가 같으면 그대로입니다');
    // 합계가 바뀌면(기기가 묶음을 더 보냈습니다) 표와 그림을 다시 읽습니다.
    const usage = api.server.sessions.get('s-cli').usage;
    usage.models[0].input += 1000;
    usage.models[0].total += 1000;
    usage.input += 1000;
    usage.total += 1000;
    page.live().emit('session', api.row('s-cli', { display_state: 'ended', state: 'ended' }));
    await settle(1300);
    assert.equal(asks().length, before + 2, '합계가 바뀌면 다시 읽습니다');
    assert.equal(view.kids(element('usage-detail-rows'))[0].childNodes[2].textContent, '2,401,000');
  });

  await env.check('360px 화면에서 사용량 탭과 상세 부분의 어느 요소도 화면보다 넓어지지 않습니다 (배치 모형)', async () => {
    const wide = env.makeApi();
    seed(wide);
    seedUsage(wide);
    const long = 'x'.repeat(400);
    // 아주 긴 제공자 이름·기기 이름·모델 이름이 있습니다.
    wide.server.usageProviders = [[long.slice(0, 60), long]];
    wide.server.usageRows.push(wide.usageRow('s-wait', 'x'.repeat(80), wide.now - 3 * HOUR, { host: long }));
    const narrow = await openPage(env, wide, '#/usage');
    const at = (id) => narrow.document.getElementById(id);
    const layout = createLayout(env.html, narrow.document);
    // 표의 셀 규칙(`.utable td.wrap`)은 표의 자손에 적용됩니다. 가짜 DOM은 요소들을
    // 평평하게 두므로 표의 class 를 몸통에 물려 줍니다(배치 모형).
    at('usage-rows').className = 'utable';
    const offenders = [];
    const scan = (id) => {
      for (const offender of layout.offenders(at(id))) {
        offenders.push(`${id}: ${offender.describe} needs ${offender.need}px`);
      }
    };
    for (const id of ['usage-bar', 'usage-note', 'usage-totals', 'usage-rows', 'usage-table-note']) scan(id);
    assert.deepEqual(offenders, [], 'the usage tab fits in 360px');
    assert.deepEqual(at('usage-provider').options.map((option) => option.value),
      ['', 'Anthropic', 'Qwen', 'Z.ai', long], '긴 제공자 이름도 선택지가 됩니다');
    // 표는 용기 안에서 가로로 스크롤합니다(글을 줄이지 않습니다).
    assert.ok(layout.hasDeclaration('.table-scroll', 'overflow-x', 'auto', false));
    assert.ok(layout.hasDeclaration('.utable td.wrap', 'overflow-wrap', 'anywhere', false));

    narrow.location.hash = '#/s/s-wait';
    await settle();
    at('usage-detail-rows').className = 'utable';
    for (const id of ['detail-usage']) scan(id);
    assert.deepEqual(offenders, [], 'the usage section fits in 360px');
  });
}

// M9 3단계 A: 하위 실행 접기(목록·맵·타임라인·흐름·다시보기·세션 상세·360px 배치).
async function headlessFoldScenario(env) {
  // 현실적인 픽스처: 부모 1개 + headless 자식 3개(1개 live, 2개 dead) + 중첩 손자 1개(live)
  // + 부모 없는 headless 2개(1개 live, 1개 errored).
  function seedFold(api) {
    const { server, row, now, iso } = api;
    const put = (id, extra) => server.sessions.set(id, row(id, extra));
    put('p-main', {
      kind: 'interactive',
      name: '메인 작업 세션',
      entrypoint: 'claude-desktop',
      display_state: 'working',
      state: 'working',
      last_event_at: iso(now - 2 * MINUTE),
      started_at: iso(now - 2 * HOUR),
      children: { total: 3, live: 1 },
    });
    put('c-live', {
      kind: 'headless',
      parent_session_id: 'p-main',
      lineage_kind: 'spawned',
      name: '하위 빌드 실행',
      entrypoint: 'sdk-cli',
      display_state: 'working',
      state: 'working',
      last_tool: 'Bash',
      last_prompt_excerpt: '프롬프트 본문은 상세 하위 실행 제목에 쓰지 않습니다',
      last_event_at: iso(now - MINUTE),
      started_at: iso(now - 20 * MINUTE),
      children: { total: 1, live: 1 },
    });
    put('c-dead-1', {
      kind: 'headless',
      parent_session_id: 'p-main',
      lineage_kind: 'spawned',
      name: '단위 시험 실행',
      entrypoint: 'sdk-cli',
      display_state: 'dead',
      state: 'dead',
      last_event_at: iso(now - 10 * MINUTE),
      started_at: iso(now - 30 * MINUTE),
      ended_at: iso(now - 10 * MINUTE),
    });
    put('c-dead-2', {
      kind: 'headless',
      parent_session_id: 'p-main',
      lineage_kind: 'spawned',
      name: null,
      entrypoint: 'sdk-cli',
      display_state: 'dead',
      state: 'dead',
      last_prompt_excerpt: '비밀 프롬프트 글',
      last_event_at: iso(now - 15 * MINUTE),
      started_at: iso(now - 40 * MINUTE),
      ended_at: iso(now - 15 * MINUTE),
    });
    // 중첩된 하위 실행(c-live가 띄운 손자, live) — 가장 가까운 보이는 조상(p-main) 아래로 접힘.
    put('c-grand', {
      kind: 'headless',
      parent_session_id: 'c-live',
      lineage_kind: 'spawned',
      name: '중첩 손자 실행',
      entrypoint: 'sdk-cli',
      display_state: 'working',
      state: 'working',
      last_event_at: iso(now - 30 * 1000),
      started_at: iso(now - 5 * MINUTE),
    });
    // 부모 없는 백그라운드 실행 2개(1개 live, 1개 errored).
    put('bg-1', {
      kind: 'headless',
      parent_session_id: null,
      name: '백그라운드 정리',
      entrypoint: 'sdk-cli',
      display_state: 'working',
      state: 'working',
      last_event_at: iso(now - 3 * MINUTE),
      started_at: iso(now - 25 * MINUTE),
    });
    put('bg-2', {
      kind: 'headless',
      parent_session_id: null,
      name: '백그라운드 검사',
      entrypoint: 'sdk-cli',
      display_state: 'errored',
      state: 'errored',
      last_event_at: iso(now - 4 * MINUTE),
      started_at: iso(now - 35 * MINUTE),
    });
    server.lineage.set('c-live', [
      {
        session_id: 'p-main', name: '메인 작업 세션', state: 'working',
        lineage_kind: null, started_at: iso(now - 2 * HOUR), ended_at: null,
      },
      {
        session_id: 'c-live', name: '하위 빌드 실행', state: 'working',
        lineage_kind: 'spawned', started_at: iso(now - 20 * MINUTE), ended_at: null,
      },
    ]);
  }

  await env.check('목록 기본 접기: 부모 아래 접힌 줄, 백그라운드 묶음, 카운터는 세션을 셈', async () => {
    const api = env.makeApi();
    seedFold(api);
    const page = await openPage(env, api, '#/');
    const view = readers(page);
    const rows = view.kids(view.element('rows'));
    // p-main 행 + p-main 접힌 줄 + 백그라운드 접힌 줄 = 3행.
    assert.equal(rows.length, 3);
    assert.equal(rows[0].dataset.session, 'p-main');
    assert.equal(rows[1].dataset.foldParent, 'p-main');
    const parentBtn = rows[1].querySelector('button');
    assert.equal(parentBtn.getAttribute('aria-expanded'), 'false');
    assert.match(parentBtn.textContent, /하위 실행 4개 · 2개 작업 중/);

    assert.equal(rows[2].dataset.foldGroup, 'background');
    const bgBtn = rows[2].querySelector('button');
    assert.equal(bgBtn.getAttribute('aria-expanded'), 'false');
    assert.match(bgBtn.textContent, /백그라운드 실행 2개/);

    // 요약 카운터는 접힌 행 수가 아니라 모든 세션(오류 1·죽음 2)을 그대로 셉니다.
    const counts = view.counts();
    assert.equal(counts.find((c) => c.cls.includes('s-errored')).n, '1');
    assert.equal(counts.find((c) => c.cls.includes('s-dead')).n, '2');
  });

  await env.check('목록 펼침/접기(클릭·Enter), 중첩 들여쓰기, SSE 후에도 펼침 상태 유지', async () => {
    const api = env.makeApi();
    seedFold(api);
    const page = await openPage(env, api, '#/');
    const view = readers(page);

    // 1. 클릭으로 부모 펼침.
    const foldBtn = () => view.kids(view.element('rows'))
      .find((tr) => tr.dataset.foldParent === 'p-main').querySelector('button');
    foldBtn().click();
    let rows = view.kids(view.element('rows'));
    assert.equal(foldBtn().getAttribute('aria-expanded'), 'true');
    const childRows = rows.filter((tr) => tr.classList.contains('is-child'));
    assert.equal(childRows.length, 4);
    // 자식 행도 부모와 같은 7개 열을 갖습니다.
    assert.equal(view.kids(childRows[0]).length, 7);
    // 중첩 손자(`c-grand`)는 `c-live` 바로 아래 `depth=2`로 들여써집니다.
    const liveIdx = childRows.findIndex((tr) => tr.dataset.session === 'c-live');
    assert.equal(childRows[liveIdx + 1].dataset.session, 'c-grand');
    assert.equal(childRows[liveIdx + 1].dataset.depth, '2');
    assert.equal(childRows[liveIdx + 1].classList.contains('is-child-deep'), true);

    // 2. 백그라운드 묶음도 펼침.
    const bgBtn = () => view.kids(view.element('rows'))
      .find((tr) => tr.dataset.foldGroup === 'background').querySelector('button');
    bgBtn().click();
    assert.equal(bgBtn().getAttribute('aria-expanded'), 'true');
    assert.equal(view.rowOf('bg-1') !== null, true);
    assert.equal(view.rowOf('bg-2') !== null, true);

    // 3. 실시간 SSE 업데이트가 와도 사용자가 열어 둔 부모와 백그라운드 묶음이 접히지 않습니다.
    page.live().emit('session', api.row('c-live', {
      kind: 'headless',
      parent_session_id: 'p-main',
      lineage_kind: 'spawned',
      name: '하위 빌드 실행',
      display_state: 'waiting_input',
      state: 'waiting_input',
      last_event_at: api.iso(Date.now()),
    }));
    await settle();
    assert.equal(foldBtn().getAttribute('aria-expanded'), 'true');
    assert.equal(bgBtn().getAttribute('aria-expanded'), 'true');
    assert.equal(view.rowOf('c-grand') !== null, true);
    assert.equal(view.rowOf('bg-1') !== null, true);

    // 4. 키보드 Enter로 접기 → 다시 Enter로 펼치기.
    let prevented = false;
    foldBtn().listeners.get('keydown')[0].call(foldBtn(), {
      key: 'Enter',
      preventDefault() { prevented = true; },
    });
    assert.equal(prevented, true);
    assert.equal(foldBtn().getAttribute('aria-expanded'), 'false');
    assert.equal(view.rowOf('c-live'), null);
    foldBtn().listeners.get('keydown')[0].call(foldBtn(), {
      key: 'Enter',
      preventDefault() {},
    });
    assert.equal(foldBtn().getAttribute('aria-expanded'), 'true');
    assert.equal(view.rowOf('c-live') !== null, true);
  });

  await env.check('임시 실행 모두 보기 토글과 ?headless=all 주소 조각이 평평한 목록·맵·타임라인을 복원', async () => {
    const api = env.makeApi();
    seedFold(api);
    const page = await openPage(env, api, '#/');
    const view = readers(page);

    const toggle = view.element('headless-toggle');
    assert.equal(toggle.checked, false);
    toggle.checked = true;
    toggle.dispatch('change');
    assert.equal(page.location.hash, '#/?headless=all');
    const flatRows = view.kids(view.element('rows'));
    assert.equal(flatRows.length, 7);
    assert.equal(flatRows.some((tr) => tr.classList.contains('fold-row')), false);

    // `#/?headless=all`로 새로 열어도 체크박스가 켜져 있고 평평합니다.
    const reloaded = await openPage(env, api, '#/?headless=all');
    const view2 = readers(reloaded);
    assert.equal(view2.element('headless-toggle').checked, true);
    assert.equal(view2.kids(view2.element('rows')).length, 7);

    // 맵·타임라인으로 옮겨 가면 `headless=all`이 그림 요청과 내려받기 링크에 전달됩니다.
    reloaded.location.hash = '#/map';
    await settle();
    assert.equal(view2.element('map-headless').checked, true);
    assert.match(reloaded.location.hash, /headless=all/);
    assert.match(view2.element('map-download').href, /headless=all/);
    assert.equal(
      urls(api.calls).some((u) => u.startsWith('/api/v1/map.svg') && u.includes('headless=all')),
      true,
    );

    reloaded.location.hash = '#/timeline';
    await settle();
    assert.equal(view2.element('tl-headless').checked, true);
    assert.match(reloaded.location.hash, /headless=all/);
    assert.match(view2.element('tl-download').href, /headless=all/);
    assert.equal(
      urls(api.calls).some((u) => u.startsWith('/api/v1/timeline.svg') && u.includes('headless=all')),
      true,
    );
  });

  await env.check('흐름 모형과 화면: 접힌 하위 실행 갈래 vs 클릭 펼침, 줄 수 한도는 접힌 실행을 세지 않음', async () => {
    // 1. 순수 모형: interactive 38개 × headless 자식 2개 = 114세션이어도 LANES_MAX(40)에 안 걸립니다.
    const now = Date.UTC(2026, 11, 12, 12, 0, 0);
    const model = env.flowModel.create({ clock: () => now });
    for (let i = 0; i < 38; i += 1) {
      const pid = 'p-' + String(i).padStart(2, '0');
      model.applySession({
        session_id: pid, host: 'mac-b', title: '부모 ' + i, kind: 'interactive',
        state: 'working', state_since: new Date(now - 5 * MINUTE).toISOString(),
        started_at: new Date(now - 10 * MINUTE + i * 1000).toISOString(),
      });
      for (let j = 0; j < 2; j += 1) {
        model.applySession({
          session_id: pid + '-c' + j, host: 'mac-b', title: '자식 ' + i + '-' + j,
          kind: 'headless', parent_session_id: pid,
          state: 'working', state_since: new Date(now - 3 * MINUTE).toISOString(),
          started_at: new Date(now - 3 * MINUTE).toISOString(),
        });
      }
    }
    const folded = model.layout(now, 10 * MINUTE, 900);
    assert.equal(folded.lanes.length, 38);
    assert.equal(folded.more, 0, '접힌 하위 실행은 줄 수 한도를 차지하지 않습니다');
    assert.equal(folded.lanes[0].branches.filter((b) => b.branchKind === 'headless').length, 2);

    // 2. `#/flow` 화면: 갈래 클릭 → 자기 줄 펼침, 백그라운드 줄 클릭 → 백그라운드 세션 펼침.
    const api = env.makeApi();
    seedFold(api);
    const tNow = api.now;
    api.server.activity.sessions = [
      api.activitySession('p-main', {
        title: '메인 작업 세션', state: 'working',
        state_since: api.iso(tNow - 8 * MINUTE), started_at: api.iso(tNow - 20 * MINUTE),
      }),
      api.activitySession('c-live', {
        title: '하위 빌드 실행', kind: 'headless', parent_session_id: 'p-main',
        state: 'working', state_since: api.iso(tNow - 4 * MINUTE), started_at: api.iso(tNow - 4 * MINUTE),
      }),
      api.activitySession('c-grand', {
        title: '중첩 손자 실행', kind: 'headless', parent_session_id: 'c-live',
        state: 'working', state_since: api.iso(tNow - 2 * MINUTE), started_at: api.iso(tNow - 2 * MINUTE),
      }),
      api.activitySession('bg-1', {
        title: '백그라운드 정리', kind: 'headless', parent_session_id: null,
        state: 'working', state_since: api.iso(tNow - 3 * MINUTE), started_at: api.iso(tNow - 3 * MINUTE),
      }),
      api.activitySession('bg-2', {
        title: '백그라운드 검사', kind: 'headless', parent_session_id: null,
        state: 'errored', state_since: api.iso(tNow - 2 * MINUTE), started_at: api.iso(tNow - 5 * MINUTE),
      }),
    ];
    const page = await openPage(env, api, '#/flow?win=10m');
    await settle(60);
    const svg = page.document.getElementById('flow-scroll').querySelector('svg');
    const laneY = (g) => {
      const m = /translateY\(([-\d.]+)px\)/.exec(g.getAttribute('style') || '');
      return m ? Number(m[1]) : 0;
    };
    const laneGroups = () => svg.getElementsByTagName('g')
      .filter((g) => (g.getAttribute('class') || '').includes('flow-lane'))
      .sort((a, b) => laneY(a) - laneY(b));
    const laneIds = () => laneGroups().map((g) => g.dataset.session);

    // 기본 접기: 부모 줄 1개 + 백그라운드 실행 가상 줄 1개.
    assert.deepEqual(laneIds(), ['p-main', '__background__']);
    const parentGroup = laneGroups()[0];
    const headlessBranches = parentGroup.getElementsByTagName('g')
      .filter((g) => (g.getAttribute('class') || '').includes('is-headless'));
    assert.equal(headlessBranches.length, 2, 'c-live와 c-grand가 부모 갈래로 그려집니다');

    // 갈래를 누르면 c-live·c-grand가 자기 줄을 갖습니다.
    headlessBranches[0].click();
    assert.deepEqual(laneIds(), ['p-main', 'c-live', 'c-grand', '__background__']);

    // 백그라운드 줄 라벨을 누르면 bg-2(먼저 시작)·bg-1이 자기 줄을 갖습니다.
    const bgGroup = laneGroups().find((g) => g.dataset.session === '__background__');
    const bgToggle = bgGroup.getElementsByTagName('g')
      .find((g) => (g.getAttribute('class') || '').includes('cf-bg-toggle'));
    bgToggle.click();
    assert.deepEqual(laneIds(), ['p-main', 'c-live', 'c-grand', '__background__', 'bg-2', 'bg-1']);

    // `임시 실행 모두 보기` 체크 시 백그라운드 묶음 줄 없이 모든 세션이 자기 줄을 갖습니다.
    const flowHeadless = page.document.getElementById('flow-headless');
    flowHeadless.checked = true;
    flowHeadless.dispatch('change');
    assert.match(page.location.hash, /headless=all/);
    assert.deepEqual(laneIds(), ['p-main', 'bg-2', 'bg-1', 'c-live', 'c-grand']);

    // 다시보기(`#/flow?from=...&to=...`)에서도 같은 접기/펼침이 동작합니다.
    const replayPage = await openPage(
      env,
      api,
      '#/flow?from=' + encodeURIComponent(api.iso(tNow - 10 * MINUTE)) +
        '&to=' + encodeURIComponent(api.iso(tNow)),
    );
    await settle(60);
    // 진행 막대를 끝(`to`)으로 옮겨 모든 세션이 등장한 시점의 접힌 모습을 확인합니다.
    const seek = replayPage.document.getElementById('flow-seek');
    seek.value = seek.max;
    seek.dispatch('input');
    await settle(60);
    const rSvg = replayPage.document.getElementById('flow-scroll').querySelector('svg');
    const rLaneIds = () => rSvg.getElementsByTagName('g')
      .filter((g) => (g.getAttribute('class') || '').includes('flow-lane'))
      .sort((a, b) => laneY(a) - laneY(b))
      .map((g) => g.dataset.session);
    assert.deepEqual(rLaneIds(), ['p-main', '__background__']);
  });

  await env.check('세션 상세: 상위 세션 링크와 하위 실행 목록(제목·상태·시작 시각·링크, 프롬프트 본문 제외)', async () => {
    const api = env.makeApi();
    seedFold(api);

    // 1. 자식 세션 상세: "상위 세션: 메인 작업 세션" → `#/s/p-main`.
    const childPage = await openPage(env, api, '#/s/c-live');
    const childView = readers(childPage);
    const parentLine = childView.element('detail-head').querySelector('.dparent');
    assert.equal(parentLine !== null, true);
    assert.match(parentLine.textContent, /^상위 세션: 메인 작업 세션$/);
    assert.equal(parentLine.querySelector('a').href, '#/s/p-main');

    // 2. 부모 세션 상세: `/api/v1/sessions?all=1&parent=p-main`으로 하위 실행 목록 표시.
    const parentPage = await openPage(env, api, '#/s/p-main');
    await settle();
    const parentView = readers(parentPage);
    assert.equal(parentView.element('detail-children').hidden, false);
    const childItems = parentView.kids(parentView.element('detail-children-list'));
    assert.equal(childItems.length, 3, '직접 자식 3개만 표시됩니다');
    const links = childItems.map((li) => ({
      text: li.querySelector('a').textContent,
      href: li.querySelector('a').href,
      meta: li.querySelector('.meta').textContent,
    }));
    const liveItem = links.find((item) => item.href === '#/s/c-live');
    assert.equal(liveItem.text, '하위 빌드 실행');
    assert.match(liveItem.meta, /작업 중 · 시작 /);
    // 이름이 없는 c-dead-2는 프롬프트 본문 대신 `프로젝트 · id8`로 표시됩니다.
    const unnamed = links.find((item) => item.href === '#/s/c-dead-2');
    assert.equal(unnamed.text, 'project-a · c-dead-2');
    assert.doesNotMatch(parentView.element('detail-children-list').textContent, /비밀 프롬프트/);
  });

  await env.check('360px 화면에서 접기 행·자식 행·상세 상위/하위 실행이 화면을 넘지 않습니다', async () => {
    const api = env.makeApi();
    seedFold(api);
    const narrow = await openPage(env, api, '#/');
    const view = readers(narrow);
    const layout = createLayout(env.html, narrow.document);
    // 부모 펼침 상태에서도 360px에 맞습니다.
    view.kids(view.element('rows'))
      .find((tr) => tr.dataset.foldParent === 'p-main')
      .querySelector('button').click();
    const offenders = [];
    for (const id of ['filters', 'rows']) {
      for (const offender of layout.offenders(view.element(id))) {
        offenders.push(`${id}: ${offender.describe} needs ${offender.need}px`);
      }
    }
    assert.deepEqual(offenders, [], 'folded/expanded list fits in 360px');

    narrow.location.hash = '#/s/p-main';
    await settle();
    for (const id of ['detail-head', 'detail-children']) {
      for (const offender of layout.offenders(view.element(id))) {
        offenders.push(`${id}: ${offender.describe} needs ${offender.need}px`);
      }
    }
    assert.deepEqual(offenders, [], 'detail children fits in 360px');
  });
}

// ---- M9 3단계 B: 세션 사이 메시지 경로 (흐름 화살표·맵 선·상세 "다른 세션" 세로줄) ----

// 세션 사이 메시지의 `session_message` 활동 항목(SSE `activity`·`/api/v1/activity`의 본문)입니다.
// 항목은 늘 **받는 세션**에 놓입니다(허브 `activity::ActivityItem::session_message`).
function messageItem(api, receiver, at, link, extra) {
  return api.activityItem(receiver, 'session_message', at, Object.assign({
    seq: link.seq,
    link_id: link.id,
    receiver_session: receiver,
    sender_session: link.sender === undefined ? null : link.sender,
    sender_label: link.label,
    sender_kind: link.sender ? 'session' : 'bridge',
    matched_by: link.matched,
    title: link.receiverTitle,
    project: link.project,
    host: link.host || 'mac-b',
  }, extra || {}));
}

// 현실적인 픽스처입니다: 2개 기기의 세션 3개와 알파에 접힌 임시 실행 1개, 모든 짝짓기
// 규칙(`name+tool`·`name`·`tool`·`none`)의 링크. 시각은 `api.now`부터 셉니다.
function messageFixture(api) {
  const { now } = api;
  const at = (minutesAgo) => now - minutesAgo * MINUTE;
  const sessions = {
    alpha: { id: 'a-main', host: 'mac-b', hostId: 1, title: '알파 메인', project: '~/working/tools/ccwatch' },
    beta: { id: 'b-worker', host: 'mac-b', hostId: 1, title: '베타 워커', project: '~/working/tools/ccwatch' },
    gamma: { id: 'c-mac-c', host: 'mac-c', hostId: 2, title: '감마 <미니>: #1', project: '~/working/apps/project-a' },
    child: { id: 'a-child', host: 'mac-b', hostId: 1, title: '알파의 하위 실행', project: '~/working/tools/ccwatch' },
  };
  const links = [
    { id: 101, at: at(6), seq: 11, sender: 'a-main', label: '알파 메인', matched: 'name+tool', receiver: 'b-worker', receiverTitle: '베타 워커' },
    { id: 102, at: at(5), seq: 12, sender: 'c-mac-c', label: '감마 <미니>: #1', matched: 'name', receiver: 'b-worker', receiverTitle: '베타 워커' },
    { id: 103, at: at(4), seq: 13, sender: 'b-worker', label: '별칭 베타', matched: 'tool', receiver: 'c-mac-c', receiverTitle: '감마 <미니>: #1', host: 'mac-c' },
    // 외부 노드: 보낸 세션을 모릅니다.
    { id: 104, at: at(3), seq: 14, sender: null, label: '원격 브리지', matched: 'none', receiver: 'c-mac-c', receiverTitle: '감마 <미니>: #1', host: 'mac-c' },
    // 접힌 임시 실행(알파의 하위 실행)이 보낸 것: 부모 줄의 갈래에서 출발합니다.
    { id: 105, at: at(2), seq: 15, sender: 'a-child', label: '알파의 하위 실행', matched: 'name+tool', receiver: 'c-mac-c', receiverTitle: '감마 <미니>: #1', host: 'mac-c' },
  ];
  return { sessions, links, at };
}

// 흐름 보기·상세가 함께 쓰는 목록·활동 데이터입니다. `listRows`가 참이면 목록(`server.sessions`)의
// 행도 채웁니다.
function seedMessages(api, withList) {
  const { server, row, activitySession, iso, now } = api;
  const fixture = messageFixture(api);
  const states = { alpha: 'working', beta: 'waiting_input', gamma: 'working', child: 'working' };
  const ages = { alpha: 2 * HOUR, beta: HOUR, gamma: 3 * HOUR, child: 20 * MINUTE };
  server.activity.sessions = Object.entries(fixture.sessions).map(([key, session]) =>
    activitySession(session.id, {
      host: session.host,
      title: session.title,
      project: session.project,
      state: states[key],
      state_since: iso(now - ages[key] + MINUTE),
      started_at: iso(now - ages[key]),
      kind: key === 'child' ? 'headless' : 'interactive',
      parent_session_id: key === 'child' ? 'a-main' : null,
    }));
  server.activity.items = [];
  for (const link of fixture.links) {
    const receiver = fixture.sessions[link.receiver === 'b-worker' ? 'beta' : 'gamma'];
    server.activity.items.push(messageItem(api, link.receiver, link.at, link));
    // 받은 교차 세션 메시지에는 같은 (시각·seq)의 `user` 항목이 함께 옵니다(허브는 그대로 둡니다).
    server.activity.items.push(api.activityItem(link.receiver, 'user', link.at, {
      seq: link.seq,
      value: `<cross-session-message from="local_${link.sender || 'x'}" from-name="${link.label}">본문 앞부분`,
      host: receiver.host,
    }));
  }
  if (withList) {
    for (const [key, session] of Object.entries(fixture.sessions)) {
      server.sessions.set(session.id, row(session.id, {
        host: session.host,
        host_id: session.hostId,
        name: session.title,
        project: session.project,
        kind: key === 'child' ? 'headless' : 'interactive',
        parent_session_id: key === 'child' ? 'a-main' : null,
        lineage_kind: key === 'child' ? 'spawned' : null,
        entrypoint: key === 'child' ? 'sdk-cli' : 'claude-desktop',
        display_state: states[key],
        state: states[key],
        state_since: iso(now - ages[key] + MINUTE),
        started_at: iso(now - ages[key]),
        last_event_at: iso(now - 2 * MINUTE),
      }));
    }
  }
  return fixture;
}

// 흐름 그림의 메시지 화살표 노드들입니다(차례대로).
const flowArrows = (page) => {
  const root = flowRoot(page);
  return root ? flowByClass(root, 'cf-msg-arrow') : [];
};

async function messagePathScenario(env) {
  const SECOND = 1000;
  const OTHER_STRIP = 24;
  const BAND_MID = 16.5;

  await env.check('FlowModel: session_message 항목은 링크로 들어가고 같은 link_id는 교체되며 늦게 온 옛 상태는 더 강한 매칭을 덮지 않습니다', () => {
    const T = Date.UTC(2026, 11, 12, 12, 0, 0);
    const model = env.flowModel.create({ clock: () => T });
    assert.equal(model.links.size, 0, '처음에는 링크가 없습니다');
    // 보낸 세션을 모르는(`none`) 외부 노드가 보낸 것입니다.
    const itemOf = (over) => Object.assign({
      session_id: 'b-worker', kind: 'session_message', at: new Date(T - MINUTE).toISOString(),
      link_id: 7, receiver_session: 'b-worker', sender_session: null, sender_label: '외부 발신',
      sender_kind: 'local', matched_by: 'none', title: '베타 워커', host: 'mac-b',
    }, over);
    assert.equal(model.apply(itemOf()), true);
    assert.equal(model.links.size, 1);
    assert.equal(model.links.get('l:7').matchedBy, 'none');
    assert.equal(model.links.get('l:7').sender, null);
    // 모양이 갖춰지지 않은 항목(시각을 읽을 수 없음·받는 세션 없음)은 받지 않습니다.
    assert.equal(model.apply({ session_id: 'b-worker', kind: 'session_message', at: 'soon', link_id: 8 }), false);
    assert.equal(model.apply({ kind: 'session_message', at: new Date(T).toISOString(), link_id: 9 }), false);
    assert.equal(model.links.size, 1);
    // 같은 link_id의 재발행(지연 보낸 쪽 격상)은 두 개로 늘지 않고 교체합니다.
    assert.equal(model.apply(itemOf({
      sender_session: 'a-main', sender_label: '알파 메인', sender_kind: 'session', matched_by: 'name+tool',
    })), true);
    assert.equal(model.links.size, 1);
    assert.equal(model.links.get('l:7').matchedBy, 'name+tool');
    assert.equal(model.links.get('l:7').sender, 'a-main');
    assert.equal(model.links.get('l:7').senderLabel, '알파 메인');
    // 늦게 도착한 옛 상태(읽기 응답)는 더 강한 매칭을 덮지 않습니다. 비어 있는 이름만 보완합니다.
    model.apply(itemOf({ sender_session: null, sender_label: '옛 이름', matched_by: 'none', title: '' }));
    assert.equal(model.links.get('l:7').matchedBy, 'name+tool');
    assert.equal(model.links.get('l:7').sender, 'a-main');
    assert.equal(model.links.get('l:7').senderLabel, '알파 메인');
    // `/api/v1/links` 행 모양(`id`·`ts`·`sender_name`)도 같은 링크로 들어갑니다.
    assert.equal(model.applyLink({
      id: 7, ts: new Date(T - MINUTE).toISOString(), receiver_session: 'b-worker',
      receiver_name: '베타 워커', sender_session: 'a-main', sender_name: '알파 메인',
      matched_by: 'name+tool',
    }), true);
    assert.equal(model.links.size, 1);
    assert.equal(model.links.get('l:7').receiverLabel, '베타 워커');
  });

  await env.check('FlowModel.layout: 보낸 줄→받은 줄 화살표, 접힌 하위 실행은 부모 갈래, 화면 밖·외부 보낸 쪽은 "다른 세션" 띠에서 출발합니다', () => {
    const T = Date.UTC(2026, 11, 12, 12, 0, 0);
    const clock = { now: T };
    const model = env.flowModel.create({ clock: () => clock.now });
    const session = (id, host, title, kind, parent, started) => model.applySession({
      session_id: id, host, title, kind: kind || 'interactive', parent_session_id: parent || null,
      state: 'working', state_since: new Date(T - 30 * MINUTE).toISOString(),
      started_at: new Date(started).toISOString(),
    });
    session('c-mac-c', 'mac-c', '감마 미니', null, null, T - 3 * HOUR);
    session('a-main', 'mac-b', '알파 메인', null, null, T - 2 * HOUR);
    session('b-worker', 'mac-b', '베타 워커', null, null, T - HOUR);
    session('a-child', 'mac-b', '알파의 하위 실행', 'headless', 'a-main', T - 20 * MINUTE);
    const isoAt = (ms) => new Date(ms).toISOString();
    const put = (id, at, sender, matched, receiver) => model.apply({
      session_id: receiver, host: receiver === 'c-mac-c' ? 'mac-c' : 'mac-b', kind: 'session_message',
      at: isoAt(at), seq: 1, link_id: id, receiver_session: receiver, sender_session: sender,
      sender_label: '보낸 쪽', sender_kind: sender ? 'session' : 'local', matched_by: matched,
      title: '받은 쪽 제목',
    });

    // 링크가 없으면 띠도 화살표도 없고 좌표는 그대로입니다(기존 그림이 1px도 바뀌지 않습니다).
    let laid = model.layout(T, 10 * MINUTE, 900);
    assert.equal(laid.otherStrip, null);
    assert.deepEqual(laid.arrows, []);
    assert.equal(laid.lanes[0].y, 22);

    // 보낸 줄이 화면에 있는 링크둘: 띠가 없어도 줄 자리는 그대로입니다.
    put(1, T - 6 * MINUTE, 'a-main', 'name+tool', 'b-worker');
    put(2, T - 5 * MINUTE, 'c-mac-c', 'name', 'b-worker');
    laid = model.layout(T, 10 * MINUTE, 900);
    assert.equal(laid.otherStrip, null, '보낸 쪽이 모두 화면에 있으면 띠가 없습니다');
    assert.deepEqual(laid.lanes.map((lane) => [lane.id, lane.y]),
      [['a-main', 22], ['b-worker', 68], ['c-mac-c', 114]]);
    assert.equal(laid.arrows.length, 2);
    const [first, second] = laid.arrows;
    assert.equal(first.senderLaneId, 'a-main');
    assert.equal(first.receiverLaneId, 'b-worker');
    assert.equal(first.y1, 22 + BAND_MID, '보낸 줄의 띠 가운데에서');
    assert.equal(first.y2, 68 + BAND_MID, '받는 줄의 띠 가운데로');
    assert.equal(second.y1, 114 + BAND_MID);
    assert.equal(second.y2, 68 + BAND_MID);
    assert.equal(second.fresh, false, '5분 전 메시지는 흐리게 그립니다');
    assert.equal(first.fromOtherStrip, false);
    // 방향은 보낸 쪽 → 받는 쪽이고 시각 자리는 표식과 같은 규칙입니다.
    assert.ok(first.x < second.x, '늦게 온 것이 오른쪽("지금" 쪽)입니다');

    // 접힌 하위 실행이 보낸 것: 부모 줄의 하위 실행 갈래에서 출발합니다.
    put(3, T - 4 * MINUTE, 'a-child', 'name+tool', 'c-mac-c');
    // 외부 노드(`none`)와 화면에 없는 세션이 보낸 것: 맨 위 "다른 세션" 띠에서 출발합니다.
    put(4, T - 3 * MINUTE, null, 'none', 'c-mac-c');
    put(5, T - 2 * MINUTE, 'x-gone', 'name+tool', 'b-worker');
    // 받는 줄이 화면에 없는 링크(읽기로만 들어온 것)는 그리지 않습니다.
    model.applyLink({
      id: 6, ts: isoAt(T - MINUTE), receiver_session: 'z-nowhere', receiver_name: '어딘가',
      sender_session: 'a-main', sender_label: '알파', matched_by: 'name+tool',
    });
    // 창 밖(10분 전보다 이전)의 링크도 그리지 않습니다.
    put(7, T - 11 * MINUTE, 'a-main', 'name+tool', 'b-worker');
    laid = model.layout(T, 10 * MINUTE, 900);
    assert.equal(laid.arrows.length, 5);
    assert.ok(laid.otherStrip, '화면 밖 보낸 족이 있으면 띠가 있습니다');
    assert.equal(laid.otherStrip.label, '다른 세션');
    assert.equal(laid.otherStrip.height, OTHER_STRIP);
    assert.equal(laid.otherStrip.midY, 22 + OTHER_STRIP / 2);
    // 띠가 생기면 줄은 그만큼 아래로 밀립니다.
    assert.deepEqual(laid.lanes.map((lane) => [lane.id, lane.y]),
      [['a-main', 22 + OTHER_STRIP], ['b-worker', 68 + OTHER_STRIP], ['c-mac-c', 114 + OTHER_STRIP]]);
    assert.equal(laid.height, (22 + OTHER_STRIP) + 3 * 46 + 8);
    const byLink = new Map(laid.arrows.map((arrow) => [arrow.linkId, arrow]));
    const fromChild = byLink.get(3);
    assert.equal(fromChild.senderLaneId, 'a-main', '접힌 하위 실행은 부모 줄에 붙습니다');
    assert.ok(fromChild.y1 > (22 + OTHER_STRIP) + 20 && fromChild.y1 <= (22 + OTHER_STRIP) + 45,
      `하위 실행 갈래의 자리에서 출발합니다: ${fromChild.y1}`);
    assert.equal(fromChild.y2, (114 + OTHER_STRIP) + BAND_MID);
    const external = byLink.get(4);
    assert.equal(external.fromOtherStrip, true);
    assert.equal(external.senderLaneId, '__other__');
    assert.equal(external.y1, laid.otherStrip.midY);
    assert.equal(external.dashed, true, '보낸 세션을 모르는 것은 점선입니다');
    assert.equal(external.matchedBy, 'none');
    assert.equal(external.senderId, null);
    assert.equal(external.senderName, '보낸 쪽');
    assert.equal(external.receiverName, '받은 쪽 제목');
    const gone = byLink.get(5);
    assert.equal(gone.fromOtherStrip, true, '화면에 없는 세션도 띠에서 출발합니다');
    assert.equal(gone.dashed, false);
    assert.equal(gone.senderId, 'x-gone');
    assert.equal(gone.senderName, '보낸 쪽', '보낸 쪽 이름은 링크가 줍니다');
    // 접힌 하위 실행 → 자기 부모: 같은 줄 안에서 갈래(33)에서 부모 띠(16.5)로 가는 짧은 화살표입니다.
    put(8, T - 90 * SECOND, 'a-child', 'name+tool', 'a-main');
    laid = model.layout(T, 10 * MINUTE, 900);
    assert.equal(laid.arrows.length, 6);
    const toParent = laid.arrows.find((arrow) => arrow.linkId === 8);
    assert.equal(toParent.senderLaneId, 'a-main');
    assert.equal(toParent.receiverLaneId, 'a-main');
    assert.ok(toParent.y1 > toParent.y2, '갈래에서 위로(부모 띠로) 갑니다');
    // 갈래가 그려지지 않는 하위 실행(아직 시작 전)은 부모 띠의 같은 점에 붙어 한 점짜리 화살표가
    // 되므로 그리지 않습니다.
    model.applySession({
      session_id: 'a-future', host: 'mac-b', title: '시작 전 하위 실행', kind: 'headless',
      parent_session_id: 'a-main', state: 'working',
      state_since: new Date(T + 5 * MINUTE).toISOString(),
      started_at: new Date(T + 5 * MINUTE).toISOString(),
    });
    put(9, T - 80 * SECOND, 'a-future', 'name+tool', 'a-main');
    laid = model.layout(T, 10 * MINUTE, 900);
    assert.equal(laid.arrows.length, 6, '한 점에 붙는 화살표는 그리지 않습니다');
    // 도착 직후(강조 시간 안)만 진하게 그립니다. 강조 시간은 그리는 쪽이 정합니다.
    put(10, T - 2 * SECOND, 'a-main', 'name+tool', 'b-worker');
    laid = model.layout(T, 10 * MINUTE, 900, { highlightMs: 4000 });
    const fresh = laid.arrows.find((arrow) => arrow.linkId === 10);
    assert.equal(fresh.fresh, true);
    assert.equal(laid.arrows.find((arrow) => arrow.linkId === 1).fresh, false);
    assert.equal(model.layout(T, 10 * MINUTE, 900, { highlightMs: 0 }).arrows.find((arrow) => arrow.linkId === 10).fresh, false);
    // "임시 실행 모두 보기"면 하위 실행이 자기 줄을 가지므로 거기서 출발합니다.
    const flat = model.layout(T, 10 * MINUTE, 900, { showAllHeadless: true });
    assert.equal(flat.arrows.find((arrow) => arrow.linkId === 3).senderLaneId, 'a-child');
    // 이름 없는 링크 행의 보낸 쪽 제목은 보낸 세션의 제목(줄이 있으면) 또는 id의 앞 8자입니다.
    model.applyLink({
      id: 11, ts: isoAt(T - 70 * SECOND), receiver_session: 'b-worker', sender_session: 'x-unnamed-1234',
      sender_label: '', matched_by: 'name',
    });
    model.applyLink({
      id: 12, ts: isoAt(T - 65 * SECOND), receiver_session: 'b-worker', sender_session: 'a-child',
      sender_label: '', matched_by: 'name',
    });
    laid = model.layout(T, 10 * MINUTE, 900);
    assert.equal(laid.arrows.find((arrow) => arrow.linkId === 11).senderName, 'x-unname');
    assert.equal(laid.arrows.find((arrow) => arrow.linkId === 12).senderName, '알파의 하위 실행');
    // 창 밖으로 충분히 나간 링크는 치웁니다.
    clock.now = T + 15 * MINUTE;
    model.prune(clock.now, 10 * MINUTE);
    assert.equal(model.links.size, 0, '창 밖으로 나간 링크는 지워집니다');
  });

  await env.check('흐름 화면: 읽어 온 session_message로 보낸 줄→받는 줄 화살표를 그리고 화면 밖 보낸 쪽은 "다른 세션" 띠에서 출발합니다', async () => {
    const api = env.makeApi();
    const fixture = seedMessages(api, true);
    const page = await openPage(env, api, '#/flow?win=10m');
    const root = flowRoot(page);
    const clock = flowClockOf(api.now);
    // 320px 그림: 트랙은 x=158부터 "지금" 선(304)까지 10분.
    const xOf = (at) => Math.round((304 - ((api.now - at) / (10 * MINUTE)) * 146) * 10) / 10;
    // 줄 순서는 기기 → 시작 시각입니다. 화면 밖 보낸 쪽(외부 노드)이 있어 띠가 먼저 있습니다.
    const strip = flowByClass(root, 'cf-other')[0];
    assert.equal(strip.hasAttribute('hidden'), false, '띠가 보입니다');
    assert.equal(flowByClass(strip, 'cf-other-label')[0].textContent, '다른 세션');
    assert.match(flowTips(strip)[0].textContent, /^다른 세션: 화면에 없는 세션/);
    assert.deepEqual(flowLanes(page).map((lane) => lane.dataset.session), ['a-main', 'b-worker', 'c-mac-c']);
    assert.equal(flowLanes(page)[0].getAttribute('style'), 'transform:translateY(46px)');
    const arrows = flowArrows(page);
    assert.equal(arrows.length, 5, '링크마다 화살표 하나입니다(같은 (시각·seq)의 user 항목은 표식일 뿐입니다)');
    const read = (arrow) => {
      const path = flowByClass(arrow, 'cf-msg-path')[0];
      const head = flowByClass(arrow, 'cf-msg-head')[0];
      const d = path.getAttribute('d');
      return {
        link: arrow.dataset.link,
        sender: arrow.dataset.sender,
        receiver: arrow.dataset.receiver,
        cls: arrow.getAttribute('class'),
        d,
        hit: flowByClass(arrow, 'cf-msg-hit')[0].getAttribute('d'),
        head: head.getAttribute('points'),
        stroke: path.getAttribute('stroke-width'),
        tip: flowTips(arrow)[0].textContent,
        order: arrow.childNodes.map((node) => node.tagName.toLowerCase()),
      };
    };
    const [fromAlpha, fromGamma, fromBeta, external, fromChild] = arrows.map(read);
    // 차례는 시각 차례(오래된 것부터)입니다.
    assert.deepEqual(arrows.map((arrow) => Number(arrow.dataset.link)), [101, 102, 103, 104, 105]);
    // 노드 하나는 설명, 누르기(설명 보기) 자리, 곡선, 화살촉입니다(굵기·흐림은 CSS 클래스가 정합니다).
    assert.deepEqual(fromAlpha.order, ['title', 'path', 'path', 'polygon']);
    assert.equal(flowByClass(arrows[0], 'cf-msg-path')[0].getAttribute('stroke-width'), null);
    assert.equal(fromAlpha.sender, 'a-main');
    assert.equal(fromAlpha.receiver, 'b-worker');
    assert.equal(fromAlpha.cls, 'cf-msg-arrow', '오래된 메시지는 흐리게(강조 없이) 그립니다');
    assert.deepEqual(fromAlpha.order, ['title', 'path', 'path', 'polygon']);
    // 곡선은 시각 위치에서 보낸 줄의 띠 가운데(92+16.5)로부터 받는 줄의 띠 가운데(138+16.5)까지이고
    // 화살촉이 받는 줄을 가리킵니다.
    const x101 = String(xOf(fixture.links[0].at));
    assert.ok(fromAlpha.d.startsWith(`M${x101},62.5Q`), fromAlpha.d);
    assert.ok(fromAlpha.head.startsWith(`${x101},108.5 `), fromAlpha.head);
    assert.equal(fromAlpha.hit, fromAlpha.d, '누르기(설명 보기) 자리는 곡선을 따라갑니다');
    assert.equal(fromAlpha.tip,
      '알파 메인 → 베타 워커 · ' + clock(fixture.links[0].at));
    // 기기가 다른 줄 사이(mac-c → mac-b)도 이웁니다.
    assert.equal(fromGamma.sender, 'c-mac-c');
    assert.ok(fromGamma.d.startsWith(`M${xOf(fixture.links[1].at)},154.5Q`), fromGamma.d);
    // `tool`로 짝지은 것은 설명에 "시각으로 짐작함"이 붙습니다.
    assert.equal(fromBeta.cls, 'cf-msg-arrow');
    assert.equal(fromBeta.tip,
      '별칭 베타 → 감마 <미니>: #1 · ' + clock(fixture.links[2].at) + '\n시각으로 짐작함');
    // 외부 노드(`none`)는 "다른 세션" 띠(가운데 34)에서 출발하는 점선이고 설명에 한계를 적습니다.
    assert.equal(external.cls, 'cf-msg-arrow is-dashed');
    assert.equal(external.sender, '', '보낸 세션을 모릅니다');
    assert.ok(external.d.startsWith(`M${xOf(fixture.links[3].at)},34Q`), external.d);
    assert.equal(external.tip,
      '원격 브리지 → 감마 <미니>: #1 · ' + clock(fixture.links[3].at) + '\n보낸 세션을 모름');
    // 접힌 하위 실행(a-child)이 보낸 것은 알파 줄의 하위 실행 갈래에서 출발합니다.
    assert.equal(fromChild.sender, 'a-child');
    assert.equal(fromChild.receiver, 'c-mac-c');
    const alphaY = 46;
    assert.ok(/,(\d+(\.\d)?)Q/.test(fromChild.d));
    const childY = Number(/,(\d+(\.\d)?)Q/.exec(fromChild.d)[1]);
    assert.ok(childY >= alphaY + 33 && childY <= alphaY + 41, `갈래의 자리(${alphaY + 33}~${alphaY + 41}): ${childY}`);
    // 화살표 층은 줄 위의 층에 있고 설명 글에 본문이 없습니다.
    const layer = flowByClass(root, 'cf-arrows')[0];
    assert.deepEqual(layer.childNodes, arrows);
    assert.ok(root.childNodes.indexOf(layer) > root.childNodes.indexOf(flowByClass(root, 'cf-lanes')[0]));
    assert.ok(!arrows.some((arrow) => arrow.textContent.includes('본문 앞부분')));
    // 링크는 활동 데이터(응답·SSE의 `session_message` 항목)로 얹습니다. 따로 읽지 않습니다.
    assert.ok(!urls(api.calls).some((url) => url.startsWith('/api/v1/links')));
  });

  await env.check('흐름 화면: 링크가 없으면 띠와 화살표 층의 노드가 없고 좌표는 그대로입니다', async () => {
    const api = env.makeApi();
    seedFlow(api);
    const page = await openPage(env, api, '#/flow');
    await settle(120);
    assert.equal(flowByClass(flowRoot(page), 'cf-other')[0].hasAttribute('hidden'), true);
    assert.deepEqual(flowArrows(page), []);
    assert.equal(flowLanes(page)[0].getAttribute('style'), 'transform:translateY(22px)');
    assert.equal(flowRoot(page).getAttribute('height'), String(22 + 3 * 46 + 8));
  });

  await env.check('흐름 화면: SSE session_message에 화살표가 바로 생기고 잠깐 강조되었다가 흐려지며, 같은 link_id의 격상은 교체합니다', async () => {
    const api = env.makeApi();
    seedFlow(api);
    const page = await openPage(env, api, '#/flow');
    await settle(150);
    assert.deepEqual(flowArrows(page), []);
    const seen = flowCalls(api).length;
    // 늦게 도착한 보낸 쪽 전에는 보낸 세션을 모릅니다(`none`): "다른 세션" 띠에서 출발하는 점선.
    const when = Date.now();
    const first = messageItem(api, 's-wait', when, {
      id: 201, seq: 70, sender: null, label: '외부 발신', matched: 'none', receiverTitle: '입력 대기 세션',
    });
    page.live().emit('activity', first);
    page.live().emit('activity', api.activityItem('s-wait', 'user', when, { seq: 70, value: '<cross-session-message from="local_x">본문' }));
    await settle();
    assert.equal(flowCalls(api).length, seen, '실시간 항목으로 다시 읽지 않습니다');
    let arrows = flowArrows(page);
    assert.equal(arrows.length, 1);
    assert.equal(arrows[0].dataset.link, '201');
    assert.equal(arrows[0].getAttribute('class'), 'cf-msg-arrow is-fresh is-dashed', '도착 직후에는 진하게(점선)');
    assert.deepEqual(arrows[0].childNodes.map((node) => node.tagName.toLowerCase()), ['title', 'path', 'path', 'polygon']);
    const strip = flowByClass(flowRoot(page), 'cf-other')[0];
    assert.equal(strip.hasAttribute('hidden'), false);
    assert.equal(flowLanes(page)[0].getAttribute('style'), 'transform:translateY(46px)');
    assert.equal(flowTips(arrows[0])[0].textContent,
      '외부 발신 → 입력 대기 세션 · ' + flowClockOf(api.now)(when) + '\n보낸 세션을 모름');
    // 지연 보낸 족 격상: 같은 link_id로 stronger 매칭이 다시 오면 두 개로 늘지 않고 교체합니다.
    page.live().emit('activity', messageItem(api, 's-wait', when, {
      id: 201, seq: 70, sender: 's-mac-c', label: '미니 세션', matched: 'name+tool', receiverTitle: '입력 대기 세션',
    }));
    await settle();
    arrows = flowArrows(page);
    assert.equal(arrows.length, 1, '같은 링크는 하나입니다');
    assert.equal(arrows[0].dataset.link, '201');
    assert.equal(arrows[0].dataset.sender, 's-mac-c');
    assert.equal(arrows[0].getAttribute('class'), 'cf-msg-arrow is-fresh', '점선이 풀립니다');
    assert.equal(flowTips(arrows[0])[0].textContent,
      '미니 세션 → 입력 대기 세션 · ' + flowClockOf(api.now)(when));
    // 보낸 쪽(s-mac-c)이 화면에 있으므로 띠는 더는 필요 없습니다. 줄은 제자리로 올라옵니다.
    assert.equal(flowByClass(flowRoot(page), 'cf-other')[0].hasAttribute('hidden'), true);
    assert.equal(flowLanes(page)[0].getAttribute('style'), 'transform:translateY(22px)');
    // mac-c 줄(114)의 띠 가운데에서 입력 대기 줄(68)의 띠 가운데로 갑니다.
    const upgradedPath = flowByClass(arrows[0], 'cf-msg-path')[0].getAttribute('d');
    assert.ok(/M[\d.]+,130.5Q/.test(upgradedPath), upgradedPath);
    assert.ok(flowByClass(arrows[0], 'cf-msg-head')[0].getAttribute('points')
      .startsWith(upgradedPath.slice(1).split(',')[0] + ',84.5 '), '화살촉은 받는 줄의 띠를 가리킵니다');
    // 강조 시간(4초)이 지나면 흐려집니다(화살표는 남습니다).
    await settle(4300);
    arrows = flowArrows(page);
    assert.equal(arrows.length, 1);
    assert.equal(arrows[0].getAttribute('class'), 'cf-msg-arrow');
  });

  await env.check('흐름 화면: 화면에 없는 세션(필터·창 밖)이 보낸 것은 "다른 세션" 띠에서 출발하고, 받는 세션의 첫 항목이면 줄을 만들어 닿습니다', async () => {
    const api = env.makeApi();
    seedFlow(api);
    const page = await openPage(env, api, '#/flow');
    await settle(150);
    const when = Date.now();
    // 보낸 세션을 알지만 그 줄이 화면에 없습니다(창 안에 활동이 없는 세션).
    page.live().emit('activity', messageItem(api, 's-wait', when, {
      id: 202, seq: 71, sender: 'x-idle', label: '한가한 세션', matched: 'name', receiverTitle: '입력 대기 세션',
    }));
    await settle();
    let arrows = flowArrows(page);
    assert.equal(arrows.length, 1);
    assert.equal(arrows[0].dataset.sender, 'x-idle');
    assert.equal(arrows[0].getAttribute('class'), 'cf-msg-arrow is-fresh');
    assert.equal(flowByClass(flowRoot(page), 'cf-other')[0].hasAttribute('hidden'), false, '띠가 보입니다');
    assert.ok(/,34Q/.test(flowByClass(arrows[0], 'cf-msg-path')[0].getAttribute('d')), '띠의 가운데에서 출발합니다');
    assert.equal(flowTips(arrows[0])[0].textContent,
      '한가한 세션 → 입력 대기 세션 · ' + flowClockOf(api.now)(when));
    // 받는 세션의 첫 항목이 세션 사이 메시지이면(응답에 세션 행이 없는 때) 줄을 만들어
    // 화살표가 닿을 곳이 생깁니다. 다른 항목이 줄을 만드는 것과 같은 규칙입니다.
    page.live().emit('activity', messageItem(api, 'z-nowhere', when, {
      id: 203, seq: 72, sender: 's-wait', label: '입력 대기 세션', matched: 'name+tool', receiverTitle: '어딘가 세션',
    }));
    await settle();
    arrows = flowArrows(page);
    assert.deepEqual(flowLanes(page).map((lane) => lane.dataset.session),
      ['s-ended', 's-wait', 's-mac-c', 'z-nowhere']);
    assert.equal(arrows.length, 2);
    assert.equal(arrows[1].dataset.receiver, 'z-nowhere');
    assert.equal(arrows[1].dataset.sender, 's-wait');
    assert.equal(arrows[1].getAttribute('class'), 'cf-msg-arrow is-fresh');
    // 띠(24px) 아래에서 둘째 줄인 입력 대기 줄(92)의 띠 가운데에서 셋째 줄(138)로 갑니다.
    const sentPath = flowByClass(arrows[1], 'cf-msg-path')[0].getAttribute('d');
    assert.ok(/M[\d.]+,108.5Q/.test(sentPath), sentPath);
    assert.ok(flowByClass(arrows[1], 'cf-msg-head')[0].getAttribute('points')
      .startsWith(sentPath.slice(1).split(',')[0] + ',154.5 '), '화살촉은 받는 줄의 띠를 가리킵니다');
  });

  await env.check('다시보기: 범위의 링크를 시각 차례로 재생하고 진행 막대를 옮기면 그 시각까지의 화살표만 그립니다', async () => {
    const api = env.makeApi();
    const base = api.now;
    const fixture = seedMessages(api);
    // 다시보기는 받은 기간 그대로를 한 번에 읽습니다. 링크 시각을 범위 안(10·15·20·25·30분 지점)에 둡니다.
    const from = base - 40 * MINUTE;
    const to = base - SECOND;
    const offsets = [10, 15, 20, 25, 30];
    api.server.activity.items = [];
    fixture.links.forEach((link, index) => {
      const at = from + offsets[index] * MINUTE;
      api.server.activity.items.push(messageItem(api, link.receiver, at, link));
      api.server.activity.items.push(api.activityItem(link.receiver, 'user', at, {
        seq: link.seq, value: '본문 앞부분', host: link.host || 'mac-b',
      }));
    });
    const page = await openPage(env, api,
      '#/flow?from=' + encodeURIComponent(api.iso(from)) + '&to=' + encodeURIComponent(api.iso(to)));
    await settle(60);
    const seek = page.document.getElementById('flow-seek');
    // 범위의 시작부터 60배로 재생합니다. 첫 링크(10분 지점) 전에는 화살표가 없습니다.
    assert.deepEqual(flowArrows(page), [], '첫 링크 전에는 화살표가 없습니다');
    // 첫 링크의 4.5분 뒤로 옮깁니다. 강조 시간(가상 시간 4초 × 60배 = 4분)이 지나 흐립니다.
    seek.value = String(14.5 * MINUTE);
    seek.dispatch('input');
    await settle(60);
    let arrows = flowArrows(page);
    assert.deepEqual(arrows.map((arrow) => Number(arrow.dataset.link)), [101]);
    assert.equal(arrows[0].getAttribute('class'), 'cf-msg-arrow');
    // 강조 시간 안(링크 2분 뒤)으로 옮기면 진하게 그립니다.
    seek.value = String(12 * MINUTE);
    seek.dispatch('input');
    await settle(60);
    arrows = flowArrows(page);
    assert.deepEqual(arrows.map((arrow) => Number(arrow.dataset.link)), [101]);
    assert.equal(arrows[0].getAttribute('class'), 'cf-msg-arrow is-fresh');
    // 그림은 늘 (가상 시각의) 최근 10분 창입니다. 26분 지점에는 창 안(16~26분)의 링크만 보입니다.
    seek.value = String(26 * MINUTE);
    seek.dispatch('input');
    await settle(60);
    assert.deepEqual(flowArrows(page).map((arrow) => Number(arrow.dataset.link)), [103, 104]);
    assert.equal(flowByClass(flowRoot(page), 'cf-other')[0].hasAttribute('hidden'), false, '외부 노드의 링크가 있어 띠가 있습니다');
    // 끝까지 가면 창은 30~40분이라 마지막 링크(접힌 하위 실행이 보낸 것)만 남습니다.
    seek.value = String(40 * MINUTE);
    seek.dispatch('input');
    await settle(60);
    assert.deepEqual(flowArrows(page).map((arrow) => Number(arrow.dataset.link)), [105]);
    assert.equal(flowByClass(flowRoot(page), 'cf-other')[0].hasAttribute('hidden'), true);
    assert.deepEqual(flowLanes(page).map((lane) => lane.dataset.session), ['a-main', 'b-worker', 'c-mac-c']);
    assert.equal(flowArrows(page)[0].dataset.sender, 'a-child', '접힌 하위 실행이 보낸 것은 부모 줄에서 출발합니다');
    // 다시 처음으로 돌아가면(모형을 다시 만듭니다) 화살표도 사라집니다.
    seek.value = String(9 * MINUTE);
    seek.dispatch('input');
    await settle(60);
    assert.deepEqual(flowArrows(page), []);
  });

  await env.check('구조 맵: "메시지 경로" 체크박스는 기본 켜짐이고 끄면 주소(?links=0)·그림 요청·내려받기가 따라갑니다', async () => {
    const api = env.makeApi();
    seed(api);
    const page = await openPage(env, api, '#/map');
    const element = (id) => page.document.getElementById(id);
    const mapCalls = () => api.calls.map((call) => call.url).filter((url) => url.startsWith('/api/v1/map.svg'));
    const offCalls = () => mapCalls().filter((url) => url.includes('links=0')).length;
    assert.equal(element('map-links').checked, true, '기본은 켜짐입니다');
    assert.equal(page.location.hash, '#/map', '켜져 있으면 주소에 적지 않습니다');
    assert.ok(mapCalls().every((url) => !url.includes('links=')), '요청에 links가 없습니다(허브 기본)');
    assert.ok(!element('map-download').href.includes('links='));
    const offBefore = offCalls();
    element('map-links').checked = false;
    element('map-links').dispatch('change');
    await settle();
    assert.equal(page.location.hash, '#/map?links=0');
    assert.equal(offCalls(), offBefore + 1, '끄면 딱 한 번 `links=0`으로 다시 받습니다');
    assert.match(element('map-download').href, /links=0$/);
    // 시점·임시 실행 토글과 함께 남습니다.
    element('map-headless').checked = true;
    element('map-headless').dispatch('change');
    await settle();
    assert.equal(page.location.hash, '#/map?headless=all&links=0');
    assert.match(element('map-download').href, /headless=all&links=0$/);
    // 다시 켜면 주소에서 빠집니다.
    element('map-links').checked = true;
    element('map-links').dispatch('change');
    await settle();
    assert.equal(page.location.hash, '#/map?headless=all');
    assert.equal(mapCalls().at(-1), '/api/v1/map.svg?headless=all');
    // 주소로 열면 그대로 복원됩니다.
    const offReloaded = offCalls();
    const reloaded = await openPage(env, api, '#/map?links=0');
    assert.equal(reloaded.document.getElementById('map-links').checked, false);
    assert.equal(reloaded.location.hash, '#/map?links=0');
    assert.ok(offCalls() > offReloaded, '그림 요청도 `links=0`입니다');
  });

  await env.check('구조 맵: 세션 사이 메시지가 실시간으로 오면 지금의 그림을 다시 받습니다', async () => {
    const api = env.makeApi();
    seed(api);
    const page = await openPage(env, api, '#/map');
    // 다시 접속한 뒤 1초 뒤에 한 번 다시 받는 것이 끝난 뒤부터 셉니다.
    await settle(1300);
    const count = () => api.calls.map((call) => call.url).filter((url) => url.startsWith('/api/v1/map.svg')).length;
    const seen = count();
    // 다른 종류의 활동 항목로는 다시 받지 않습니다.
    page.live().emit('activity', api.activityItem('s-wait', 'tool', Date.now(), { value: 'Read', seq: 90 }));
    await settle(1200);
    assert.equal(count(), seen, '도구 항목에는 그림이 바뀌지 않습니다');
    page.live().emit('activity', messageItem(api, 's-wait', Date.now(), {
      id: 301, seq: 91, sender: 's-mac-c', label: '미니 세션', matched: 'name+tool', receiverTitle: '입력 대기 세션',
    }));
    await settle(1200);
    assert.equal(count(), seen + 1, '세션 사이 메시지가 오면 1초 뒤 한 번 다시 받습니다');
  });

  await env.check('SeqModel: 받은 항목과 보낸 링크를 "다른 세션" 세로줄의 화살표로 묶고 교차 머리글의 사용자 항목은 그 자리를 대신합니다', () => {
    const Seq = env.seqModel;
    const T = Date.UTC(2026, 11, 12, 12, 0, 0);
    const at = (ms) => new Date(T + ms).toISOString();
    const header = (name) => `<cross-session-message from="local_b" from-name="${name}">\n본문 앞부분`;
    // 제목에 mermaid 문법 글자가 든 상대 세션입니다.
    const hostile = '감마; <미니>: #1 {x}"y"';
    const items = [
      { at: at(0), seq: 1, session_id: 'me', kind: 'user', text: '첫 프롬프트' },
      // 받은 교차 세션 메시지: 같은 (시각·seq)의 `user` 항목과 `session_message` 항목이 함께 옵니다.
      { at: at(1000), seq: 2, session_id: 'me', kind: 'user', text: header('베타 워커') },
      {
        at: at(1000), seq: 2, session_id: 'me', kind: 'session_message', link_id: 1,
        receiver_session: 'me', sender_session: 'beta', sender_label: '베타 워커',
        sender_kind: 'session', matched_by: 'name+tool', title: '나',
      },
      { at: at(2000), seq: 3, session_id: 'me', kind: 'tool', tool: 'SendMessage' },
      // 보낸 세션을 모르는 것(`none`): 외부 노드.
      {
        at: at(6000), seq: 4, session_id: 'me', kind: 'session_message', link_id: 3,
        receiver_session: 'me', sender_session: null, sender_label: '원격 브리지',
        sender_kind: 'bridge', matched_by: 'none', title: '나',
      },
      { at: at(6000), seq: 4, session_id: 'me', kind: 'user', text: header('원격 브리지') },
      // 링크가 없는 옛 교차 메시지: 머리글의 보낸 쪽 이름(XML 엔티티를 풀어)으로 그립니다.
      { at: at(7000), seq: 5, session_id: 'me', kind: 'user', text: header('&quot;따옴표&quot; &amp; <b>') },
      // 머리글이 200자에서 잘려 닫는 `>`가 없는 것도 사용자 메시지로 그리지 않습니다.
      { at: at(7500), seq: 6, session_id: 'me', kind: 'user', text: '<cross-session-message from="local_x" from-na' },
      // 비슷한 이름의 다른 태그는 교차 메시지가 아닙니다(허브 `parse_header`와 같습니다).
      { at: at(7600), seq: 7, session_id: 'me', kind: 'user', text: '<cross-session-message-extra from-name="x">' },
      { at: at(8000), seq: 8, session_id: 'me', kind: 'subagent_stop', agent_type: 'Explore' },
      { at: at(9000), seq: 9, session_id: 'me', kind: 'assistant' },
    ];
    const links = [
      {
        id: 1, ts: at(1000), receiver_session: 'me', receiver_name: '나', sender_session: 'beta',
        sender_name: '베타 세션', sender_label: '베타 워커', matched_by: 'name+tool',
      },
      {
        id: 2, ts: at(2200), receiver_session: 'gamma', receiver_name: hostile, sender_session: 'me',
        sender_label: 'me', matched_by: 'name+tool',
      },
      {
        id: 3, ts: at(6000), receiver_session: 'me', receiver_name: '나', sender_session: null,
        sender_label: '원격 브리지', matched_by: 'none',
      },
      {
        id: 4, ts: at(3300), receiver_session: 'delta', receiver_name: '델타 세션', sender_session: 'me',
        sender_label: 'me', matched_by: 'tool',
      },
      // 다른 세션끼리 주고받은 것은 이 세션의 대화 흐름과 무관합니다.
      {
        id: 9, ts: at(4000), receiver_session: 'delta', receiver_name: '델타 세션', sender_session: 'beta',
        sender_name: '베타 세션', matched_by: 'name',
      },
    ];

    // messages: 시각 차로이고 같은 link_id는 한 번만 셉니다.
    const messages = Seq.messages(items, links, 'me');
    assert.deepEqual(messages.map((message) => [message.linkId, message.dir, message.peer, message.title, message.matchedBy]), [
      [1, 'in', 'beta', '베타 세션', 'name+tool'],
      [2, 'out', 'gamma', hostile, 'name+tool'],
      [4, 'out', 'delta', '델타 세션', 'tool'],
      [3, 'in', null, '원격 브리지', 'none'],
    ]);
    // 세션 id가 없으면 어떤 링크가 이 세션의 것인지 알 수 없어 아무것도 묶지 않습니다.
    assert.deepEqual(Seq.messages(items, links, ''), []);
    assert.deepEqual(Seq.messages(items, links, 'other'), []);

    const model = Seq.build(items, { title: '나', sessionId: 'me', links });
    // 세로줄: 사용자, 세션, 서브에이전트, 그 뒤 "다른 세션"(id X).
    assert.deepEqual(model.lanes.map((lane) => [lane.id, lane.kind, lane.label]),
      [['U', 'user', '사용자'], ['S', 'session', '나'], ['A1', 'agent', 'Explore'], ['X', 'other', '다른 세션']]);
    assert.deepEqual(model.rows.map((row) => row.kind),
      ['user', 'msg_in', 'tools', 'msg_out', 'msg_out', 'msg_in', 'msg_in', 'msg_in', 'user', 'agent_stop', 'assistant']);
    const [ask, fromBeta, , toGamma, toDelta, fromRemote, orphan, cut, plain] = model.rows;
    assert.equal(ask.label, '첫 프롬프트');
    // 받은 것: "다른 세션" → 세션. 글은 상대 제목이고 `peer`는 상세 화면 주소입니다.
    assert.deepEqual([fromBeta.from, fromBeta.to, fromBeta.label, fromBeta.peer, fromBeta.matchedBy],
      ['other', 'session', '베타 세션', 'beta', 'name+tool']);
    assert.equal(fromBeta.note, '보낸 세션: 베타 세션');
    // 머리글 글을 가진 사용자 항목은 그 자리를 메시지 행에 내주고 두 번 그려지지 않습니다.
    assert.equal(model.rows.filter((row) => row.kind === 'user').length, 2);
    // 보낸 것: 세션 → "다른 세션". 글은 받는 세션 제목이고 `tool`로 짝지은 것은 설명에 적습니다.
    assert.deepEqual([toGamma.from, toGamma.to, toGamma.label, toGamma.peer, toGamma.matchedBy],
      ['session', 'other', hostile, 'gamma', 'name+tool']);
    assert.equal(toGamma.note, '받는 세션: ' + hostile);
    assert.equal(toDelta.note, '받는 세션: 델타 세션');
    // 보낸 세션을 모르는 것은 링크가 없고 한계를 적습니다.
    assert.deepEqual([fromRemote.from, fromRemote.label, fromRemote.peer, fromRemote.matchedBy],
      ['other', '원격 브리지', null, 'none']);
    assert.equal(fromRemote.note, '보낸 세션: 원격 브리지\n보낸 세션을 모름');
    // 링크가 없는 옛 교차 메시지도 머리글의 이름으로 "다른 세션"에서 온 것입니다.
    assert.equal(orphan.label, '"따옴표" & <b>');
    assert.equal(orphan.peer, null);
    assert.equal(cut.label, '다른 세션', '잘린 머리글에서는 이름을 읽을 수 없습니다');
    assert.equal(plain.label, '<cross-session-message-extra from-name="x">', '다른 태그는 그냥 프롬프트입니다');
    assert.equal(model.hidden, 0);
    assert.equal(model.exchanges, 2, '주고받기는 사람이 보낸 메시지로만 셉니다');

    // `sessionId`를 주지 않으면(옛 호출) 세션 사이 메시지 항목은 무시하고 머리글 글만 다룹니다.
    const legacy = Seq.build(items, { title: '나' });
    assert.deepEqual(legacy.lanes.map((lane) => lane.id), ['U', 'S', 'A1', 'X']);
    assert.deepEqual(legacy.rows.map((row) => row.kind),
      ['user', 'msg_in', 'tools', 'msg_in', 'msg_in', 'msg_in', 'user', 'agent_stop', 'assistant']);

    // 좌표: "다른 세션" 세로줄은 그림 전체이고 받은 화살표는 거기서, 보낸 화살표는 거기로 갑니다.
    const laid = Seq.layout(model, { width: 640 });
    const xs = new Map(laid.lanes.map((lane) => [lane.key, lane.x]));
    // 사용자(134)·세션(406)는 서브에이전트 수와 무관하고, 오른쪽 절반(226px)을 서브에이전트와
    // "다른 세션"이 나눕니다(가운데 57·170).
    assert.deepEqual([...xs.values()], [134, 406, 463, 576]);
    const other = laid.lanes[3];
    assert.equal(other.from, 0);
    assert.equal(other.until, laid.height);
    const arrows = laid.lines.filter((line) => line.part === 'arrow');
    const inArrow = arrows.find((line) => line.kind === 'msg_in');
    assert.deepEqual([inArrow.x1, inArrow.x2, inArrow.anchor, inArrow.href],
      [xs.get('other'), xs.get('session'), 'end', '#/s/beta']);
    const outArrow = arrows.find((line) => line.kind === 'msg_out');
    assert.deepEqual([outArrow.x1, outArrow.x2, outArrow.anchor, outArrow.href],
      [xs.get('session'), xs.get('other'), 'start', '#/s/gamma']);
    // 보낸 세션을 모르는 것만 점선이고 링크가 없습니다.
    assert.deepEqual(arrows.map((line) => [line.kind, line.dashed, line.href]),
      [['user', false, ''], ['msg_in', false, '#/s/beta'], ['msg_out', false, '#/s/gamma'],
        ['msg_out', false, '#/s/delta'], ['msg_in', true, ''], ['msg_in', true, ''], ['msg_in', true, ''],
        ['user', false, ''], ['agent_stop', true, ''], ['assistant', false, '']]);
    // 글은 화살표 길이(170px)에 맞춰 자르고 전체는 행의 `label`에 남습니다.
    assert.equal(outArrow.text, '감마; <미니>: #1 {x}…');
    assert.equal(outArrow.row.label, hostile);

    // mermaid: 참가자 X(다른 세션)가 늘어나고 상대 제목도 seqSafe를 거칩니다.
    const text = Seq.toMermaid(model);
    const lines = text.split('\n');
    assert.equal(lines[0], 'sequenceDiagram');
    assert.deepEqual(lines.slice(1, 5), [
      'participant U as 사용자',
      'participant S as 나',
      'participant A1 as Explore',
      'participant X as 다른 세션',
    ]);
    assert.ok(lines.includes('X->>S: 베타 세션'));
    assert.ok(lines.includes('S->>X: 감마； ＜미니＞： ＃1 ｛x｝＂y＂'), 'mermaid 문법 글자는 전각으로');
    // 보낸 세션을 모르는 것(`none`·짝이 없는 머리글)은 점선 화살표이고 제목도 seqSafe를 거칩니다.
    assert.ok(lines.includes('X-->>S: 원격 브리지'));
    assert.ok(lines.includes('S->>X: 델타 세션'));
    assert.ok(lines.includes('X-->>S: ＂따옴표＂ & ＜b＞'), '머리글의 XML 엔티티를 풀고 이스케이프합니다');
    assert.ok(lines.includes('X-->>S: 다른 세션'));
    // 한 문장이 한 줄이고 아이디·화살표만 정해진 꼴이라 제목이 문장의 머리가 되지 않습니다.
    const message = /^(U|S|A\d+|X)(-->>|->>)(U|S|A\d+|X): (.*)$/;
    for (const line of lines.slice(1, -1)) {
      const found = message.exec(line) || /^Note (right of|over) S: (.*)$/.exec(line) ||
        /^participant (U|S|A\d+|X) as (.*)$/.exec(line);
      assert.ok(found, `아는 문장입니다: ${JSON.stringify(line)}`);
      assert.ok(!/[";#{}`<>]/.test(found.at(-1)), `금친 글자가 없습니다: ${line}`);
    }
    assert.ok(lines.includes('U->>S: ＜cross-session-message-extra from-name=＂x＂＞'));
    assert.equal(lines.at(-1), '');
    // 세션 사이 메시지가 없으면 "다른 세션" 세로줄은 없습니다.
    assert.deepEqual(Seq.build([{ at: at(0), seq: 1, session_id: 'me', kind: 'user', text: '안녕' }],
      { title: '나', sessionId: 'me', links: [] }).lanes.map((lane) => lane.id), ['U', 'S']);
  });
}

// 세션 상세("대화 흐름"·이벤트 목록)용 픽스처입니다. 알파(a-main)가 베타·외부 노드에서 받고
  // 감마·베타로 보낸 세션 사이 메시지가 활동 항목·링크·이벤트에 들어 있습니다.
function seedDetailMessages(api) {
  const { server, row, activitySession, activityItem, event, iso, now } = api;
  const at = (minutesAgo) => now - minutesAgo * MINUTE;
  const hostile = '감마; <미니>: #1 {x}"y"';
  const put = (id, extra) => server.sessions.set(id, row(id, extra));
  put('a-main', { name: '알파 메인', entrypoint: 'claude-desktop', last_event_at: iso(at(4)) });
  put('b-worker', { name: '베타 워커', entrypoint: 'claude-desktop', display_state: 'waiting_input', state: 'waiting_input' });
  put('c-mac-c', { host: 'mac-c', host_id: 2, name: hostile, entrypoint: 'claude-desktop' });
  server.activity.sessions = [activitySession('a-main', { title: '알파 메인', started_at: iso(at(30)) })];
  const header = (from, name) => `<cross-session-message from="${from}" from-name="${name}">\n비밀 본문 앞부분`;
  const received = (seq, minutesAgo, link, excerpt) => [
    activityItem('a-main', 'user', at(minutesAgo), { seq, value: excerpt }),
    {
      at: iso(at(minutesAgo)), seq, session_id: 'a-main', host: 'mac-b', kind: 'session_message',
      link_id: link.id, receiver_session: 'a-main', sender_session: link.sender_session,
      sender_label: link.sender_label, sender_kind: link.sender_kind, matched_by: link.matched_by,
      title: '알파 메인', project: row('x').project,
    },
  ];
  const l301 = api.link(301, at(9), 'a-main', { sender: 'b-worker', senderName: '베타 워커', receiverName: '알파 메인' });
  const l302 = api.link(302, at(8) + 200, 'c-mac-c', { sender: 'a-main', senderName: '알파 메인', receiverName: hostile });
  const l303 = api.link(303, at(7), 'a-main', { senderLabel: '원격 브리지', senderKind: 'bridge', receiverName: '알파 메인' });
  const l304 = api.link(304, at(6), 'a-main', {
    sender: 'c-mac-c', senderName: hostile, senderLabel: '별칭 감마', matchedBy: 'tool', receiverName: '알파 메인',
  });
  const l305 = api.link(305, at(4), 'b-worker', {
    sender: 'a-main', senderName: '알파 메인', receiverName: '베타 워커', matchedBy: 'name',
  });
  server.links = [l305, l304, l303, l302, l301];
  server.activity.items = [
    activityItem('a-main', 'user', at(10), { seq: 4, value: '첫 프롬프트' }),
    ...received(5, 9, l301, header('local_b', '베타 워커')),
    ...received(7, 7, l303, header('bridge:session_r', '원격 브리지')),
    ...received(8, 6, l304, header('local_c', '별칭 감마')),
    activityItem('a-main', 'assistant', at(5), { seq: 9 }),
  ];
  const ev = (seq, name, extra) => event(seq, name, Object.assign({ ts: iso(at(10) + (seq - 4) * 60000) }, extra));
  server.events.set('a-main', [
    ev(10, 'PreToolUse', { tool_name: 'SendMessage', ts: iso(at(4) - 100) }),
    ev(9, 'Stop'),
    ev(8, 'UserPromptSubmit', { prompt_excerpt: header('local_c', '별칭 감마') }),
    ev(7, 'UserPromptSubmit', { prompt_excerpt: header('bridge:session_r', '원격 브리지') }),
    ev(6, 'PreToolUse', { tool_name: 'SendMessage' }),
    ev(5, 'UserPromptSubmit', { prompt_excerpt: header('local_b', '베타 워커') }),
    ev(4, 'UserPromptSubmit', { prompt_excerpt: '첫 프롬프트' }),
    ev(3, 'PreToolUse', { tool_name: 'Read', ts: iso(at(10) - 5000) }),
  ]);
  return { at, hostile, clock: flowClockOf(now) };
}

// 상세의 대화 흐름 그림에서 종류가 `kind`인 행들의 (화살표 클래스, 글, 링크 주소, 설명)입니다.
function seqRows(page, kind) {
  return seqLines(page).filter((line) => line.dataset.kind === kind).map((line) => {
    const link = flowByClass(line, 'cs-peer-link')[0] || null;
    return {
      arrow: seqArrow(line).getAttribute('class'),
      label: seqPart(line, 'cs-label'),
      href: link ? link.getAttribute('href') : null,
      tip: flowTips(line)[0].textContent,
      line,
      link,
    };
  });
}

async function messageDetailScenario(env) {
  const SECOND = 1000;
  await env.check('세션 상세 대화 흐름: "다른 세션" 세로줄이 생기고 받은 메시지는 거기서, 보낸 메시지는 거기로 화살표가 가며 글은 상대 제목입니다', async () => {
    const api = env.makeApi();
    const fixture = seedDetailMessages(api);
    const page = await openPage(env, api, '#/s/a-main');
    const view = readers(page);
    const clock = fixture.clock;
    const at = fixture.at;
    // 링크는 이 세션으로 걸러 읽습니다(받은 것과 보낸 것이 함께 옵니다).
    const linkCalls = api.calls.filter((call) => call.url.startsWith('/api/v1/links?'));
    assert.ok(linkCalls.length >= 1);
    assert.ok(linkCalls.every((call) => call.url.startsWith('/api/v1/links?session=a-main&')));
    // 세로줄: 사용자, 세션, "다른 세션"(점선 세로줄).
    assert.deepEqual(seqLanes(page).map((lane) => [seqPart(lane, 'cs-lane-label'), flowTips(lane)[0].textContent]),
      [['사용자', '사용자'], ['알파 메인', '알파 메인'], ['다른 세션', '다른 세션 (다른 Claude 세션과 주고받은 메시지)']]);
    const lives = flowByClass(seqRoot(page, 'body'), 'cs-life');
    assert.deepEqual(lives.map((line) => line.getAttribute('class')),
      ['cs-life', 'cs-life', 'cs-life cs-life-other']);
    const [userX, sessionX, otherX] = lives.map((line) => line.getAttribute('x1'));
    // 교차 머리글의 사용자 항목은 메시지 행이 대신합니다(머리글 글이 그대로 나오지 않습니다).
    assert.deepEqual(seqKinds(page), ['user', 'msg_in', 'msg_out', 'msg_in', 'msg_in', 'assistant', 'msg_out']);
    assert.ok(!seqRoot(page, 'body').textContent.includes('cross-session-message'));
    assert.ok(!seqRoot(page, 'body').textContent.includes('비밀 본문'));
    assert.equal(seqPart(seqLines(page)[0], 'cs-label'), '첫 프롬프트');
    const [fromBeta, fromRemote, fromGamma] = seqRows(page, 'msg_in');
    const [toGamma, toBeta] = seqRows(page, 'msg_out');
    // 받은 것: "다른 세션" → 세션. 색은 입력 대기 색(`--waiting`)이고 글은 시작하는 쪽("다른
    // 세션")에 둡니다.
    assert.equal(fromBeta.arrow, 'cs-arrow cs-k-msg_in');
    assert.equal(fromBeta.label, '베타 워커');
    assert.equal(fromBeta.href, '#/s/b-worker');
    assert.equal(fromBeta.tip, '다른 세션에서 받은 메시지 · ' + clock(at(9)) + '\n보낸 세션: 베타 워커');
    assert.equal(seqArrow(fromBeta.line).getAttribute('x1'), otherX);
    assert.equal(seqArrow(fromBeta.line).getAttribute('x2'), String(Number(sessionX) + 6));
    assert.equal(flowByClass(fromBeta.line, 'cs-head')[0].getAttribute('points').startsWith(sessionX + ',19 '), true,
      '화살촉이 세션 세로줄을 가리킵니다');
    assert.equal(flowByClass(fromBeta.link, 'cs-hit').length, 1, '글의 바깥까지 누르기 자리입니다');
    // 보낸 것: 세션 → "다른 세션". 글은 받는 세션 제목(화살표 길이에 맞춰 자르고 전체는 설명에)이고
    // 누르면 그 세션의 상세로 갑니다.
    assert.equal(toGamma.arrow, 'cs-arrow cs-k-msg_out');
    assert.equal(toGamma.label, '감마; <미니>…');
    assert.equal(toGamma.href, '#/s/c-mac-c');
    assert.equal(toGamma.tip, '다른 세션으로 보낸 메시지 · ' + clock(at(8) + 200) + '\n받는 세션: ' + fixture.hostile);
    assert.equal(seqArrow(toGamma.line).getAttribute('x1'), sessionX);
    // 화살표 선은 화살촉 자리(6px)만큼 앞에서 끝나고 화살촉이 "다른 세션" 세로줄에 닿습니다.
    assert.equal(seqArrow(toGamma.line).getAttribute('x2'), String(Number(otherX) - 6));
    assert.equal(flowByClass(toGamma.line, 'cs-head')[0].getAttribute('points').startsWith(otherX + ',19 '), true);
    assert.equal(seqArrow(toGamma.line).getAttribute('y1'), '19');
    assert.equal(toBeta.tip, '다른 세션으로 보낸 메시지 · ' + clock(at(4)) + '\n받는 세션: 베타 워커');
    // 보낸 세션을 모르는 것(`none`)은 점선·빈 화살촉이고 링크가 없으며 설명에 한계를 적습니다.
    assert.equal(fromRemote.arrow, 'cs-arrow cs-k-msg_in is-dashed');
    assert.equal(fromRemote.label, '원격 브리지');
    assert.equal(fromRemote.href, null);
    assert.equal(fromRemote.tip,
      '다른 세션에서 받은 메시지 · ' + clock(at(7)) + '\n보낸 세션: 원격 브리지\n보낸 세션을 모름');
    assert.equal(flowByClass(fromRemote.line, 'cs-head')[0].getAttribute('class'), 'cs-head is-open cs-k-msg_in');
    assert.equal(flowByClass(fromBeta.line, 'cs-head')[0].getAttribute('class'), 'cs-head is-solid cs-k-msg_in');
    // `tool`로 짝지은 것은 링크가 있고 설명에 "시각으로 짐작함"이 붙습니다.
    assert.equal(fromGamma.href, '#/s/c-mac-c');
    assert.equal(fromGamma.tip,
      '다른 세션에서 받은 메시지 · ' + clock(at(6)) + '\n보낸 세션: ' + fixture.hostile + '\n시각으로 짐작함');
    // 보통 행(사용자 메시지·응답)은 그대로입니다. 응답에 걸린 시간은 사람이 보낸 마지막
    // 메시지부터 셉니다.
    assert.equal(seqArrow(seqLines(page)[0]).getAttribute('x1'), userX);
    assert.equal(seqPart(seqLines(page)[5], 'cs-label'), '응답 · 5분 0초');
    assert.equal(seqPart(seqLines(page)[5], 'cs-time'), clock(at(5)));
    assert.equal(seqPart(seqLines(page)[6], 'cs-time'), clock(at(4)));
    // 링크의 세션 id 표기는 페이지의 규칙(encodeURIComponent)을 따르고 누른 대상을 적어 둡니다.
    assert.equal(fromBeta.link.dataset.session, 'b-worker');
  });

  await env.check('세션 상세 대화 흐름: 화살표 이름을 누르면 그 세션의 상세 화면으로 갑니다', async () => {
    const api = env.makeApi();
    seedDetailMessages(api);
    const page = await openPage(env, api, '#/s/a-main');
    const view = readers(page);
    const [, , toGamma] = seqLines(page);
    const link = flowByClass(toGamma, 'cs-peer-link')[0];
    link.click();
    await settle();
    assert.equal(page.location.hash, '#/s/c-mac-c');
    assert.equal(view.element('detail-title').textContent, '감마; <미니>: #1 {x}"y"');
    assert.equal(view.text(view.element('detail-head').querySelector('.where')).startsWith('mac-c ·'), true);
    // 돌아와서 다른 링크(보낸 세션)도 갑니다.
    page.location.hash = '#/s/a-main';
    await settle();
    const fromBeta = seqLines(page)[1];
    flowByClass(fromBeta, 'cs-peer-link')[0].click();
    await settle();
    assert.equal(page.location.hash, '#/s/b-worker');
    assert.equal(view.element('detail-title').textContent, '베타 워커');
  });

  await env.check('세션 상세 이벤트 목록: 세션 사이 메시지는 "← 보낸 세션"·"→ 받는 세션"으로 보이고 상대 세션으로 가는 링크입니다', async () => {
    const api = env.makeApi();
    const fixture = seedDetailMessages(api);
    const page = await openPage(env, api, '#/s/a-main');
    const view = readers(page);
    const list = view.element('timeline');
    const rows = view.kids(list);
    const cell = (li) => {
      const cells = view.kids(li);
      const anchor = li.querySelector('a');
      return [cells[1].textContent, cells[2].textContent, anchor ? anchor.href : null, li.className];
    };
    assert.deepEqual(rows.map(cell), [
      ['보낸 메시지', '→ 베타 워커', '#/s/b-worker', 'ev is-message'],
      ['턴 끝', '', null, 'ev'],
      ['받은 메시지', '← 감마; <미니>: #1 {x}"y"', '#/s/c-mac-c', 'ev is-message'],
      // 보낸 세션을 모르는 것은 이름만 적고 링크가 없습니다.
      ['받은 메시지', '← 원격 브리지', null, 'ev is-message'],
      ['보낸 메시지', '→ 감마; <미니>: #1 {x}"y"', '#/s/c-mac-c', 'ev is-message'],
      ['받은 메시지', '← 베타 워커', '#/s/b-worker', 'ev is-message'],
      ['프롬프트', '“첫 프롬프트”', null, 'ev'],
      ['도구 시작', 'Read', null, 'ev'],
    ]);
    // 머리글 글이나 메시지 본문(앞부분)은 목록에 나오지 않습니다.
    assert.ok(!list.textContent.includes('cross-session-message'));
    assert.ok(!list.textContent.includes('비밀 본문'));
    // 링크의 주소(상대 세션의 상세 조각)로 가면 그 세션의 상세 화면이 열립니다.
    page.location.hash = rows[5].querySelector('a').href;
    await settle();
    assert.equal(page.location.hash, '#/s/b-worker');
    assert.equal(view.element('detail-title').textContent, '베타 워커');
  });

  await env.check('세션 상세: 링크를 읽지 못해도 대화 흐름과 이벤트 목록은 링크 없이 그대로 보입니다', async () => {
    const api = env.makeApi();
    const fixture = seedDetailMessages(api);
    api.server.linksFail = true;
    const page = await openPage(env, api, '#/s/a-main');
    const view = readers(page);
    // 받은 것은 활동 항목만으로도 그려집니다(보낸 것은 링크로만 알 수 있어 빠집니다).
    assert.deepEqual(seqKinds(page), ['user', 'msg_in', 'msg_in', 'msg_in', 'assistant']);
    assert.deepEqual(seqRows(page, 'msg_in').map((row) => [row.label, row.href]), [
      ['베타 워커', '#/s/b-worker'], ['원격 브리지', null], ['별칭 감마', '#/s/c-mac-c'],
    ]);
    const cells = view.kids(view.element('timeline')).map((li) => {
      const parts = view.kids(li).map(view.text);
      const anchor = li.querySelector('a');
      return [parts[1], parts[2], anchor ? anchor.href : null];
    });
    // 받은 것은 머리글의 보낸 쪽 이름으로, 보낸 것은 받는 세션을 알 수 없어 "받는 세션을 모름"으로
    // 적습니다.
    assert.deepEqual(cells, [
      ['보낸 메시지', '→ 받는 세션을 모름', null],
      ['턴 끝', '', null],
      ['받은 메시지', '← 별칭 감마', null],
      ['받은 메시지', '← 원격 브리지', null],
      ['보낸 메시지', '→ 받는 세션을 모름', null],
      ['받은 메시지', '← 베타 워커', null],
      ['프롬프트', '“첫 프롬프트”', null],
      ['도구 시작', 'Read', null],
    ]);
    assert.ok(!view.element('timeline').textContent.includes('cross-session-message'));
    assert.equal(view.element('seq-note').hidden, true, '링크 실패는 대화 흐름의 오류가 아닙니다');
  });

  await env.check('mermaid 내려받기: "다른 세션" 참가자와 받은·보낸 메시지가 들어가고 상대 제목은 이스케이프됩니다', async () => {
    const api = env.makeApi();
    const fixture = seedDetailMessages(api);
    const downloads = [];
    const fakeUrl = {
      createObjectURL: (blob) => {
        downloads.push(blob);
        return 'blob:ccwatch-2';
      },
      revokeObjectURL: () => {},
    };
    class FakeBlob {
      constructor(parts, options) {
        this.parts = parts;
        this.type = options.type;
      }
    }
    const saved = await openPage(env, api, '#/s/a-main', { URL: fakeUrl, Blob: FakeBlob });
    saved.document.getElementById('seq-mermaid').click();
    const clock = fixture.clock;
    const at = fixture.at;
    const hostile = '감마； ＜미니＞： ＃1 ｛x｝＂y＂';
    assert.equal(downloads[0].parts[0], [
      'sequenceDiagram',
      'participant U as 사용자',
      'participant S as 알파 메인',
      'participant X as 다른 세션',
      'U->>S: 첫 프롬프트',
      'X->>S: 베타 워커',
      'S->>X: ' + hostile,
      'X-->>S: 원격 브리지',
      'X->>S: ' + hostile,
      'S->>U: 응답 · 5분 0초',
      'S->>X: 베타 워커',
      '',
    ].join('\n'));
    // 한 문장이 한 줄이고 문법 글자가 남지 않습니다(마지막 빈 줄은 끝의 줄바꿈입니다).
    const lines = downloads[0].parts[0].split('\n');
    for (const line of lines.slice(1, -1)) {
      const found = /^(U|S|X)(-->>|->>)(U|S|X): (.*)$/.exec(line) ||
        /^Note (right of|over) S: (.*)$/.exec(line) || /^participant (U|S|X) as (.*)$/.exec(line);
      assert.ok(found, `아는 문장입니다: ${JSON.stringify(line)}`);
      assert.ok(!/[";#{}<>]/.test(found.at(-1)), `금친 글자가 없습니다: ${line}`);
    }
  });

  await env.check('세션 상세: 실시간으로 받은 메시지는 바로 붙고, 보낸 메시지와 같은 link_id의 격상은 링크를 다시 읽어 한 행으로 유지합니다', async () => {
    const api = env.makeApi();
    const fixture = seedDetailMessages(api);
    const page = await openPage(env, api, '#/s/a-main');
    const clock = fixture.clock;
    const base = () => ['user', 'msg_in', 'msg_out', 'msg_in', 'msg_in', 'assistant', 'msg_out'];
    assert.deepEqual(seqKinds(page), base());
    const linksCalls = () => api.calls.filter((call) => call.url.startsWith('/api/v1/links?')).length;

    // 1. 이 세션이 받은 메시지: 항목이 이 세션에 오면 바로 행이 생깁니다.
    const when = Date.now();
    page.live().emit('activity', messageItem(api, 'a-main', when, {
      id: 306, seq: 40, sender: 'b-worker', label: '베타 워커', matched: 'name', receiverTitle: '알파 메인',
    }));
    assert.deepEqual(seqKinds(page), base().concat(['msg_in']), '기다리지 않고 바로 그립니다');
    assert.equal(seqRows(page, 'msg_in').at(-1).href, '#/s/b-worker');
    assert.equal(seqRows(page, 'msg_in').at(-1).tip,
      '다른 세션에서 받은 메시지 · ' + clock(when) + '\n보낸 세션: 베타 워커');
    // 그 뒤 최근 하루의 항목과 링크를 다시 읽어 같은 행을 유지합니다(두 배로 늘지 않습니다).
    api.server.links.unshift(api.link(306, when, 'a-main', {
      sender: 'b-worker', senderName: '베타 워커', matchedBy: 'name', receiverName: '알파 메인',
    }));
    api.server.activity.items.push(messageItem(api, 'a-main', when, {
      id: 306, seq: 40, sender: 'b-worker', label: '베타 워커', matched: 'name', receiverTitle: '알파 메인',
    }));
    await settle();
    assert.deepEqual(seqKinds(page), base().concat(['msg_in']));
    const seenLinks = linksCalls();
    assert.ok(seenLinks >= 2);

    // 2. 이 세션이 보낸 메시지: 항목은 받는 세션(c-mac-c)에 놓입니다. 링크를 다시 읽어 행이 생깁니다.
    //    (링크의 시각은 받는 쪽 이벤트의 시각이라 이미 지나 있습니다.)
    const sent = Date.now();
    api.server.links.unshift(api.link(307, sent, 'c-mac-c', {
      sender: 'a-main', senderName: '알파 메인', receiverName: '감마; <미니>: #1 {x}"y"',
    }));
    page.live().emit('activity', messageItem(api, 'c-mac-c', sent, {
      id: 307, seq: 60, sender: 'a-main', label: '알파 메인', matched: 'name+tool', receiverTitle: '감마', host: 'mac-c',
    }));
    await settle();
    assert.deepEqual(seqKinds(page), base().concat(['msg_in', 'msg_out']), '보낸 메시지 행이 붙습니다');
    assert.equal(seqRows(page, 'msg_out').at(-1).href, '#/s/c-mac-c');
    assert.ok(linksCalls() > seenLinks, '보낸 메시지는 링크로 알 수 있어 다시 읽습니다');
    // 다른 세션끼리 주고받은 메시지는 이 세션과 무관합니다.
    const unrelated = linksCalls();
    page.live().emit('activity', messageItem(api, 'c-mac-c', sent + 300, {
      id: 308, seq: 61, sender: 'b-worker', label: '베타 워커', matched: 'name', receiverTitle: '감마', host: 'mac-c',
    }));
    await settle(60);
    assert.equal(linksCalls(), unrelated);
    assert.deepEqual(seqKinds(page), base().concat(['msg_in', 'msg_out']));

    // 3. 같은 link_id의 격상: 보낸 세션을 모르던 것(303)이 보낸 세션을 알게 되어 점선이 풀리고
    //    링크가 생깁니다. 행은 하나 그대로입니다.
    const upgraded = api.link(303, fixture.at(7), 'a-main', {
      sender: 'b-worker', senderName: '베타 워커', matchedBy: 'name+tool', receiverName: '알파 메인',
    });
    api.server.links = api.server.links.map((row) => (row.id === 303 ? upgraded : row));
    page.live().emit('activity', {
      at: api.iso(fixture.at(7)), seq: 7, session_id: 'a-main', host: 'mac-b', kind: 'session_message',
      link_id: 303, receiver_session: 'a-main', sender_session: 'b-worker', sender_label: '베타 워커',
      sender_kind: 'session', matched_by: 'name+tool', title: '알파 메인',
    });
    await settle();
    assert.deepEqual(seqKinds(page), base().concat(['msg_in', 'msg_out']), '행 수는 그대로입니다');
    const remote = seqRows(page, 'msg_in')[1];
    assert.equal(remote.tip, '다른 세션에서 받은 메시지 · ' + clock(fixture.at(7)) + '\n보낸 세션: 베타 워커');
    assert.equal(remote.arrow, 'cs-arrow cs-k-msg_in', '점선이 풀립니다');
    assert.equal(remote.href, '#/s/b-worker');
    assert.equal(seqKinds(page).filter((kind) => kind === 'user').length, 1,
      '격상된 메시지가 사용자 메시지로 다시 그려지지 않습니다');
    assert.equal(seqLines(page).filter((line) => line.dataset.kind === 'msg_in' &&
      flowTips(line)[0].textContent.includes(clock(fixture.at(7)))).length, 1, '같은 링크는 한 행입니다');
    // 이벤트 목록도 함께 바뀝니다(머리글만 알던 받은 메시지에 링크가 생깁니다).
    const view = readers(page);
    assert.equal(view.kids(view.element('timeline'))[3].querySelector('a').href, '#/s/b-worker');
    // 늦게 온 옛 상태(`none`)로는 다시 점선이 되지 않습니다.
    page.live().emit('activity', messageItem(api, 'a-main', fixture.at(7), {
      id: 303, seq: 7, sender: null, label: '원격 브리지', matched: 'none', receiverTitle: '알파 메인',
    }));
    await settle();
    assert.equal(seqRows(page, 'msg_in')[1].href, '#/s/b-worker');
  });

  await env.check('세션 상세: 7일보다 오래된 기간의 보낸 메시지도 페이지별 링크 조회로 화살표와 받는 세션 이름이 보입니다', async () => {
    const api = env.makeApi();
    seedDetailMessages(api);
    const { server, row, activitySession, activityItem, event, iso, now } = api;
    const oldAt = now - 8 * DAY_MS + 2 * HOUR;
    server.sessions.set('old-sender', row('old-sender', {
      name: '오래된 보낸이',
      state: 'waiting_input',
      display_state: 'waiting_input',
      started_at: iso(now - 9 * DAY_MS),
      last_event_at: iso(now - 10 * MINUTE),
    }));
    server.activity.sessions.push(activitySession('old-sender', {
      title: '오래된 보낸이',
      started_at: iso(now - 9 * DAY_MS),
    }));
    server.events.set('old-sender', [
      event(20, 'UserPromptSubmit', { ts: iso(now - 10 * MINUTE), prompt_excerpt: '최근 질문' }),
      event(10, 'PreToolUse', { ts: iso(oldAt), tool_name: 'SendMessage' }),
    ]);
    server.activity.items.push(
      activityItem('old-sender', 'tool', oldAt, { seq: 10, value: 'SendMessage' }),
      activityItem('old-sender', 'user', now - 10 * MINUTE, { seq: 20, value: '최근 질문' }),
    );
    server.links.push(
      api.link(401, oldAt + 1000, 'b-worker', {
        sender: 'old-sender',
        senderName: '오래된 보낸이',
        receiverName: '베타 워커',
        matchedBy: 'name+tool',
      }),
    );

    const page = await openPage(env, api, '#/s/old-sender');

    // "이전 더 보기"로 8일 전 페이지까지 거슬러 올라갑니다.
    const view = readers(page);
    for (let step = 0; step < 8; step += 1) {
      const btn = view.element('seq-more');
      if (btn.hidden || btn.disabled) break;
      btn.click();
      await settle();
    }

    // 모든 `/api/v1/links?` 요청은 7일 상한을 넘지 않습니다.
    const linkCalls = api.calls.filter((call) => call.url.startsWith('/api/v1/links?session=old-sender&'));
    assert.ok(linkCalls.length >= 2, '7일 넘는 기간은 나누어 요청합니다');
    const seenRanges = new Set();
    for (const call of linkCalls) {
      const params = new URLSearchParams(call.url.slice(call.url.indexOf('?') + 1));
      const fromMs = Date.parse(params.get('from'));
      const toMs = Date.parse(params.get('to'));
      assert.ok(Number.isFinite(fromMs) && Number.isFinite(toMs) && fromMs < toMs);
      assert.ok(toMs - fromMs <= 7 * DAY_MS, '링크 요청 기간은 7일을 넘지 않습니다: ' + call.url);
      const key = params.get('from') + '|' + params.get('to');
      assert.equal(seenRanges.has(key), false, '이미 읽은 링크 구간은 다시 읽지 않습니다: ' + key);
      seenRanges.add(key);
    }

    // 대화 흐름에 보낸 화살표(세션 → "다른 세션")와 받는 세션 제목·링크가 나타납니다.
    const sentRows = seqRows(page, 'msg_out');
    assert.equal(sentRows.length, 1);
    assert.equal(sentRows[0].href, '#/s/b-worker');
    assert.ok(sentRows[0].tip.includes('받는 세션: 베타 워커'));

    // 이벤트 목록에도 "→ 베타 워커"가 표시됩니다("받는 세션을 모름"이 아닙니다).
    const timelineRows = view.kids(view.element('timeline')).map((row) => row.textContent);
    assert.ok(timelineRows.some((text) => text.includes('→ 베타 워커')), timelineRows.join(' | '));
    assert.ok(!timelineRows.some((text) => text.includes('받는 세션을 모름')));
  });
}

async function runScenarios(env) {
  await flowModelScenario(env);
  await replayModelScenario(env);
  await seqModelScenario(env);
  await usageModelScenario(env);
  await listScenario(env);
  await reloadScenario(env);
  await detailScenario(env);
  await actionScenario(env);
  await mapScenario(env);
  await timelineScenario(env);
  await flowScenario(env);
  await replayScenario(env);
  await seqScenario(env);
  await usageScenario(env);
  await phoneScenario(env);
  await headlessFoldScenario(env);
  await messagePathScenario(env);
  await messageDetailScenario(env);
}

module.exports = { runScenarios };

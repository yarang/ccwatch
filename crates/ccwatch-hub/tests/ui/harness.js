// ccwatch 내장 UI 시험 하네스 (node).
//
// 실행: node harness.js <index.html 경로>
//
// 페이지의 <script>를 아주 작은 가짜 DOM(dom.js)과 가짜 허브 API(api.js) 위에서
// 실행하고, scenarios.js의 확인을 돌립니다. 브라우저가 아닙니다. 확인하는 것은
// "스크립트가 예외 없이 돌고, API를 어떻게 부르며, DOM에 어떤 글자와 클래스를 넣는가"
// 까지입니다. CSS와 화면 배치는 확인하지 못합니다.
//
// 라이브 흐름(M7 2단계)의 순수 모형(`FlowModel`), 다시보기(3단계)의 순수 블록
// (`FlowReplay`: 가상 시계·대본·재생기), 세션 상세의 대화 흐름(4단계)의 순수 블록
// (`SeqModel`: 행으로 묶기·좌표·mermaid 글), 토큰 사용량(M8 2단계)의 순수 블록
// (`UsageModel`: 숫자 표기·표·합계 칸·주소와 요청의 질의)은 DOM도 시계도 모르므로
// 페이지를 띄우지 않고 따로 실행합니다. 페이지 스크립트에서 그 블록의 글을 떼어 내어
// `env.flowModel`·`env.flowReplay`·`env.seqModel`·`env.usageModel`로 scenarios.js에
// 넘깁니다(`blockOf`). 페이지를 띄운 채로 보는 것은 scenarios.js의 flowScenario·
// replayScenario·seqScenario·usageScenario입니다.
//
// 끝내기 전에 반드시 process.exit으로 끝냅니다. 페이지가 걸어 둔 시계(setInterval)가
// node 프로세스를 계속 살려 두기 때문입니다.

'use strict';

const assert = require('node:assert/strict');
const fs = require('node:fs');
const vm = require('node:vm');
const { createDocument, FakeDOMParser } = require('./dom');
const { makeApi } = require('./api');
const { runScenarios } = require('./scenarios');

// 페이지 스크립트에서 순수 블록 하나(`const <이름> = (() => { … })();`)만 떼어 냅니다.
// 블록은 `  const <이름> = (() => {` 줄부터 들여쓰기 두 칸의 `})();` 줄까지이고, 안에서
// DOM(`document`·`els`)·페이지 상태(`state`)·블록 밖의 이름을 쓰지 않습니다. 그래서
// 블록의 몸통을 페이지 없이 실행하면 그대로 돌려받습니다. 떼어 낸 글은 이 node 문맥에서
// 실행합니다(다른 문맥의 배열·객체는 `deepEqual`의 원형 비교에 어긋나므로 `vm`의 새
// 문맥을 쓰지 않습니다).
function blockOf(script, name) {
  const found = new RegExp('  const ' + name + ' = \\(\\(\\) => \\{\\n([\\s\\S]*?)\\n  \\}\\)\\(\\);\\n')
    .exec(script);
  assert.ok(found, `the page script has the ${name} block`);
  return new Function(`return (() => {\n${found[1]}\n})()`)();
}

const flowModelOf = (script) => blockOf(script, 'FlowModel');
const seqModelOf = (script) => blockOf(script, 'SeqModel');
const usageModelOf = (script) => blockOf(script, 'UsageModel');

// 페이지 한 장을 띄웁니다. `initialHash`는 처음 연 주소의 조각입니다. `extra`는 페이지
// 스크립트에 추가로 보이게 할 전역입니다(예: `matchMedia`로 운영 체제의 "움직임 줄이기"를
// 흉내 냄). 같은 값이 이미 있으면 덮어씁니다.
// `boot`·`blockOf`·`flowModelOf`·`seqModelOf`·`usageModelOf`는 다른 도구(그림을 파일로 꺼내 보는
// 일회용 스크립트 따위)도 쓸 수 있게 밖으로 내보냅니다. 시험 목록은 `node harness.js …`로 직접
// 실행했을 때만 돌립니다.
const TEXT_ONLY_TAGS = new Set(['p', 'span', 'a', 'h1', 'h2', 'h3', 'button', 'label']);

function boot(script, html, initialHash, api, extra) {
  const document = createDocument();
  // HTML에 정적으로 있는 요소들(아이디가 있는 것)을 만듭니다.
  const tags = /<([a-zA-Z][\w-]*)([^>]*?)\sid="([^"]+)"([^>]*)>/g;
  for (const found of html.matchAll(tags)) {
    const rest = found[2] + ' ' + found[4];
    const element = document.createElement(found[1]);
    element.id = found[3];
    if (/\bhidden\b/.test(rest)) element.hidden = true;
    const href = /\bhref="([^"]*)"/.exec(rest);
    if (href) element.href = href[1];
    // class 속성도 그대로 둡니다. 정적으로 있는 용기(예: `#detail-facts.facts`)의
    // 배치 규칙을 읽어야 하는 시험(배치 모형)이 있기 때문입니다.
    const cls = /\bclass="([^"]*)"/.exec(rest);
    if (cls) element.className = cls[1];
    // `data-*` 속성도 그대로 둡니다(타임라인의 빠른 기간 단추가 길이를 여기에 둡니다).
    for (const data of rest.matchAll(/\bdata-([\w-]+)="([^"]*)"/g)) {
      element.setAttribute('data-' + data[1], data[2]);
    }
    // 글만 든 요소의 안쪽 글입니다(브라우저의 `textContent`). 페이지가 HTML에서 읽어
    // 두는 글이 있습니다(예: 세션이 없을 때의 안내).
    const tag = found[1].toLowerCase();
    if (TEXT_ONLY_TAGS.has(tag)) {
      const innerStart = found.index + found[0].length;
      const close = html.toLowerCase().indexOf(`</${tag}>`, innerStart);
      if (close >= 0) {
        element.textContent = html
          .slice(innerStart, close)
          .replace(/<[^>]*>/g, '')
          .replace(/\s+/g, ' ')
          .trim();
      }
    }
    document.body.appendChild(element);
  }
  // 정적 요소는 평평하게(body 바로 아래) 둡니다. 그래서 사라지는 조상 가운데 시험이
  // 필요로 하는 것이 하나 있습니다. `#rows` 는 실제로는 `table.sessions` 안의
  // `tbody` 인데, 카드의 글 규칙이 모두 `.sessions …` 자손 선택자입니다. 조상의
  // class 를 `#rows` 에 물려 주어 그 규칙들이 카드에 적용되는 것으로 읽히게
  // 합니다(배치 모형, M4 §5). 페이지 스크립트는 이 class 를 쓰지 않습니다.
  const rows = document.getElementById('rows');
  if (rows) rows.className = 'sessions';
  // `<select>`의 정적인 `<option>`들입니다. 값은 HTML에 적힌 그대로입니다. 가짜 DOM의
  // `<select>`는 브라우저처럼 이 목록에 없는 값을 받지 않으므로, 스크립트가 넣는 값이
  // HTML과 어긋나면 시험이 알게 됩니다.
  for (const found of html.matchAll(/<select id="([^"]+)">([\s\S]*?)<\/select>/g)) {
    const select = document.getElementById(found[1]);
    assert.ok(select, `#${found[1]} is in the markup`);
    for (const option of found[2].matchAll(/<option value="([^"]*)">([^<]*)<\/option>/g)) {
      const element = document.createElement('option');
      element.value = option[1];
      element.textContent = option[2];
      select.appendChild(element);
    }
  }

  // 주소 조각입니다. 브라우저처럼 바뀌면 잠시 뒤 `hashchange`가 일어납니다.
  let hash = initialHash || '';
  const hashListeners = [];
  const location = {};
  Object.defineProperty(location, 'hash', {
    get: () => hash,
    set: (value) => {
      const next = String(value).startsWith('#') ? String(value) : '#' + String(value);
      if (next === hash) return;
      hash = next;
      setTimeout(() => {
        for (const listener of hashListeners) listener({ type: 'hashchange' });
      }, 0);
    },
  });
  const historyCalls = [];
  const history = {
    replaceState(_state, _title, url) {
      historyCalls.push(String(url));
      const at = String(url).indexOf('#');
      hash = at < 0 ? '' : String(url).slice(at);
    },
  };

  // 글자 고르기입니다. Clipboard API가 없을 때의 대체 경로에 쓰입니다. 누르면 브라우저처럼
  // 해제됩니다. 해제하지 않으면 그 뒤의 행 누르기가 "글자를 고르는 중"으로 무시됩니다.
  const selection = {
    ranges: [],
    isCollapsed: true,
    removeAllRanges() {
      this.ranges = [];
      this.isCollapsed = true;
    },
    addRange(range) {
      this.ranges.push(range);
      this.isCollapsed = false;
    },
  };
  document.beforeClick = () => selection.removeAllRanges();

  // 실시간 연결(EventSource)입니다. 시험이 `live().emit(...)`으로 메시지를 흘립니다.
  const sources = [];
  class EventSource {
    constructor(url) {
      this.url = url;
      this.listeners = new Map();
      this.closed = false;
      sources.push(this);
      setTimeout(() => {
        if (!this.closed && this.onopen) this.onopen();
      }, 0);
    }

    addEventListener(type, listener) {
      if (!this.listeners.has(type)) this.listeners.set(type, []);
      this.listeners.get(type).push(listener);
    }

    close() {
      this.closed = true;
    }

    emit(type, data) {
      for (const listener of this.listeners.get(type) || []) {
        listener({ type, data: JSON.stringify(data) });
      }
    }
  }

  // 페이지 스크립트가 쓰는 전역입니다. `vm`의 새 문맥에는 ECMAScript 표준 내장
  // (`Map`, `Date`, `Promise`…)만 들어 있고 브라우저·Node가 주는 것은 없습니다. 그래서
  // `URLSearchParams`와 타이머, `console`까지 직접 넘겨야 합니다. 빠뜨리면 스크립트가
  // 첫 실행에서 참조 오류로 죽습니다.
  const sandbox = {
    console,
    document,
    location,
    history,
    navigator: {},
    URLSearchParams,
    fetch: (url, init) => api.fetch(String(url), init || {}),
    EventSource,
    // 구조 맵·타임라인의 SVG 글을 XML로 읽습니다(M6 2·3단계).
    DOMParser: FakeDOMParser,
    getSelection: () => selection,
    addEventListener: (type, listener) => {
      if (type === 'hashchange') hashListeners.push(listener);
    },
    setTimeout,
    clearTimeout,
    setInterval,
    clearInterval,
    // 흐름 보기(M7 2단계)의 그리기 예정입니다. 브라우저처럼 다음 틱에 한 번 부르고
    // 취소할 수 있는 번호를 돌려줍니다. `ResizeObserver`는 없어서(브라우저마다 다른
    // 것을 흉내 내지 않습니다) 페이지는 열 때만 너비를 재습니다.
    requestAnimationFrame: (callback) => setTimeout(() => callback(Date.now()), 16),
    cancelAnimationFrame: (id) => clearTimeout(id),
  };
  Object.assign(sandbox, extra || {});
  sandbox.window = sandbox;
  vm.runInContext(script, vm.createContext(sandbox), { filename: 'ui/index.html#script' });

  return {
    document,
    sandbox,
    location,
    historyCalls,
    selection,
    // 아직 열려 있는 실시간 연결 중 마지막 것입니다.
    live: () => sources.filter((source) => !source.closed).pop() || null,
  };
}

async function main() {
  const htmlPath = process.argv[2];
  if (!htmlPath) {
    console.error('usage: node harness.js <index.html>');
    process.exit(2);
  }
  const html = fs.readFileSync(htmlPath, 'utf8');
  const found = /<script>([\s\S]*?)<\/script>/.exec(html);
  assert.ok(found, 'the page has a <script>');
  const script = found[1];

  const failures = [];
  // 페이지 안에서 처리하지 않은 거부는 버그입니다.
  process.on('unhandledRejection', (error) => {
    failures.push(error);
  });

  let checks = 0;
  async function check(name, run) {
    try {
      await run();
      checks += 1;
    } catch (error) {
      failures.push(name);
      console.error(`FAIL ${name}\n${error && error.stack ? error.stack : error}\n`);
    }
  }

  await runScenarios({
    boot, makeApi, script, html, check,
    flowModel: blockOf(script, 'FlowModel'),
    flowReplay: blockOf(script, 'FlowReplay'),
    seqModel: blockOf(script, 'SeqModel'),
    usageModel: blockOf(script, 'UsageModel'),
  });

  if (failures.length > 0) {
    console.error(`UI script: ${failures.length} of ${checks + failures.length} checks failed`);
    process.exit(1);
  }
  console.log(`UI script: ${checks} checks passed`);
  process.exit(0);
}

module.exports = { boot, blockOf, flowModelOf, seqModelOf, usageModelOf };

if (require.main === module) {
  main().catch((error) => {
    console.error(error && error.stack ? error.stack : error);
    process.exit(1);
  });
}

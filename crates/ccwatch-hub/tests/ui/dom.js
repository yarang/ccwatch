// ccwatch 내장 UI 시험용 아주 작은 가짜 DOM입니다 (node).
//
// 브라우저가 아닙니다. 페이지 스크립트가 쓰는 DOM 기능만 구현합니다. 확인하는 것은
// "스크립트가 예외 없이 돌고, API를 어떻게 부르며, DOM에 어떤 글자와 클래스를 넣는가"
// 까지입니다. CSS와 화면 배치는 확인하지 못합니다.
//
// 구조 맵(M6 2단계)을 위해 문서 사건(`visibilitychange`)·초점(`activeElement`)·
// `importNode`와 아주 작은 XML 판독기(`DOMParser`)도 있습니다. 흐름 보기(M7 2단계)를
// 위해 SVG 요소를 만드는 `createElementNS`도 있습니다.
//
// 쓰는 쪽은 harness.js입니다.

'use strict';

const ELEMENT = 1;
const TEXT = 3;
const FRAGMENT = 11;

class FakeNode {
  constructor() {
    this.ownerDocument = null;
    this.parentNode = null;
    this.childNodes = [];
  }

  get firstChild() {
    return this.childNodes[0] || null;
  }

  appendChild(node) {
    // 조각(fragment)은 자기 자신이 아니라 자식들을 넣습니다.
    if (node.nodeType === FRAGMENT) {
      for (const child of node.childNodes.slice()) this.appendChild(child);
      node.childNodes = [];
      return node;
    }
    if (node.parentNode) node.parentNode.removeChild(node);
    node.parentNode = this;
    this.childNodes.push(node);
    return node;
  }

  removeChild(node) {
    const at = this.childNodes.indexOf(node);
    if (at < 0) throw new Error('removeChild: not a child');
    this.childNodes.splice(at, 1);
    node.parentNode = null;
    return node;
  }

  replaceChildren(...nodes) {
    for (const child of this.childNodes) {
      this.releaseFocus(child);
      child.parentNode = null;
    }
    this.childNodes = [];
    for (const node of nodes) {
      // 글자 노드는 이 노드의 문서가 만듭니다. 문서가 여럿일 때 서로 섞이지 않습니다.
      const maker = this.nodeType === 9 ? this : this.ownerDocument;
      this.appendChild(typeof node === 'string' ? maker.createTextNode(node) : node);
    }
  }

  contains(node) {
    return this.childNodes.some((child) => child === node || child.contains(node));
  }

  // 브라우저처럼 문서에서 빠지는 요소(또는 그 자손)에 초점이 있으면 초점을 풉니다.
  releaseFocus(node) {
    const doc = this.nodeType === 9 ? this : this.ownerDocument;
    let at = doc.activeElement || null;
    while (at && at !== node) at = at.parentNode;
    if (at === node) doc.activeElement = null;
  }

  // 이름이 같은 자손 요소들입니다(문서와 요소 모두에 있습니다).
  getElementsByTagName(name) {
    const wanted = String(name).toLowerCase();
    const out = [];
    walk(this, (node) => {
      if (node.nodeType === ELEMENT && node.tagName.toLowerCase() === wanted) out.push(node);
    });
    return out;
  }
}

class FakeText extends FakeNode {
  constructor(data) {
    super();
    this.nodeType = TEXT;
    this.data = String(data);
  }

  get textContent() {
    return this.data;
  }

  set textContent(value) {
    this.data = String(value);
  }
}

function classListOf(element) {
  const classes = () => element.className.split(/\s+/).filter(Boolean);
  return {
    add: (...names) => {
      const all = classes();
      for (const name of names) {
        if (!all.includes(name)) all.push(name);
      }
      element.className = all.join(' ');
    },
    remove: (...names) => {
      element.className = classes().filter((name) => !names.includes(name)).join(' ');
    },
    contains: (name) => classes().includes(name),
  };
}

function datasetOf(element) {
  const attributeOf = (key) => 'data-' + String(key).replace(/[A-Z]/g, (c) => '-' + c.toLowerCase());
  return new Proxy({}, {
    get: (_target, key) => element.getAttribute(attributeOf(key)),
    set: (_target, key, value) => {
      element.setAttribute(attributeOf(key), String(value));
      return true;
    },
    has: (_target, key) => element.hasAttribute(attributeOf(key)),
  });
}

// 선택자: `tag`, `.class`, `#id`를 한데 쓴 것과 자손 결합(공백), 그리고 쉼표 목록입니다.
function parseCompound(part) {
  const match = /^([a-zA-Z]*)((?:[.#][\w-]+)*)$/.exec(part);
  const out = { tag: '', classes: [], id: '' };
  if (!match) return out;
  out.tag = match[1].toUpperCase();
  const rest = /([.#])([\w-]+)/g;
  let found;
  while ((found = rest.exec(match[2]))) {
    if (found[1] === '.') out.classes.push(found[2]);
    else out.id = found[2];
  }
  return out;
}

function matchesCompound(element, compound) {
  if (compound.tag && element.tagName.toUpperCase() !== compound.tag) return false;
  if (compound.id && element.id !== compound.id) return false;
  const classes = element.className.split(/\s+/);
  return compound.classes.every((name) => classes.includes(name));
}

function matchesSelector(element, selector) {
  return selector.split(',').some((alternative) => {
    const parts = alternative.trim().split(/\s+/).map(parseCompound);
    if (!matchesCompound(element, parts[parts.length - 1])) return false;
    let node = element.parentNode;
    for (let at = parts.length - 2; at >= 0; at -= 1) {
      while (node && node.nodeType !== 9 && !matchesCompound(node, parts[at])) {
        node = node.parentNode;
      }
      if (!node || node.nodeType === 9) return false;
      node = node.parentNode;
    }
    return true;
  });
}

function walk(node, visit) {
  for (const child of node.childNodes) {
    visit(child);
    walk(child, visit);
  }
}

class FakeElement extends FakeNode {
  constructor(tag) {
    super();
    this.nodeType = ELEMENT;
    this.tagName = tag.toUpperCase();
    this.attributes = new Map();
    this.listeners = new Map();
    this.className = '';
    this.classList = classListOf(this);
    this.dataset = datasetOf(this);
    // 브라우저가 요소에 기본으로 두는 성질입니다.
    this._value = '';
    this.checked = false;
    this.disabled = false;
    this.type = '';
    this.href = '';
    this.title = '';
    this.label = '';
    this.dateTime = '';
    this.selected = false;
    this.namespaceURI = '';
    this.nodeName = tag;
  }

  get id() {
    const value = this.attributes.get('id');
    return value === undefined ? '' : value;
  }

  set id(value) {
    this.attributes.set('id', String(value));
  }

  // 브라우저는 요소의 이름을 대문자로 돌려주지 않습니다. 가짜 DOM은 태그(`tagName`)를
  // 대문자로 두므로 만들 때 받은 글자를 `nodeName`에 그대로 둡니다.
  getAttributeNames() {
    return [...this.attributes.keys()];
  }

  focus() {
    if (this.ownerDocument) this.ownerDocument.activeElement = this;
  }

  setAttribute(name, value) {
    this.attributes.set(name, String(value));
  }

  getAttribute(name) {
    const value = this.attributes.get(name);
    return value === undefined ? null : value;
  }

  hasAttribute(name) {
    return this.attributes.has(name);
  }

  removeAttribute(name) {
    this.attributes.delete(name);
  }

  get hidden() {
    return this.hasAttribute('hidden');
  }

  set hidden(value) {
    if (value) this.setAttribute('hidden', '');
    else this.removeAttribute('hidden');
  }

  get textContent() {
    return this.childNodes.map((child) => child.textContent).join('');
  }

  set textContent(value) {
    this.replaceChildren(this.ownerDocument.createTextNode(value));
  }

  // `<select>`의 `<option>` 자손들입니다(`<optgroup>` 안의 것도 포함). 브라우저의
  // `select.options`와 같습니다.
  get options() {
    const out = [];
    walk(this, (node) => {
      if (node.tagName === 'OPTION') out.push(node);
    });
    return out;
  }

  // `<select>`의 값은 브라우저처럼 골라진 `<option>`의 값입니다. 그 목록에 없는 값을
  // 넣으면 아무것도 고르지 않아 빈 글자가 됩니다. 그래서 HTML의 `<option value>`와
  // 스크립트가 넣는 값이 어긋나면 시험이 알게 됩니다. 그 밖의 요소는 그냥 성질입니다.
  get value() {
    if (this.tagName !== 'SELECT') return this._value;
    const picked = this.options.find((option) => option.selected);
    return picked ? picked.value : '';
  }

  set value(text) {
    if (this.tagName !== 'SELECT') {
      this._value = String(text);
      return;
    }
    let found = false;
    for (const option of this.options) {
      const match = !found && option.value === String(text);
      option.selected = match;
      found = found || match;
    }
  }

  addEventListener(type, listener) {
    if (!this.listeners.has(type)) this.listeners.set(type, []);
    this.listeners.get(type).push(listener);
  }

  // 이 요소에서 일어난 사건입니다. 대상(`target`)은 이 요소입니다. 누르기 전에는
  // 브라우저처럼 골라 둔 글자를 해제합니다(`document.beforeClick`).
  dispatch(type) {
    const before = this.ownerDocument ? this.ownerDocument.beforeClick : null;
    if (type === 'click' && before) before();
    const event = {
      type,
      target: this,
      currentTarget: this,
      defaultPrevented: false,
      preventDefault() {
        this.defaultPrevented = true;
      },
    };
    for (const listener of this.listeners.get(type) || []) listener.call(this, event);
    return event;
  }

  click() {
    return this.dispatch('click');
  }

  matches(selector) {
    return matchesSelector(this, selector);
  }

  closest(selector) {
    let node = this;
    while (node && node.nodeType === ELEMENT) {
      if (node.matches(selector)) return node;
      node = node.parentNode;
    }
    return null;
  }

  querySelectorAll(selector) {
    const out = [];
    walk(this, (node) => {
      if (node.nodeType === ELEMENT && node.matches(selector)) out.push(node);
    });
    return out;
  }

  querySelector(selector) {
    return this.querySelectorAll(selector)[0] || null;
  }
}

class FakeDocument extends FakeNode {
  constructor() {
    super();
    this.nodeType = 9;
    this.ownerDocument = this;
    this.body = this.createElement('body');
    this.appendChild(this.body);
    this.ranges = [];
    // 누르기 전에 둘 일입니다. 시험 하네스가 글자 고르기를 해제하려고 둡니다.
    this.beforeClick = null;
    // 문서에 딸린 것들입니다. 초점(`document.activeElement`)과 탭의 보임
    // (`document.hidden`)은 시험이 바꿀 수 있습니다.
    this.activeElement = null;
    this.hidden = false;
    this.listeners = new Map();
  }

  createElement(tag) {
    const element = new FakeElement(tag);
    element.ownerDocument = this;
    return element;
  }

  // SVG 요소입니다(흐름 보기, M7 2단계). 브라우저처럼 이름 공간을 적어 두고 태그
  // 이름은 받은 글자 그대로 둡니다(SVG 요소는 대문자로 바꾸지 않습니다). 선택자의
  // 태그와는 대소문자를 가리지 않고 맞습니다.
  createElementNS(namespace, tag) {
    const element = new FakeElement(tag);
    element.ownerDocument = this;
    element.namespaceURI = String(namespace);
    element.tagName = tag;
    return element;
  }

  createTextNode(text) {
    const node = new FakeText(text);
    node.ownerDocument = this;
    return node;
  }

  createDocumentFragment() {
    const fragment = this.createElement('#fragment');
    fragment.nodeType = FRAGMENT;
    return fragment;
  }

  addEventListener(type, listener) {
    if (!this.listeners.has(type)) this.listeners.set(type, []);
    this.listeners.get(type).push(listener);
  }

  // 문서에서 일어난 사건입니다(`visibilitychange`).
  dispatchEvent(type) {
    for (const listener of this.listeners.get(type) || []) {
      listener.call(this, { type, target: this, currentTarget: this });
    }
  }

  get documentElement() {
    return this.childNodes.find((node) => node.nodeType === ELEMENT) || null;
  }

  // 다른 문서의 노드를 이 문서로 복사합니다. 브라우저와 같아 원본은 그대로
  // 남습니다(`DOMParser`로 읽은 SVG를 페이지에 넣을 때 씁니다).
  importNode(node, deep) {
    if (node.nodeType === TEXT) return this.createTextNode(node.data);
    if (node.nodeType !== ELEMENT) return null;
    const copy = this.createElement(node.tagName.toLowerCase());
    for (const [name, value] of node.attributes) copy.setAttribute(name, value);
    copy.namespaceURI = node.namespaceURI || '';
    if (deep) {
      for (const child of node.childNodes) {
        const cloned = this.importNode(child, true);
        if (cloned) copy.appendChild(cloned);
      }
    }
    return copy;
  }

  getElementById(id) {
    let found = null;
    walk(this.body, (node) => {
      if (!found && node.nodeType === ELEMENT && node.id === id) found = node;
    });
    return found;
  }

  // 글자를 고르는 데 쓰는 범위입니다. 고른 노드만 기록합니다.
  createRange() {
    const range = {
      selected: null,
      selectNodeContents(node) {
        this.selected = node;
      },
    };
    this.ranges.push(range);
    return range;
  }
}

// 문서 하나를 만듭니다. 그 문서가 만드는 노드의 소유자는 그 문서입니다.
function createDocument() {
  return new FakeDocument();
}

// 글자 참조를 되돌립니다. 렌더러가 쓰는 것들입니다.
function decodeXml(text) {
  return text
    .replace(/&#x([0-9a-fA-F]+);/g, (_, hex) => String.fromCodePoint(parseInt(hex, 16)))
    .replace(/&#(\d+);/g, (_, digits) => String.fromCodePoint(Number(digits)))
    .replace(/&lt;/g, '<')
    .replace(/&gt;/g, '>')
    .replace(/&quot;/g, '"')
    .replace(/&apos;/g, "'")
    .replace(/&amp;/g, '&');
}

// 따옴표 밖의 `>`까지가 태그 하나입니다.
function tagEnd(text) {
  let quote = '';
  for (let at = 0; at < text.length; at += 1) {
    const char = text[at];
    if (quote) {
      if (char === quote) quote = '';
    } else if (char === '"' || char === "'") {
      quote = char;
    } else if (char === '>') {
      return at;
    }
  }
  return -1;
}

// 태그의 머리(`<`와 `>` 사이)에서 이름과 속성을 읽습니다. 속성 값은 겹따옴표로
// 감싸야 합니다(렌더러가 쓰는 꼴). 읽지 못하면 `null`입니다.
function parseHead(head) {
  const name = /^([A-Za-z_][\w:.-]*)/.exec(head);
  if (!name) return null;
  const attrs = [];
  const rest = head.slice(name[0].length);
  const pattern = /\s+([A-Za-z_][\w:.-]*)="([^"]*)"/g;
  let used = 0;
  let found;
  while ((found = pattern.exec(rest))) {
    if (pattern.lastIndex - found[0].length !== used) return null;
    used = pattern.lastIndex;
    attrs.push([found[1], decodeXml(found[2])]);
  }
  if (rest.slice(used).trim() !== '') return null;
  return { name: name[1], attrs };
}

// 브라우저의 `DOMParser`입니다(아주 작은 XML 판독기).
//
// `parseFromString(text, 'image/svg+xml')`이 문서 하나를 만듭니다. 페이지가 쓰는
// 것만 받습니다: 요소·속성·글과 글자 참조, `<?xml …?>`와 주석. 모르는 글이거나
// 요소의 짝이 맞지 않으면 `parsererror` 요소를 넣습니다(브라우저가 그림을 버리는
// 것과 같습니다). 스키마 검증은 하지 않습니다.
class FakeDOMParser {
  parseFromString(text, type) {
    const doc = new FakeDocument();
    // 읽어 낸 문서에는 `body`가 없습니다. 뿌리 요소가 문서의 첫 요소여야 합니다.
    doc.removeChild(doc.body);
    const broken = () => {
      doc.appendChild(doc.createElement('parsererror'));
      return doc;
    };
    if (type !== 'image/svg+xml') return broken();
    const stack = [doc];
    const addText = (raw) => {
      const parent = stack[stack.length - 1];
      if (parent.nodeType === ELEMENT && raw !== '') {
        parent.appendChild(doc.createTextNode(decodeXml(raw)));
      }
    };
    let rest = String(text);
    while (rest !== '') {
      const open = rest.indexOf('<');
      if (open < 0) {
        addText(rest);
        break;
      }
      if (open > 0) addText(rest.slice(0, open));
      rest = rest.slice(open);
      // `marker`까지를 건너뛰고 성공 여부를 돌려줍니다(선언·주석).
      const skip = (marker) => {
        const end = rest.indexOf(marker);
        if (end < 0) return false;
        rest = rest.slice(end + marker.length);
        return true;
      };
      if (rest.startsWith('<?')) {
        if (!skip('?>')) return broken();
      } else if (rest.startsWith('<!--')) {
        if (!skip('-->')) return broken();
      } else if (rest.startsWith('</')) {
        const end = rest.indexOf('>');
        if (end < 0) return broken();
        const closing = rest.slice(2, end).trim().toLowerCase();
        rest = rest.slice(end + 1);
        const top = stack.pop();
        if (!top || top.nodeType !== ELEMENT || top.tagName.toLowerCase() !== closing) {
          return broken();
        }
      } else if (rest.startsWith('<!')) {
        return broken();
      } else {
        const end = tagEnd(rest);
        if (end < 0) return broken();
        let head = rest.slice(1, end).trim();
        const selfClosing = head.endsWith('/');
        if (selfClosing) head = head.slice(0, -1);
        const parsed = parseHead(head);
        if (!parsed) return broken();
        const element = doc.createElement(parsed.name);
        for (const [name, value] of parsed.attrs) element.setAttribute(name, value);
        element.namespaceURI = 'http://www.w3.org/2000/svg';
        stack[stack.length - 1].appendChild(element);
        if (!selfClosing) stack.push(element);
        rest = rest.slice(end + 1);
      }
    }
    if (stack.length !== 1) return broken();
    return doc;
  }
}

module.exports = {
  createDocument,
  FakeElement,
  FakeDOMParser,
};

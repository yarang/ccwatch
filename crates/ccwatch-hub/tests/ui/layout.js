// ccwatch 내장 UI 시험용 아주 작은 배치 모형(stub)입니다 (node).
//
// 브라우저의 배치 엔진이 아닙니다. 딱 하나의 질문에 답하기 위한 모형입니다.
//
//   "너비 360px 화면에서, 그린 DOM 의 어떤 요소가 화면보다 넓어져 가로 스크롤을
//    만드는가?"
//
// 하는 일
//
//   1. index.html 의 <style> 을 읽어 규칙(선택자 → 선언)을 모읍니다.
//      `@media (max-width: 640px)` 안의 규칙은 좁은 화면에 적용되는 것으로 봅니다.
//      `prefers-color-scheme` 칸은 색 변수뿐이라 보지 않습니다. `:hover`·
//      `[aria-pressed]` 따위 상태 선택자는 기본 상태에서 맞는지 알 수 없어
//      건너뜁니다.
//   2. DOM 을 돌며 각 요소가 **최소한으로 요구하는 가로 너비**를 추정합니다.
//        - 글은 공백에서 꺾입니다. `white-space: nowrap` 인 글은 꺾이지 않습니다.
//        - `overflow-wrap: anywhere` 인 곳은 글자 사이에서도 꺾입니다(최소 너비가
//          글자 하나로 줄어듭니다). CSS 와 같이 `break-word` 는 최소 너비를
//          줄이지 않는 것으로 봅니다.
//        - flex·grid 항목도 글자 하나 때문에 늘어나지 않으려면 글 쪽에서 꺾여야
//          합니다. 그래서 `min-width: 0` 은 요구 너비를 줄이는 것으로 세지
//          않습니다(넓게 잡습니다).
//   3. 목록·상세의 항목들이 본문 너비(360 − 좌우 1rem) 안에 드는지 봅니다.
//
// 모형이 세지 않는 것: 글꼴의 실제 폭(글자 종류별 고정 비율), `::before` 의
// content(`data-label` 만 더합니다), 표·표 셀 배치(좁은 화면에서는 카드로
// 바뀌므로 봅니다), 뷰포트 단위. 그래서 이 모형은 "어떤 것도 넓어지지 않는다"를
// 증명하지는 못하고, 알고 있는 규칙(`anywhere`, `min-width: 0`)이 빠졌을 때
// 잡아낼 수 있는 정도입니다. 실제 브라우저에서 한 번은 더 봐야 합니다.
//
// 쓰는 쪽은 scenarios.js 입니다.

'use strict';

const REM = 16;
const PHONE_WIDTH = 360;

// 브라우저 기본 display 입니다. 정하지 않은 요소의 쓰입니다.
const INLINE_TAGS = new Set(['span', 'a', 'label', 'time', 'small', 'em', 'strong', 'b', 'i', 'code']);
const INLINE_BLOCK_TAGS = new Set(['button', 'input', 'select', 'img']);

function stripComments(css) {
  return css.replace(/\/\*[\s\S]*?\*\//g, '');
}

function parseDeclarations(text) {
  const props = {};
  for (const part of text.split(';')) {
    const at = part.indexOf(':');
    if (at < 0) continue;
    const value = part.slice(at + 1).trim();
    if (value) props[part.slice(0, at).trim()] = value;
  }
  return props;
}

// `media` 는 'all'(늘 적용)·'phone'(좁은 화면)·'never'(이 모형이 보지 않는 칸)입니다.
function parseRules(css, media) {
  const rules = [];
  let rest = stripComments(css);
  while (rest.length > 0) {
    const open = rest.indexOf('{');
    if (open < 0) break;
    const head = rest.slice(0, open).trim();
    let depth = 1;
    let end = -1;
    for (let at = open + 1; at < rest.length; at += 1) {
      if (rest[at] === '{') depth += 1;
      if (rest[at] === '}') {
        depth -= 1;
        if (depth === 0) {
          end = at;
          break;
        }
      }
    }
    if (end < 0) break;
    const body = rest.slice(open + 1, end);
    if (head.startsWith('@media')) {
      rules.push(...parseRules(body, /max-width:\s*640px/.test(head) ? 'phone' : 'never'));
    } else if (!head.startsWith('@')) {
      rules.push({ selector: head, media, props: parseDeclarations(body) });
    }
    rest = rest.slice(end + 1);
  }
  return rules;
}

// 기본 상태에서 맞는지 알 수 없는 선택자(의사 클래스·속성 선택자)는 건너뜁니다.
function stateFreeAlternatives(selector) {
  return selector
    .split(',')
    .map((alternative) => alternative.trim())
    .filter((alternative) => alternative && !/[:\[]/.test(alternative));
}

function lengthPx(text, fontSize) {
  if (!text) return null;
  const match = /^(-?[\d.]+)(px|rem|em)$/.exec(text.trim());
  if (!match) return null;
  const number = Number(match[1]);
  if (match[2] === 'px') return number;
  return match[2] === 'rem' ? number * REM : number * fontSize;
}

// `a b c d` 네 방향 약식에서 가로 합(좌+우)입니다. 길이가 아닌 값(auto 등)은 0입니다.
function horizontalSides(text, fontSize) {
  if (!text) return null;
  const parts = text.trim().split(/\s+/);
  const side = (value) => lengthPx(value, fontSize) || 0;
  if (parts.length === 1) return side(parts[0]) * 2;
  if (parts.length === 2) return side(parts[1]) * 2;
  if (parts.length === 3) return side(parts[1]) * 2;
  return side(parts[1]) + side(parts[3]);
}

function fontShorthand(text) {
  if (!text || text === 'inherit') return null;
  const size = /(^|\s)([\d.]+(?:px|rem|em))(?:\/[^ ]+)?(?=\s|$)/.exec(text);
  return {
    size: size ? size[2] : null,
    mono: /mono|Menlo|Consolas|Courier/i.test(text),
  };
}

function fontSizePx(text, parentSize) {
  const value = lengthPx(text, parentSize);
  if (value !== null) return value;
  const percent = /^([\d.]+)%$/.exec(text || '');
  return percent ? (Number(percent[1]) * parentSize) / 100 : null;
}

function charWidth(char, ctx) {
  const code = char.codePointAt(0);
  if (code === 0x20) return ctx.fontSize * 0.28;
  // 한글·한자·활자 기호·상자 그림 글자는 넉넉히 1em 으로 봅니다.
  if (code >= 0x2000) return ctx.fontSize;
  return ctx.fontSize * (ctx.mono ? 0.6 : 0.58);
}

function textWidth(text, ctx) {
  let width = 0;
  for (const char of text) width += charWidth(char, ctx);
  return width;
}

// 글이 최소한(`min`)·한 줄에 두었을 때(`max`)로 요구하는 너비입니다.
function textNeeds(text, ctx) {
  if (!text) return { min: 0, max: 0 };
  if (ctx.whiteSpace === 'nowrap' || ctx.whiteSpace === 'pre') {
    return { min: textWidth(text, ctx), max: textWidth(text, ctx) };
  }
  const lines = ctx.whiteSpace === 'pre-wrap' ? text.split('\n') : text.split(/\s+/).filter(Boolean);
  const anywhere = ctx.overflowWrap === 'anywhere' || ctx.wordBreak === 'break-all';
  let min = 0;
  let max = 0;
  for (const line of lines) {
    const width = textWidth(line, ctx);
    max += width + ctx.fontSize * 0.28;
    if (anywhere) {
      for (const char of line) min = Math.max(min, charWidth(char, ctx));
    } else {
      min = Math.max(min, width);
    }
  }
  if (ctx.whiteSpace === 'pre-wrap') return { min, max: min };
  return { min, max };
}

function parseColumns(text) {
  if (!text) return null;
  const tokens = text.match(/minmax\([^)]*\)|[^\s]+/g) || [];
  return tokens.map((token) => {
    const fixed = lengthPx(token, REM);
    if (fixed !== null) return { kind: 'fixed', px: fixed };
    if (token === 'max-content' || /^minmax\(\s*max-content/.test(token)) {
      return { kind: 'max' };
    }
    return { kind: 'min' };
  });
}

// 배치 모형을 만듭니다. `html` 은 페이지 전체, `document` 는 가짜 DOM 문서입니다.
function createLayout(html, document) {
  const style = /<style>([\s\S]*?)<\/style>/.exec(html);
  const rules = parseRules(style ? style[1] : '', 'all');
  const base = {
    fontSize: REM,
    mono: false,
    whiteSpace: 'normal',
    overflowWrap: 'normal',
    wordBreak: 'normal',
  };

  function styleOf(element) {
    const style = {};
    for (const rule of rules) {
      if (rule.media === 'never') continue;
      const alternatives = stateFreeAlternatives(rule.selector);
      if (alternatives.some((alternative) => element.matches(alternative))) {
        Object.assign(style, rule.props);
      }
    }
    return style;
  }

  // 요소의 상자와 자식이 물려받는 글 문맥입니다. `inherited` 는 부모의 문맥입니다.
  function boxOf(element, inherited = base) {
    const style = styleOf(element);
    const shorthand = fontShorthand(style.font);
    const tag = element.tagName.toLowerCase();
    let left = 0;
    let right = 0;
    let borderLeft = 0;
    let borderRight = 0;
    for (const [name, value] of Object.entries(style)) {
      if (name === 'padding' || name === 'padding-inline') {
        const sides = horizontalSides(value, REM) || 0;
        left = sides / 2;
        right = sides / 2;
      } else if (name === 'padding-left' || name === 'padding-inline-start') {
        left = lengthPx(value, REM) || 0;
      } else if (name === 'padding-right' || name === 'padding-inline-end') {
        right = lengthPx(value, REM) || 0;
      } else if (name === 'border') {
        borderLeft = lengthPx(value.split(/\s+/)[0], REM) || 0;
        borderRight = borderLeft;
      } else if (name === 'border-left') {
        borderLeft = lengthPx(value.split(/\s+/)[0], REM) || 0;
      } else if (name === 'border-right') {
        borderRight = lengthPx(value.split(/\s+/)[0], REM) || 0;
      }
    }
    const display = style.display || (INLINE_TAGS.has(tag) ? 'inline'
      : INLINE_BLOCK_TAGS.has(tag) ? 'inline-block' : 'block');
    const overflow = (style.overflow || style['overflow-x'] || '').trim().split(/\s+/)[0];
    return {
      tag,
      style,
      display,
      overflowX: overflow || 'visible',
      // `max-width` 는 길이든 백분율이든 "용기 안으로" 라는 뜻으로만 씁니다.
      capped: style['max-width'] !== undefined && style['max-width'] !== 'none',
      padX: left + right + borderLeft + borderRight,
      widthPx: lengthPx(style.width, REM),
      minWidthPx: style['min-width'] && style['min-width'] !== 'auto'
        ? lengthPx(style['min-width'], REM) : null,
      flexWrap: /\bwrap\b/.test(style['flex-wrap'] || ''),
      gapPx: (() => {
        const parts = (style.gap || style['column-gap'] || '').trim().split(/\s+/);
        const value = style.gap && parts.length > 1 ? parts[1] : parts[0];
        return lengthPx(value, REM) || 0;
      })(),
      columns: parseColumns(style['grid-template-columns']),
      gridColumn: style['grid-column'] ? Number(String(style['grid-column']).split('/')[0]) : null,
      ctx: {
        fontSize: fontSizePx(style['font-size'], inherited.fontSize)
          ?? (shorthand && shorthand.size ? fontSizePx(shorthand.size, inherited.fontSize) : null)
          ?? inherited.fontSize,
        mono: style['font-family'] ? /mono|Menlo|Consolas|Courier/i.test(style['font-family'])
          : shorthand ? shorthand.mono : inherited.mono,
        whiteSpace: style['white-space'] || inherited.whiteSpace,
        overflowWrap: style['overflow-wrap'] || inherited.overflowWrap,
        wordBreak: style['word-break'] || inherited.wordBreak,
      },
    };
  }

  function inlineLevel(display) {
    return display.startsWith('inline');
  }

  function gridNeeds(box, kids) {
    // `grid-template-columns` 가 없으면 열 하나입니다. 항목들은 각자 행을 차지합니다.
    const count = box.columns ? box.columns.length : 1;
    const needMin = new Array(count).fill(0);
    const needMax = new Array(count).fill(0);
    kids.forEach((kid, index) => {
      const column = Number.isInteger(box.gridColumn) ? box.gridColumn - 1 : index % count;
      const at = column >= 0 && column < count ? column : index % count;
      needMin[at] = Math.max(needMin[at], kid.min);
      needMax[at] = Math.max(needMax[at], kid.max);
    });
    const sum = (needs) => kids.length === 0 ? 0
      : needs.reduce((total, need, at) => {
        const track = box.columns ? box.columns[at] : { kind: 'min' };
        if (track.kind === 'fixed') return total + Math.max(track.px, need);
        return total + (track.kind === 'max' ? needMax[at] : need);
      }, 0) + box.gapPx * (count - 1);
    return { min: sum(needMin), max: sum(needMax) };
  }

  function flexNeeds(box, kids) {
    if (kids.length === 0) return { min: 0, max: 0 };
    const gaps = box.gapPx * (kids.length - 1);
    if (box.flexWrap) {
      return {
        min: Math.max(...kids.map((kid) => kid.min)),
        max: Math.max(...kids.map((kid) => kid.max)),
      };
    }
    return {
      min: kids.reduce((total, kid) => total + kid.min, 0) + gaps,
      max: kids.reduce((total, kid) => total + kid.max, 0) + gaps,
    };
  }

  // 블록 상자: 줄 단위로 묶습니다. 연달은 인라인 항목들은 한 줄에 서로 합해지고,
  // 블록 항목은 제일 넓은 것이 상자를 정합니다.
  function blockNeeds(box, kids) {
    let min = 0;
    let max = 0;
    let lineMin = 0;
    let lineMax = 0;
    const flush = () => {
      min = Math.max(min, lineMin);
      max = Math.max(max, lineMax);
      lineMin = 0;
      lineMax = 0;
    };
    kids.forEach((kid, index) => {
      if (inlineLevel(kid.display)) {
        lineMin += kid.min;
        lineMax += kid.max;
      } else {
        flush();
        min = Math.max(min, kid.min);
        max = Math.max(max, kid.max);
      }
      if (index === kids.length - 1) flush();
    });
    return { min, max };
  }

  function contentNeeds(node, box) {
    if (box.tag === 'select') {
      // 선택 상자는 글자를 꺾지 못합니다. 제일 긴 선택지에 펼침 단추를 더한 너비입니다.
      let widest = 0;
      for (const option of node.childNodes) {
        if (option.nodeType === 1) widest = Math.max(widest, textNeeds(option.textContent, box.ctx).max);
      }
      return { min: widest + 28, max: widest + 28 };
    }
    const kids = node.childNodes.map((child) => forced(child, box.ctx));
    if (box.display.endsWith('flex')) return flexNeeds(box, kids);
    if (box.display.endsWith('grid')) return gridNeeds(box, kids);
    if (inlineLevel(box.display)) {
      return {
        min: kids.reduce((total, kid) => total + kid.min, 0),
        max: kids.reduce((total, kid) => total + kid.max, 0),
      };
    }
    return blockNeeds(box, kids);
  }

  // `node` 가 부모에게 요구하는 가로 너비(안쪽 여백과 테두리 포함)입니다.
  function forced(node, ctx) {
    if (node.nodeType !== 1) return { ...textNeeds(node.data, ctx), display: 'inline' };
    if (node.hidden) return { min: 0, max: 0, display: 'none' };
    const box = boxOf(node, ctx);
    if (box.display === 'none') return { min: 0, max: 0, display: 'none' };
    const clipped = box.overflowX !== 'visible';
    const needs = clipped ? { min: 0, max: 0 } : contentNeeds(node, box);
    let min = needs.min + box.padX;
    let max = needs.max + box.padX;
    // `td.dur::before { content: attr(data-label) " " }` 의 글입니다.
    if (node.hasAttribute('data-label')) {
      const label = textNeeds(`${node.getAttribute('data-label')} `, box.ctx).max;
      min += label;
      max += label;
    }
    if (box.minWidthPx !== null) min = Math.max(min, box.minWidthPx);
    if (box.widthPx !== null) {
      min = Math.max(min, box.widthPx);
      max = Math.max(max, box.widthPx);
    }
    // `max-width` 로 묶인 폼 요소(select·input)와 잘라 내는 상자는 용기(본문)보다
    // 넓어지지 않습니다. 글은 그 안에서 잘립니다. 글이 밖으로 흘러나오는 상자
    // (overflow 가 보이는 것)는 max-width 가 있어도 넓게 잡습니다.
    if (box.capped && (box.tag === 'select' || box.tag === 'input' || clipped)) {
      min = Math.min(min, contentWidth);
      max = Math.min(max, contentWidth);
    }
    return { min, max, display: box.display };
  }

  const rootCtx = document ? boxOf(document.body).ctx : base;
  const contentWidth = PHONE_WIDTH - 2 * REM;

  function nameOf(node) {
    if (node.nodeType !== 1) return `text(${node.data.length})`;
    return `${node.tagName.toLowerCase()}${node.className ? `.${node.className.trim().split(/\s+/).join('.')}` : ''}`;
  }

  // `node` 와 그 자손 가운데 스스로 가장 많은 너비를 요구하는 것과 그까지의 경로입니다.
  // 어느 글이 문제인지 찾기 위한 것이지 정확한 배치가 아닙니다. 자손의 요구가 상자의
  // 절반도 되지 않으면 상자 자체(안쪽 여백, 여러 항목의 합)가 원인으로 봅니다.
  function widest(node, ctx) {
    const own = forced(node, ctx).min;
    if (node.nodeType !== 1 || node.hidden || node.childNodes.length === 0) {
      return { need: own, path: nameOf(node) };
    }
    const box = boxOf(node, ctx);
    let best = null;
    for (const child of node.childNodes) {
      const found = widest(child, box.ctx);
      if (!best || found.need > best.need) best = found;
    }
    if (best.need * 2 < own) return { need: own, path: nameOf(node) };
    return { need: best.need, path: `${nameOf(node)} > ${best.path}` };
  }

  return {
    rules,
    rootCtx,
    contentWidth,
    forced,
    widest,
    // `selector` 인 용기의 바로 아래 항목 가운데 본문보다 넓은 것들입니다.
    offenders(container) {
      const out = [];
      for (const child of container.childNodes) {
        if (child.nodeType !== 1) continue;
        const need = forced(child, rootCtx).min;
        if (need > contentWidth) {
          const top = widest(child, rootCtx);
          out.push({
            need: Math.round(need),
            describe: `${top.path} needs ${Math.round(top.need)}px of ${Math.round(need)}px`,
          });
        }
      }
      return out;
    },
    // 규칙이 있는지입니다. 좁은 화면 칸에 든 규칙만 셉니다(`phone` 이 참일 때).
    hasDeclaration(selectorPart, property, value, phone) {
      return rules.some((rule) => (!phone || rule.media === 'phone')
        && rule.selector.includes(selectorPart)
        && rule.props[property] === value);
    },
  };
}

module.exports = { createLayout, PHONE_WIDTH };

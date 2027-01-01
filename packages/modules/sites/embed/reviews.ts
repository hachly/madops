// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { inPageLanguage, say, sayCount, speak, spokenAs, spokenIn } from './api.ts';

type Layout = 'list' | 'grid' | 'masonry' | 'carousel' | 'slider' | 'badge' | 'classic';
const LAYOUTS: readonly Layout[] = ['list', 'grid', 'masonry', 'carousel', 'slider', 'badge', 'classic'];
const COLOR_KEYS = ['widgetPrimary', 'widgetSecondary', 'widgetBackground', 'reviewPrimary', 'reviewSecondary', 'reviewBackground', 'star', 'border', 'aiSummary', 'button', 'buttonText', 'avatarBackground', 'avatarText'] as const;
type ColorKey = (typeof COLOR_KEYS)[number];
type Colors = Record<ColorKey, string>;

interface Design {
  reviewType: 'reviews' | 'videos';
  title: string;
  description: string;
  showRating: boolean;
  showCount: boolean;
  showWriteReview: boolean;
  poweredBy: boolean;
  sliderSeconds: number;
  theme: 'light' | 'dark' | 'custom';
  pagination: 'numbers' | 'dots';
  font: keyof typeof FONTS;
  colors: Colors;
  summaryType: 'short' | 'detailed' | 'action-points';
  summaryPosition: 'inline' | 'top';
  showDate: boolean;
  showAvatar: boolean;
}
interface Review {
  id: string;
  rating: number;
  body: string;
  author: string;
  site: string;
  siteLabel: string;
  leftAt: string;
}
interface Video {
  id: string;
  title: string;
  author: string;
  url: string;
}
interface Shown {
  name: string;
  layout: Layout;
  summary: string | null;
  averageRating: number | null;
  reviewCount: number;
  reviews: Review[];
  videos: Video[];
  design: Design;
  brandName: string | null;
  writeReviewUrl: string | null;
}

const PREVIEW = 'mados-review-preview';
const HEX = /^#[0-9a-f]{6}$/i;

const LIGHT: Colors = {
  widgetPrimary: '#2a3135',
  widgetSecondary: '#98a2b3',
  widgetBackground: '#ffffff',
  reviewPrimary: '#2a3135',
  reviewSecondary: '#667085',
  reviewBackground: '#ffffff',
  star: '#ffbc00',
  border: '#f2f4f7',
  aiSummary: '#6941c6',
  button: '#155eef',
  buttonText: '#ffffff',
  avatarBackground: '#99a2b4',
  avatarText: '#ffffff',
};
const DARK: Colors = {
  widgetPrimary: '#f9fafb',
  widgetSecondary: '#98a2b3',
  widgetBackground: '#101828',
  reviewPrimary: '#f2f4f7',
  reviewSecondary: '#98a2b3',
  reviewBackground: '#1d2939',
  star: '#fdb022',
  border: '#344054',
  aiSummary: '#b692f6',
  button: '#2e90fa',
  buttonText: '#ffffff',
  avatarBackground: '#475467',
  avatarText: '#f9fafb',
};
const FONTS = {
  system: 'system-ui, -apple-system, "Segoe UI", Roboto, "Helvetica Neue", Arial, sans-serif',
  page: 'inherit',
  sans: '"Helvetica Neue", Helvetica, Arial, sans-serif',
  serif: 'Georgia, Cambria, "Times New Roman", serif',
  rounded: 'ui-rounded, "SF Pro Rounded", Nunito, "Varela Round", system-ui, sans-serif',
  mono: 'ui-monospace, "SF Mono", Menlo, Consolas, monospace',
} as const;

const DEFAULT: Design = {
  reviewType: 'reviews',
  title: 'What our customers say',
  description: '',
  showRating: true,
  showCount: true,
  showWriteReview: true,
  poweredBy: true,
  sliderSeconds: 5,
  theme: 'light',
  pagination: 'numbers',
  font: 'system',
  colors: LIGHT,
  summaryType: 'short',
  summaryPosition: 'inline',
  showDate: true,
  showAvatar: true,
};

const isObject = (v: unknown): v is Record<string, unknown> => v !== null && typeof v === 'object' && !Array.isArray(v);
const str = (v: unknown, fallback = ''): string => (typeof v === 'string' ? v : fallback);
const bool = (v: unknown, fallback: boolean): boolean => (typeof v === 'boolean' ? v : fallback);
function pick<T extends string>(v: unknown, options: readonly T[], fallback: T): T {
  return typeof v === 'string' && (options as readonly string[]).includes(v) ? (v as T) : fallback;
}

function designOf(raw: unknown): Design {
  const d = isObject(raw) ? raw : {};
  const given = isObject(d['colors']) ? d['colors'] : {};
  const colors = { ...LIGHT };
  for (const key of COLOR_KEYS) {
    const value = given[key];
    if (typeof value === 'string' && HEX.test(value)) colors[key] = value;
  }
  const seconds = typeof d['sliderSeconds'] === 'number' && Number.isFinite(d['sliderSeconds']) ? Math.min(30, Math.max(2, Math.round(d['sliderSeconds']))) : DEFAULT.sliderSeconds;
  return {
    reviewType: pick(d['reviewType'], ['reviews', 'videos'], DEFAULT.reviewType),
    title: str(d['title'], DEFAULT.title).slice(0, 200),
    description: str(d['description']).slice(0, 500),
    showRating: bool(d['showRating'], true),
    showCount: bool(d['showCount'], true),
    showWriteReview: bool(d['showWriteReview'], true),
    poweredBy: bool(d['poweredBy'], true),
    sliderSeconds: seconds,
    theme: pick(d['theme'], ['light', 'dark', 'custom'], DEFAULT.theme),
    pagination: pick(d['pagination'], ['numbers', 'dots'], DEFAULT.pagination),
    font: pick(d['font'], Object.keys(FONTS) as (keyof typeof FONTS)[], DEFAULT.font),
    colors,
    summaryType: pick(d['summaryType'], ['short', 'detailed', 'action-points'], DEFAULT.summaryType),
    summaryPosition: pick(d['summaryPosition'], ['inline', 'top'], DEFAULT.summaryPosition),
    showDate: bool(d['showDate'], true),
    showAvatar: bool(d['showAvatar'], true),
  };
}

function webHref(href: unknown): string | null {
  if (typeof href !== 'string' || href === '') return null;
  try {
    const url = new URL(href, location.href);
    return url.protocol === 'https:' || url.protocol === 'http:' ? url.href : null;
  } catch {
    return null;
  }
}

function shownOf(raw: unknown): Shown | null {
  if (!isObject(raw)) return null;
  const reviews = (Array.isArray(raw['reviews']) ? raw['reviews'] : []).filter(isObject).map((r) => ({
    id: str(r['id']),
    rating: typeof r['rating'] === 'number' ? Math.min(5, Math.max(0, r['rating'])) : 0,
    body: str(r['body']),
    author: str(r['author']),
    site: str(r['site']),
    siteLabel: str(r['siteLabel']),
    leftAt: str(r['leftAt']),
  }));
  const videos = (Array.isArray(raw['videos']) ? raw['videos'] : [])
    .filter(isObject)
    .map((v) => ({ id: str(v['id']), title: str(v['title']), author: str(v['author']), url: webHref(v['url']) ?? '' }))
    .filter((v) => v.url !== '');
  const average = raw['averageRating'];
  return {
    name: str(raw['name']),
    layout: pick(raw['layout'], LAYOUTS, 'list'),
    summary: typeof raw['summary'] === 'string' && raw['summary'].trim() !== '' ? raw['summary'] : null,
    averageRating: typeof average === 'number' && Number.isFinite(average) ? average : null,
    reviewCount: typeof raw['reviewCount'] === 'number' ? Math.max(0, Math.round(raw['reviewCount'])) : reviews.length,
    reviews,
    videos,
    design: designOf(raw['design']),
    brandName: typeof raw['brandName'] === 'string' && raw['brandName'].trim() !== '' ? raw['brandName'] : null,
    writeReviewUrl: webHref(raw['writeReviewUrl']),
  };
}

function el<K extends keyof HTMLElementTagNameMap>(tag: K, attrs: Record<string, string> = {}, ...children: (Node | string | null)[]): HTMLElementTagNameMap[K] {
  const node = document.createElement(tag);
  for (const [name, value] of Object.entries(attrs)) node.setAttribute(name, value);
  for (const child of children) if (child !== null) node.append(child);
  return node;
}

const SVG = 'http://www.w3.org/2000/svg';
function icon(paths: string[], size: number, attrs: Record<string, string> = {}): SVGSVGElement {
  const svg = document.createElementNS(SVG, 'svg');
  svg.setAttribute('viewBox', '0 0 24 24');
  svg.setAttribute('width', String(size));
  svg.setAttribute('height', String(size));
  svg.setAttribute('aria-hidden', 'true');
  for (const [name, value] of Object.entries(attrs)) svg.setAttribute(name, value);
  for (const d of paths) {
    const path = document.createElementNS(SVG, 'path');
    path.setAttribute('d', d);
    svg.append(path);
  }
  return svg;
}
const STAR = 'M12 2.6l2.9 6.1 6.6.8-4.9 4.6 1.3 6.6L12 17.4l-5.9 3.3 1.3-6.6-4.9-4.6 6.6-.8z';
const SPARKLE = ['M12 3l1.8 4.7L18.5 9.5l-4.7 1.8L12 16l-1.8-4.7L5.5 9.5l4.7-1.8z', 'M19 14l.9 2.1 2.1.9-2.1.9L19 20l-.9-2.1-2.1-.9 2.1-.9z', 'M5 15l.6 1.4 1.4.6-1.4.6L5 19l-.6-1.4L3 17l1.4-.6z'];
const LEFT = ['M15 6l-6 6 6 6'];
const RIGHT = ['M9 6l6 6-6 6'];
const CLOSE = ['M6 6l12 12M18 6L6 18'];

const tenths = (n: number) => (spokenIn() === '' ? n.toFixed(1) : n.toLocaleString(spokenIn(), { minimumFractionDigits: 1, maximumFractionDigits: 1 }));

function stars(rating: number, size: number): HTMLElement {
  const row = (filled: boolean) => {
    const span = el('span', { class: filled ? 'st-on' : 'st-off' });
    for (let i = 0; i < 5; i++) span.append(icon([STAR], size, { fill: 'currentColor' }));
    return span;
  };
  const on = row(true);
  on.style.width = `${Math.max(0, Math.min(100, (rating / 5) * 100))}%`;
  return el('span', { class: 'st', role: 'img', 'aria-label': say('Rated {rating} out of 5', { rating: Number.isInteger(rating) ? rating : tenths(rating) }) }, row(false), on);
}

function initials(name: string): string {
  const parts = name.trim().split(/\s+/).filter(Boolean);
  const letters = parts.length > 1 ? `${parts[0]?.[0] ?? ''}${parts[parts.length - 1]?.[0] ?? ''}` : (parts[0] ?? '').slice(0, 2);
  return letters.toUpperCase() || '?';
}

function dateOf(iso: string): string {
  const date = new Date(iso);
  if (Number.isNaN(date.getTime())) return '';
  try {
    return date.toLocaleDateString(spokenIn() || document.documentElement.lang || navigator.language || 'en', { year: 'numeric', month: 'short', day: 'numeric' });
  } catch {
    return date.toDateString();
  }
}

function css(d: Design, mode: Mode): string {
  const c = d.theme === 'custom' ? d.colors : d.theme === 'dark' ? DARK : LIGHT;
  const vars = COLOR_KEYS.map((k) => `--${k}:${c[k]};`).join('');
  return `
:host{all:initial;display:block}
.w{${vars}container-type:inline-size;font-family:${FONTS[d.font]};color:var(--widgetPrimary);background:var(--widgetBackground);-webkit-font-smoothing:antialiased;line-height:1.4;${mode === 'frame' || mode === 'preview' ? '' : 'border-radius:8px;'}}
.w.bdg{container-type:normal}
.w *{box-sizing:border-box}
.in{--px:50px;padding:40px var(--px) 24px}
button{font:inherit;color:inherit;background:none;border:0;padding:0;cursor:pointer}
a{color:inherit}
.hd{display:flex;align-items:center;justify-content:space-between;gap:24px;padding-bottom:20px}
.tt{min-width:0}
.tt h2{margin:0;font-size:24px;line-height:28.8px;font-weight:600;color:var(--widgetPrimary)}
.tt p{margin:6px 0 0;font-size:14px;line-height:20px;color:var(--widgetSecondary)}
.hr{display:flex;align-items:center;gap:24px;flex-shrink:0}
.sc{display:flex;flex-direction:column;align-items:flex-end;gap:4px}
.avg{font-size:40px;line-height:40px;font-weight:700;color:var(--widgetPrimary)}
.sub{display:flex;align-items:center;gap:8px;font-size:14px;line-height:25px;color:var(--widgetSecondary)}
.sub .bar{width:1px;height:16px;background:var(--widgetSecondary);opacity:.5}
.btn{display:inline-flex;align-items:center;justify-content:center;height:56px;padding:10px 20px;border-radius:8px;background:var(--button);color:var(--buttonText);font-size:20px;line-height:36px;font-weight:600;text-decoration:none;white-space:nowrap}
.btn:hover{filter:brightness(1.08)}
.btn:focus-visible,button:focus-visible{outline:2px solid var(--button);outline-offset:2px}
.st{position:relative;display:inline-block;line-height:0;white-space:nowrap;vertical-align:middle}
.st-off{color:var(--star);opacity:.28;display:inline-flex;gap:1px}
.st-on{position:absolute;inset:0 auto 0 0;overflow:hidden;color:var(--star);display:inline-flex;gap:1px}
.st svg{flex-shrink:0}
.card{display:flex;flex-direction:column;background:var(--reviewBackground);color:var(--reviewPrimary);border:1px solid var(--border);border-radius:14px;box-shadow:0 5px 10px rgba(0,0,0,.1);padding:20px 18px 16px;min-width:0}
.rt{display:flex;align-items:center;gap:6px}
.num{font-size:21px;line-height:24px;font-weight:600;color:var(--star)}
.dt{margin-inline-start:auto;font-size:12.25px;color:var(--reviewSecondary);white-space:nowrap}
.tx{margin:14px 0 0;font-size:12.6px;line-height:22.7px;color:var(--reviewPrimary);white-space:pre-line;overflow-wrap:anywhere}
.clamp .tx,.clamp .sumt{display:-webkit-box;-webkit-box-orient:vertical;-webkit-line-clamp:6;overflow:hidden}
.open .tx,.open .sumt{display:block;-webkit-line-clamp:unset}
.more{margin-top:4px;align-self:flex-start;font-size:14px;color:var(--button)}
.ft{display:flex;align-items:center;gap:8px;margin-top:auto;padding-top:18px;min-width:0}
.av{display:inline-flex;align-items:center;justify-content:center;width:28px;height:28px;border-radius:50%;background:var(--avatarBackground);color:var(--avatarText);font-size:11px;font-weight:600;flex-shrink:0}
.nm{font-size:12.25px;font-weight:500;color:var(--reviewSecondary);min-width:0;overflow:hidden;text-overflow:ellipsis;white-space:nowrap}
.src{margin-inline-start:auto;font-size:11px;color:var(--reviewSecondary);white-space:nowrap}
.sum{gap:0}
.sumh{display:flex;align-items:center;gap:8px;font-size:15px;font-weight:600;color:var(--aiSummary)}
.sumt{margin:12px 0 0;font-size:14px;line-height:22px;color:var(--reviewPrimary);white-space:pre-line}
.sumt ul{margin:0;padding-inline-start:18px}
.list{display:flex;flex-direction:column;gap:16px}
.grid{display:grid;grid-template-columns:repeat(var(--cols),minmax(0,1fr));gap:16px;align-items:stretch}
.mas{column-count:var(--cols);column-gap:16px}
.mas>.card{break-inside:avoid;margin-bottom:16px}
.top{margin-bottom:16px}
.sl{display:grid;grid-template-columns:minmax(0,1fr) minmax(0,3fr);gap:16px;align-items:stretch}
.one .sl{grid-template-columns:minmax(0,1fr)}
.vids{display:grid;grid-template-columns:repeat(var(--cols),minmax(0,1fr));gap:16px;margin-top:16px}
.vd video{width:100%;border-radius:8px;background:#000;aspect-ratio:16/9}
.bt{display:flex;align-items:center;justify-content:flex-end;gap:16px;min-height:28px;margin-top:20px}
.bt .pg{flex:1;justify-content:center}
.pg{display:flex;align-items:center;gap:6px}
.pg .ar{display:inline-flex;align-items:center;justify-content:center;width:28px;height:28px;border-radius:6px;color:var(--widgetPrimary)}
.pg .ar[disabled]{opacity:.35;cursor:default}
.pg .n{min-width:20px;height:28px;font-size:12px;color:var(--widgetPrimary);opacity:.75}
.pg .n.on{font-size:15px;font-weight:600;opacity:1}
.pg .d{width:8px;height:8px;border-radius:50%;background:var(--widgetSecondary);opacity:.5}
.pg .d.on{background:var(--button);opacity:1}
.pw{font-size:10px;color:var(--widgetSecondary);white-space:nowrap}
.pw b{font-weight:600}
.empty{padding:24px 0;font-size:14px;color:var(--widgetSecondary)}
.ch{display:flex;justify-content:space-between;gap:24px;padding-bottom:40px}
.ch h2{margin:0;font-size:26px;line-height:32px;font-weight:300;color:var(--widgetPrimary)}
.ch p{margin:4px 0 0;font-size:12px;color:var(--widgetSecondary)}
.cr{display:flex;flex-direction:column;gap:2px}
.cr .big{display:flex;align-items:center;gap:8px;font-size:36px;line-height:40px;font-weight:300;color:var(--widgetPrimary)}
.cr>span{font-size:11px;color:var(--widgetSecondary)}
.cl{display:grid;grid-template-columns:repeat(var(--cols),minmax(0,1fr));gap:40px}
.ci .top2{display:flex;align-items:center;gap:12px;font-size:12px;color:var(--reviewSecondary)}
.ci .top2 .dt{margin-inline-start:auto}
.ci .tx{margin-top:20px}
.cn{display:flex;align-items:center;justify-content:space-between;margin-top:32px}
.cn .ar{color:var(--button)}
.cn .n.on{color:var(--button)}
.bd{position:fixed;left:16px;bottom:16px;z-index:2147483000;width:300px;max-width:calc(100vw - 32px)}
.frame .bd,.static .bd{position:static}
.preview .bd{position:absolute}
.bdc{flex-direction:row;align-items:center;gap:12px;padding:14px 16px;border-radius:14px}
.bdc .bx{display:flex;flex-direction:column;gap:6px;min-width:0;flex:1}
.bdc .rt{gap:6px}
.bdc .num{font-size:16px;line-height:20px}
.bdc .tx{margin:0;font-size:12px;line-height:18px;display:-webkit-box;-webkit-box-orient:vertical;-webkit-line-clamp:2;overflow:hidden}
.bdc .ft{padding-top:0}
.bdc .x{position:absolute;top:6px;inset-inline-end:6px;display:inline-flex;width:22px;height:22px;align-items:center;justify-content:center;border-radius:50%;color:var(--reviewSecondary)}
.bdw{position:relative}
.pv{position:relative;min-height:360px;background:transparent}
@container (max-width:999px){.in{--px:32px}}
@container (max-width:639px){
.in{--px:16px;padding-top:24px}
.hd{flex-direction:column;align-items:stretch;gap:16px}
.hr{justify-content:space-between;gap:16px}
.sc{align-items:flex-start}
.tt h2{font-size:20px;line-height:26px}
.avg{font-size:32px;line-height:34px}
.btn{height:48px;font-size:16px;line-height:24px;padding:8px 16px}
.ch{flex-direction:column;gap:12px;padding-bottom:24px}
}
`;
}

type Mode = 'inline' | 'frame' | 'preview';

interface Drawn {
  host: HTMLElement;
  update(shown: Shown): void;
  remove(): void;
}

function columnsFor(width: number): number {
  return width >= 1000 ? 4 : width >= 760 ? 3 : width >= 520 ? 2 : 1;
}

function draw(host: HTMLElement, first: Shown, mode: Mode): Drawn {
  const root = host.attachShadow({ mode: 'closed' });
  const style = el('style');
  const wrap = el('div', { class: `w ${mode}`, ...spokenAs() });
  root.append(style, wrap);
  let shown = first;
  let page = 0;
  let cols = columnsFor(host.getBoundingClientRect().width || 1024);
  let paused = false;
  let dismissed = false;
  const opened = new Set<string>();
  let timer: number | null = null;

  const observer = typeof ResizeObserver === 'function' ? new ResizeObserver(() => {
    const next = columnsFor(wrap.getBoundingClientRect().width);
    if (next !== cols) {
      cols = next;
      paint();
    }
  }) : null;
  observer?.observe(wrap);
  wrap.addEventListener('mouseenter', () => (paused = true));
  wrap.addEventListener('mouseleave', () => (paused = false));

  const go = (to: number, pages: number) => {
    page = ((to % pages) + pages) % pages;
    paint();
  };

  function pager(pages: number, look: 'numbers' | 'dots', extra = ''): HTMLElement | null {
    if (pages <= 1) return null;
    const nav = el('nav', { class: `pg ${extra}`, 'aria-label': say('Pages') });
    const prev = el('button', { class: 'ar', type: 'button', 'aria-label': say('Previous') }, icon(LEFT, 18, { fill: 'none', stroke: 'currentColor', 'stroke-width': '2', 'stroke-linecap': 'round', 'stroke-linejoin': 'round' }));
    prev.addEventListener('click', () => go(page - 1, pages));
    nav.append(prev);
    for (let i = 0; i < pages; i++) {
      const b = el('button', { class: `${look === 'dots' ? 'd' : 'n'}${i === page ? ' on' : ''}`, type: 'button', 'aria-label': say('Page {page}', { page: i + 1 }), ...(i === page ? { 'aria-current': 'true' } : {}) }, look === 'dots' ? '' : String(i + 1));
      b.addEventListener('click', () => go(i, pages));
      nav.append(b);
    }
    const next = el('button', { class: 'ar', type: 'button', 'aria-label': say('Next') }, icon(RIGHT, 18, { fill: 'none', stroke: 'currentColor', 'stroke-width': '2', 'stroke-linecap': 'round', 'stroke-linejoin': 'round' }));
    next.addEventListener('click', () => go(page + 1, pages));
    nav.append(next);
    return nav;
  }

  function more(card: HTMLElement, id: string): void {
    card.classList.add(opened.has(id) ? 'open' : 'clamp');
    const button = el('button', { class: 'more', type: 'button' }, say(opened.has(id) ? 'Less' : 'More'));
    button.hidden = true;
    button.addEventListener('click', () => {
      if (opened.has(id)) opened.delete(id);
      else opened.add(id);
      paint();
    });
    card.append(button);
    requestAnimationFrame(() => {
      const text = card.querySelector('.tx, .sumt');
      button.hidden = !(text instanceof HTMLElement) || (!opened.has(id) && text.scrollHeight <= text.clientHeight + 1);
    });
  }

  function summaryCard(clamp: boolean): HTMLElement | null {
    if (shown.summary === null) return null;
    const card = el('section', { class: 'card sum', 'aria-label': say('AI summary') }, el('div', { class: 'sumh' }, icon(SPARKLE, 18, { fill: 'currentColor' }), say('AI summary')));
    const body = el('div', { class: 'sumt' });
    const lines = shown.summary.split('\n').map((l) => l.trim()).filter(Boolean);
    if (shown.design.summaryType === 'action-points' || lines.every((l) => /^[-•*]\s/.test(l))) {
      const list = el('ul');
      for (const line of lines) list.append(el('li', {}, line.replace(/^[-•*]\s*/, '')));
      body.append(list);
    } else body.textContent = shown.summary;
    card.append(body);
    if (clamp) more(card, 'summary');
    return card;
  }

  function reviewCard(r: Review, clamp: boolean): HTMLElement {
    const d = shown.design;
    const card = el(
      'article',
      { class: 'card rv' },
      el('div', { class: 'rt' }, el('span', { class: 'num' }, String(Math.round(r.rating))), stars(r.rating, 16), d.showDate ? el('time', { class: 'dt', datetime: r.leftAt }, dateOf(r.leftAt)) : null),
      r.body.trim() !== '' ? el('p', { class: 'tx' }, r.body) : null,
      el('div', { class: 'ft' }, d.showAvatar ? el('span', { class: 'av', 'aria-hidden': 'true' }, initials(r.author || say('Anonymous'))) : null, el('span', { class: 'nm' }, r.author || say('Anonymous')), el('span', { class: 'src' }, r.siteLabel || say('Added by hand'))),
    );
    if (clamp && r.body.trim() !== '') more(card, r.id);
    return card;
  }

  function videoCard(v: Video): HTMLElement {
    const video = el('video', { controls: '', preload: 'metadata', playsinline: '' });
    video.src = v.url;
    return el('article', { class: 'card vd' }, video, el('div', { class: 'ft' }, el('span', { class: 'nm' }, v.title || v.author)));
  }

  function header(): HTMLElement | null {
    const d = shown.design;
    const title = d.title.trim() !== '' ? el('h2', {}, say(d.title)) : null;
    const description = d.description.trim() !== '' ? el('p', {}, d.description) : null;
    const count = sayCount(shown.reviewCount, '{count} review', '{count} reviews');
    const score =
      d.showRating || d.showCount
        ? el(
            'div',
            { class: 'sc' },
            d.showRating && shown.averageRating !== null ? el('div', { class: 'avg' }, tenths(shown.averageRating)) : null,
            el('div', { class: 'sub' }, d.showRating ? stars(shown.averageRating ?? 0, 16) : null, d.showRating && d.showCount ? el('span', { class: 'bar', 'aria-hidden': 'true' }) : null, d.showCount ? el('span', {}, count) : null),
          )
        : null;
    const href = d.showWriteReview ? shown.writeReviewUrl : null;
    const button = href !== null ? el('a', { class: 'btn', href, target: '_blank', rel: 'noopener noreferrer' }, say('Write a review')) : null;
    if (title === null && description === null && score === null && button === null) return null;
    return el('header', { class: 'hd' }, el('div', { class: 'tt' }, title, description), el('div', { class: 'hr' }, score, button));
  }

  function powered(): HTMLElement | null {
    if (!shown.design.poweredBy || shown.brandName === null) return null;
    return el('div', { class: 'pw' }, `${say('Powered by')} `, el('b', {}, shown.brandName));
  }

  function footer(nav: HTMLElement | null): HTMLElement | null {
    const by = powered();
    if (nav === null && by === null) return null;
    return el('div', { class: 'bt' }, nav ?? el('span', { class: 'pg' }), by);
  }

  function items(clamp: boolean): HTMLElement[] {
    return shown.design.reviewType === 'videos' ? shown.videos.map(videoCard) : shown.reviews.map((r) => reviewCard(r, clamp));
  }

  function every(ms: number, step: () => void): void {
    timer = window.setInterval(() => {
      if (!paused && document.visibilityState !== 'hidden') step();
    }, ms);
  }

  function classic(body: HTMLElement): void {
    const d = shown.design;
    body.append(
      el(
        'div',
        { class: 'ch' },
        el('div', {}, d.title.trim() !== '' ? el('h2', {}, say(d.title)) : null, d.description.trim() !== '' ? el('p', {}, d.description) : null),
        d.showRating || d.showCount
          ? el(
              'div',
              { class: 'cr' },
              d.showRating ? el('div', { class: 'big' }, shown.averageRating === null ? '' : tenths(shown.averageRating), stars(shown.averageRating ?? 0, 18)) : null,
              d.showCount ? el('span', {}, sayCount(shown.reviewCount, 'from {count} review', 'from {count} reviews')) : null,
            )
          : null,
      ),
    );
    const per = cols >= 2 ? 2 : 1;
    const list = shown.design.reviewType === 'videos' ? shown.videos : shown.reviews;
    const pages = Math.max(1, Math.ceil(list.length / per));
    if (page >= pages) page = 0;
    const grid = el('div', { class: 'cl' });
    grid.style.setProperty('--cols', String(per));
    if (shown.design.reviewType === 'videos') for (const v of shown.videos.slice(page * per, page * per + per)) grid.append(videoCard(v));
    else {
      for (const r of shown.reviews.slice(page * per, page * per + per)) {
        grid.append(
          el(
            'div',
            { class: 'ci' },
            el('div', { class: 'top2' }, el('span', {}, r.author || say('Anonymous')), d.showDate ? el('span', { class: 'dt' }, dateOf(r.leftAt)) : null, stars(r.rating, 16)),
            r.body.trim() !== '' ? el('p', { class: 'tx' }, r.body) : null,
          ),
        );
      }
    }
    body.append(grid);
    const nav = pager(pages, d.pagination);
    if (nav !== null) {
      const prev = nav.firstElementChild;
      const next = nav.lastElementChild;
      const row = el('div', { class: 'cn pg' });
      if (prev) row.append(prev);
      const mid = el('div', { class: 'pg' });
      while (nav.firstElementChild && nav.firstElementChild !== next) mid.append(nav.firstElementChild);
      row.append(mid);
      if (next) row.append(next);
      body.append(row);
    }
    const by = powered();
    if (by !== null) body.append(el('div', { class: 'bt' }, by));
  }

  function badge(body: HTMLElement): void {
    const list = shown.reviews;
    if (dismissed || list.length === 0) return;
    if (page >= list.length) page = 0;
    const r = list[page];
    if (r === undefined) return;
    const close = el('button', { class: 'x', type: 'button', 'aria-label': say('Close') }, icon(CLOSE, 14, { fill: 'none', stroke: 'currentColor', 'stroke-width': '2', 'stroke-linecap': 'round' }));
    close.addEventListener('click', () => {
      dismissed = true;
      paint();
    });
    const card = el(
      'aside',
      { class: 'card bdc', 'aria-label': shown.name || say('Reviews'), 'aria-live': 'polite' },
      el(
        'div',
        { class: 'bx' },
        el('div', { class: 'rt' }, el('span', { class: 'num' }, String(Math.round(r.rating))), stars(r.rating, 14)),
        r.body.trim() !== '' ? el('p', { class: 'tx' }, r.body) : null,
        el('div', { class: 'ft' }, shown.design.showAvatar ? el('span', { class: 'av', 'aria-hidden': 'true' }, initials(r.author || say('Anonymous'))) : null, el('span', { class: 'nm' }, r.author || say('Anonymous'))),
      ),
      close,
    );
    body.append(el('div', { class: 'bd' }, el('div', { class: 'bdw' }, card)));
    if (list.length > 1) every(shown.design.sliderSeconds * 1000, () => go(page + 1, list.length));
  }

  function paint(): void {
    if (timer !== null) window.clearInterval(timer);
    timer = null;
    const d = shown.design;
    style.textContent = css(d, mode);
    wrap.className = `w ${mode}${cols === 1 ? ' one' : ''}${shown.layout === 'badge' ? ' bdg' : ''}`;
    wrap.style.setProperty('--cols', String(cols));
    wrap.setAttribute('role', 'region');
    wrap.setAttribute('aria-label', say(d.title) || shown.name || say('Reviews'));
    wrap.replaceChildren();
    const layout = shown.layout;
    if (layout === 'badge') {
      wrap.style.background = 'transparent';
      const body = el('div', { class: mode === 'preview' ? 'pv' : '' });
      badge(body);
      wrap.append(body);
      return;
    }
    wrap.style.removeProperty('background');
    const body = el('div', { class: 'in' });
    wrap.append(body);
    if (layout === 'classic') {
      classic(body);
      return;
    }
    const head = header();
    if (head !== null) body.append(head);
    const none = (d.reviewType === 'videos' ? shown.videos.length : shown.reviews.length) === 0;
    const top = d.summaryPosition === 'top' || layout === 'list';
    if (top) {
      const sum = summaryCard(true);
      if (sum !== null) body.append(el('div', { class: 'top' }, sum));
    }
    if (none) {
      body.append(el('p', { class: 'empty' }, say(d.reviewType === 'videos' ? 'No videos yet' : 'No reviews yet')));
      const end = footer(null);
      if (end !== null) body.append(end);
      return;
    }
    const lead = top ? null : summaryCard(layout !== 'masonry');
    let nav: HTMLElement | null = null;
    if (layout === 'list') {
      body.append(el('div', { class: 'list' }, ...items(false)));
    } else if (layout === 'grid') {
      body.append(el('div', { class: 'grid' }, lead, ...items(true)));
    } else if (layout === 'masonry') {
      body.append(el('div', { class: 'mas' }, lead, ...items(false)));
    } else if (layout === 'carousel') {
      const cards = [...(lead ? [lead] : []), ...items(true)];
      const pages = Math.max(1, Math.ceil(cards.length / cols));
      if (page >= pages) page = 0;
      body.append(el('div', { class: 'grid' }, ...cards.slice(page * cols, page * cols + cols)));
      nav = pager(pages, d.pagination);
    } else {
      const cards = items(false);
      const pages = cards.length;
      if (page >= pages) page = 0;
      body.append(el('div', { class: 'sl' }, lead, cards[page] ?? null));
      if (lead === null) (body.lastElementChild as HTMLElement).style.gridTemplateColumns = 'minmax(0,1fr)';
      nav = pager(pages, d.pagination);
      if (pages > 1) every(d.sliderSeconds * 1000, () => go(page + 1, pages));
    }
    if (d.reviewType === 'reviews' && shown.videos.length > 0) body.append(el('div', { class: 'vids' }, ...shown.videos.map(videoCard)));
    const end = footer(nav);
    if (end !== null) body.append(end);
  }

  paint();
  return {
    host,
    update(next) {
      if (next.layout !== shown.layout) page = 0;
      shown = next;
      paint();
    },
    remove() {
      if (timer !== null) window.clearInterval(timer);
      observer?.disconnect();
      host.remove();
    },
  };
}

function tellHeight(host: HTMLElement): void {
  if (window.parent === window) return;
  let told = -1;
  const tell = () => {
    const height = Math.ceil(host.getBoundingClientRect().height);
    if (height === told) return;
    told = height;
    window.parent.postMessage({ type: 'ps-height', height }, '*');
  };
  tell();
  if (typeof ResizeObserver === 'function') new ResizeObserver(tell).observe(host);
}

async function fetchShown(script: HTMLScriptElement, token: string): Promise<Shown | null> {
  try {
    const src = new URL(script.src);
    const base = src.pathname.replace(/\/_ps\/reviews\.js$/, '');
    const response = await fetch(`${src.origin}${base}/_ps/reviews?widget=${encodeURIComponent(token)}${inPageLanguage()}`, { credentials: 'omit' });
    if (!response.ok) return null;
    const answer = (await response.json()) as { language?: unknown; words?: unknown };
    speak(answer);
    return shownOf(answer);
  } catch {
    return null;
  }
}

function sample(shown: Shown): Shown {
  const day = (n: number) => new Date(Date.now() - n * 86_400_000).toISOString();
  const reviews: Review[] = [
    { id: 's1', rating: 5, body: 'Friendly team, clear prices and the work was done on time. We will be back.', author: 'Ana Lopez', site: 'google', siteLabel: 'Google', leftAt: day(2) },
    { id: 's2', rating: 4, body: 'Good service overall. Booking took two tries, but the visit itself was great.', author: 'Sam Carter', site: 'facebook', siteLabel: 'Facebook', leftAt: day(5) },
    { id: 's3', rating: 5, body: 'They explained every step and left everything spotless.', author: 'Priya Shah', site: 'google', siteLabel: 'Google', leftAt: day(9) },
    { id: 's4', rating: 3, body: 'Fine result, though the follow-up call came later than promised.', author: 'Marcus Reed', site: 'google', siteLabel: 'Google', leftAt: day(14) },
    { id: 's5', rating: 5, body: 'Quick, polite and fairly priced. Highly recommended to anyone nearby.', author: 'Elena Rossi', site: 'manual', siteLabel: '', leftAt: day(21) },
  ];
  return { ...shown, reviews, averageRating: shown.reviewCount > 0 ? shown.averageRating : 4.4, reviewCount: shown.reviewCount > 0 ? shown.reviewCount : reviews.length };
}

function preview(): void {
  const host = el('div', { 'data-ps-reviews': 'preview' });
  document.body.append(host);
  let drawn: Drawn | null = null;
  window.addEventListener('message', (event: MessageEvent) => {
    if (event.source !== window.parent) return;
    const data = event.data as { type?: unknown; shown?: unknown; sample?: unknown } | null;
    if (data === null || typeof data !== 'object' || data.type !== PREVIEW) return;
    const given = shownOf(data.shown);
    if (given === null) return;
    const empty = given.reviews.length === 0 && given.videos.length === 0;
    const shown = empty && data.sample !== false && given.design.reviewType === 'reviews' ? sample(given) : given;
    if (drawn === null) drawn = draw(host, shown, 'preview');
    else drawn.update(shown);
  });
  tellHeight(host);
  window.parent.postMessage({ type: `${PREVIEW}-ready` }, '*');
}

async function frame(script: HTMLScriptElement): Promise<void> {
  const token = decodeURIComponent(location.pathname.split('/').filter(Boolean).at(-1) ?? '');
  const host = el('div', { 'data-ps-reviews': 'frame' });
  document.body.append(host);
  tellHeight(host);
  const shown = await fetchShown(script, token);
  if (shown === null) return;
  draw(host, shown, 'frame');
}

async function inline(script: HTMLScriptElement, token: string): Promise<void> {
  if (document.readyState === 'loading') await new Promise((resolve) => document.addEventListener('DOMContentLoaded', resolve, { once: true }));
  const host = el('div', { 'data-ps-reviews': token });
  if (script.parentNode !== null && script.parentNode !== document.head) script.parentNode.insertBefore(host, script);
  else document.body.append(host);
  const shown = await fetchShown(script, token);
  if (shown === null) {
    console.info('Review widget: this widget is not published, or no longer exists.');
    host.remove();
    return;
  }
  if (shown.layout === 'badge') document.body.append(host);
  draw(host, shown, 'inline');
}

function fitFrames(script: HTMLScriptElement): void {
  let origin: string;
  try {
    origin = new URL(script.src).origin;
  } catch {
    return;
  }
  window.addEventListener('message', (event: MessageEvent) => {
    const data = event.data as { type?: unknown; height?: unknown } | null;
    if (data === null || typeof data !== 'object' || data.type !== 'ps-height' || typeof data.height !== 'number' || data.height < 0) return;
    if (event.origin !== origin) return;
    for (const frame of Array.from(document.querySelectorAll('iframe'))) {
      if (frame.contentWindow !== event.source) continue;
      frame.style.minHeight = '0';
      frame.style.height = `${Math.min(6000, Math.ceil(data.height))}px`;
    }
  });
}

function start(): void {
  const me = document.currentScript;
  if (!(me instanceof HTMLScriptElement)) return;
  if (me.hasAttribute('data-preview')) return preview();
  if (me.hasAttribute('data-review-frame')) {
    void frame(me);
    return;
  }
  const token = me.getAttribute('data-review-widget');
  if (token !== null && token !== '') {
    void inline(me, token);
    return;
  }
  fitFrames(me);
}

start();

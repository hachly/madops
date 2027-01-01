// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { figuresKept, textDirection, writtenRightToLeft } from '@mados/shared/text-direction';
import { lookCss } from './look.ts';
import { cloneElement, createElement as h, isValidElement, type ReactElement, type ReactNode } from 'react';
import { renderToStaticMarkup, renderToString } from 'react-dom/server';
import { baseCss } from './base-css.ts';
import { hole, isSection, renderSection } from './sections.ts';

export interface RenderNode {
  type: string;
  props?: Record<string, unknown> | undefined;
  children?: RenderNode[] | undefined;
}

interface Code {
  head?: string | undefined;
  body?: string | undefined;
  css?: string | undefined;
}

export interface RenderPage {
  id: string;
  name: string;
  path: string;
  alternates: { language: string; path: string }[];
  savedAt: string;
  seo: { title?: string | undefined; description?: string | undefined; image?: string | undefined; canonical?: string | undefined; noindex?: boolean | undefined; nofollow?: boolean | undefined };
  code: Code;
  body: RenderNode[];
}

export interface RenderInputs {
  projectName: string;
  type: string;
  variants: { language: string; pages: RenderPage[] }[];
  notFound: string | null;
  redirects: { from: string; to: string }[];
  seo: {
    title?: string | undefined;
    description?: string | undefined;
    image?: string | undefined;
    verification?: { google?: string | undefined; bing?: string | undefined } | undefined;
    aiCrawlers?: 'allow' | 'block' | undefined;
    llmsTxt?: boolean | undefined;
  };
  code: Code;
  tokens: Record<string, string | number>;
  islands: string[];
  formBase: string;
  site: string;
  fonts?: { family: string; url: string }[] | undefined;
  annotate?: boolean | undefined;
  preview?: boolean | undefined;
  editing?: boolean | undefined;
  canvas?: boolean | undefined;
  now?: number | null | undefined;
}

export interface BuiltFile {
  contentType: string;
  body: string;
  base64?: boolean;
}

export class ComponentFailure extends Error {
  readonly component: string;
  constructor(component: string, message: string) {
    super(`The component ${component} failed while the page rendered: ${message}`);
    this.component = component;
  }
}

type Components = Readonly<Record<string, (props: Record<string, unknown>) => ReactNode>>;

const HEX = /^#(?:[0-9a-f]{3}|[0-9a-f]{6})$/i;
const FONT = /^[A-Za-z0-9][A-Za-z0-9 ,'-]{0,199}$/;
const str = (value: unknown) => (typeof value === 'string' ? value : '');

function tokenOf(value: unknown): string | null {
  if (value === null || typeof value !== 'object' || Array.isArray(value)) return null;
  const token = (value as Record<string, unknown>)['token'];
  return typeof token === 'string' ? token : null;
}

const cssVar = (token: string) => `var(--${token.replace(/\./g, '-')})`;

function colour(value: unknown): string | undefined {
  const token = tokenOf(value);
  if (token !== null) return cssVar(token);
  return typeof value === 'string' && HEX.test(value.trim()) ? value.trim() : undefined;
}

function num(value: unknown): number | undefined {
  const token = tokenOf(value);
  if (token !== null) return undefined;
  return typeof value === 'number' && Number.isFinite(value) && value >= 0 && value <= 10_000 ? value : undefined;
}

function font(value: unknown): string | undefined {
  const token = tokenOf(value);
  if (token !== null) return cssVar(token);
  return typeof value === 'string' && FONT.test(value.trim()) ? value.trim() : undefined;
}

const ALIGN = new Set(['left', 'center', 'right']);
const align = (value: unknown) => (typeof value === 'string' && ALIGN.has(value) ? value : undefined);

const MERGE_FIELD = /\{\{[^{}]+\}\}/g;

function link(value: unknown): string | undefined {
  const text = str(value).trim();
  if (text === '') return undefined;
  if (text.startsWith('/') || text.startsWith('#')) return text;
  if (/^\{\{[^{}]+\}\}$/.test(text)) return text;
  try {
    const url = new URL(text.replace(MERGE_FIELD, '1'));
    return ['http:', 'https:', 'mailto:', 'tel:'].includes(url.protocol) ? (text.includes('{{') ? text : url.href) : undefined;
  } catch {
    return undefined;
  }
}

function image(value: unknown): string | undefined {
  const text = str(value).trim();
  if (/^data:image\/(png|jpeg|gif|webp);base64,/i.test(text)) return text;
  const href = link(text);
  return href !== undefined && !href.startsWith('#') && !href.startsWith('mailto:') && !href.startsWith('tel:') ? href : undefined;
}

function styleRules(type: string, props: Record<string, unknown>): string[] {
  const rules: string[] = [];
  const c = colour(props['colour']);
  if (c) rules.push(`color:${c}`);
  const bg = colour(props['background']);
  if (bg) rules.push(`background:${bg}`);
  const a = align(props['align']);
  if (a) rules.push(`text-align:${a}`);
  const f = font(props['font']);
  if (f) rules.push(`font-family:${f}`);
  const padding = num(props['padding']);
  if (padding !== undefined) rules.push(`padding:${padding}px 16px`);
  const width = num(props['width']);
  if (width !== undefined) rules.push(type === 'image' ? `width:${width}px` : `max-width:${width}px`);
  const height = num(props['height']);
  if (height !== undefined) rules.push(`height:${Math.min(400, height)}px`);
  const gap = num(props['gap']);
  if (gap !== undefined) rules.push(`gap:${gap}px`);
  return rules;
}

interface Context {
  inputs: RenderInputs;
  language: string;
  page: RenderPage;
  components: Components;
  css: string[];
  counter: { n: number };
  nextPath: string | null;
  scripts: Set<string>;
  pictured: { yes: boolean };
}

function hrefFor(ctx: Context, value: unknown): string | undefined {
  const href = link(value);
  if (href === '#next') return ctx.nextPath ?? '#';
  return href;
}

function renderCustom(ctx: Context, node: RenderNode, children: ReactNode[], attrs: { key: number; id: string | undefined; className: string | undefined }): ReactNode {
  const component = ctx.components[node.type];
  if (!component) throw new ComponentFailure(node.type, 'it is not in the build.');
  const props = { ...(node.props ?? {}) };
  const island = ctx.inputs.islands.includes(node.type);
  let html: string;
  try {
    html = (island ? renderToString : renderToStaticMarkup)(h(component as never, props as never, ...children));
  } catch (error) {
    throw new ComponentFailure(node.type, error instanceof Error ? error.message : String(error));
  }
  return h('div', { ...attrs, 'data-island': island ? node.type : undefined, 'data-props': island ? JSON.stringify(props) : undefined, dangerouslySetInnerHTML: { __html: html } });
}

function renderNode(ctx: Context, node: RenderNode, key: number, path = String(key)): ReactNode {
  const out = renderPart(ctx, node, key, path);
  if (ctx.inputs.annotate !== true || !isValidElement(out)) return out;
  const part = out as ReactElement<Record<string, unknown>>;
  const inner = part.props['children'];
  if (part.type === 'ps-if') return isValidElement(inner) ? cloneElement(part, {}, cloneElement(inner as ReactElement<Record<string, unknown>>, { 'data-ps-path': path })) : part;
  return cloneElement(part, { 'data-ps-path': path });
}

function renderPart(ctx: Context, node: RenderNode, key: number, path: string): ReactNode {
  const { breakpoints, visibleWhen, look, id: propId, ...p } = node.props ?? {};
  const kids = () => (node.children ?? []).map((child, i) => renderNode(ctx, child, i, `${path}.${i}`));
  const classes: string[] = [];
  const responsive = (breakpoints !== null && typeof breakpoints === 'object' ? breakpoints : {}) as { tablet?: Record<string, unknown>; phone?: Record<string, unknown> };
  const when = (visibleWhen !== null && typeof visibleWhen === 'object' ? visibleWhen : {}) as { devices?: unknown; query?: unknown };
  const devices = Array.isArray(when.devices) ? (when.devices as string[]) : undefined;
  const own = lookCss('_', look);
  if (responsive.tablet || responsive.phone || (devices && devices.length < 3) || own.length > 0) {
    const cls = `ps-n${++ctx.counter.n}`;
    classes.push(cls);
    for (const rule of lookCss(cls, look)) ctx.css.push(rule);
    if (responsive.tablet) {
      const rules = styleRules(node.type, responsive.tablet);
      if (rules.length) ctx.css.push(`@media (max-width:1024px){.${cls}{${rules.map((r) => `${r} !important`).join(';')}}}`);
    }
    if (responsive.phone) {
      const rules = styleRules(node.type, responsive.phone);
      if (rules.length) ctx.css.push(`@media (max-width:640px){.${cls}{${rules.map((r) => `${r} !important`).join(';')}}}`);
    }
    if (devices && devices.length < 3) {
      if (!devices.includes('desktop')) ctx.css.push(`@media (min-width:1025px){.${cls}{display:none !important}}`);
      if (!devices.includes('tablet')) ctx.css.push(`@media (min-width:641px) and (max-width:1024px){.${cls}{display:none !important}}`);
      if (!devices.includes('phone')) ctx.css.push(`@media (max-width:640px){.${cls}{display:none !important}}`);
    }
  }
  const className = (base: string) => [base, ...classes].filter(Boolean).join(' ') || undefined;
  const id = typeof propId === 'string' ? propId : undefined;
  const previewNote = (words: string) => h('div', { key, id, className: className('ps-preview-note') }, words);
  const field = (name: string) => ctx.inputs.annotate ? { 'data-ps-field': name } : {};
  const text = (prop: string): ReactNode => {
    const wide = str(p[prop]);
    const tablet = responsive.tablet?.[prop];
    const phone = responsive.phone?.[prop];
    if (typeof tablet !== 'string' && typeof phone !== 'string') return wide;
    return [
      h('span', { key: 'd', className: 'ps-only-desktop', ...field(prop) }, wide),
      h('span', { key: 't', className: 'ps-only-tablet', ...field(typeof tablet === 'string' ? `breakpoints/tablet/${prop}` : prop) }, typeof tablet === 'string' ? tablet : wide),
      h('span', { key: 'p', className: 'ps-only-phone', ...field(typeof phone === 'string' ? `breakpoints/phone/${prop}` : typeof tablet === 'string' ? `breakpoints/tablet/${prop}` : prop) }, typeof phone === 'string' ? phone : typeof tablet === 'string' ? tablet : wide),
    ];
  };
  let out: ReactNode;
  if (node.type === 'hero' && image(p['image']) !== undefined) ctx.pictured.yes = true;
  if (isSection(node.type)) out = renderSection(node.type, p, kids(), { href: (value) => hrefFor(ctx, value), image, annotate: ctx.inputs.annotate, canvas: ctx.inputs.canvas, cart: ctx.inputs.type === 'store' }, { key, id, className: classes.join(' ') || undefined });
  else switch (node.type) {
    case 'section':
      out = h(p['role'] === 'header' || p['role'] === 'footer' || p['role'] === 'main' || p['role'] === 'aside' ? p['role'] : 'section', { key, id, className: className('ps-section'), style: { background: colour(p['background']), padding: num(p['padding']) === undefined ? undefined : `${num(p['padding'])}px 16px` } }, h('div', { className: 'ps-container' }, kids()));
      break;
    case 'container':
      out = h('div', { key, id, className: className('ps-container'), style: num(p['width']) === undefined ? undefined : { maxWidth: `${num(p['width'])}px` } }, kids());
      break;
    case 'columns':
      out = h('div', { key, id, className: className('ps-columns'), style: num(p['gap']) === undefined ? undefined : { gap: `${num(p['gap'])}px` } }, kids());
      break;
    case 'column':
      out = h('div', { key, id, className: className('ps-column'), style: num(p['width']) === undefined ? undefined : { flexBasis: `${num(p['width'])}px` } }, kids());
      break;
    case 'heading': {
      const level = Math.min(6, Math.max(1, Math.round(num(p['level']) ?? 1)));
      out = h(`h${level}`, { key, id, className: className(''), ...field('text'), style: { color: colour(p['colour']), textAlign: align(p['align']), fontFamily: font(p['font']) } }, text('text'));
      break;
    }
    case 'text':
      out = h('p', { key, id, className: className(''), ...field('text'), style: { color: colour(p['colour']), textAlign: align(p['align']), fontFamily: font(p['font']), whiteSpace: 'pre-line' } }, text('text'));
      break;
    case 'button': {
      const href = hrefFor(ctx, p['href']);
      const popup = href?.startsWith('#popup:') ? href.slice('#popup:'.length) : null;
      if (popup !== null) ctx.scripts.add('popup');
      out = h(
        'p',
        { key, id, className: className(''), style: { textAlign: align(p['align']) } },
        h('a', { className: 'ps-button', ...field('text'), href: popup !== null ? `#${popup}` : href, 'data-popup': popup ?? undefined, style: { background: colour(p['background']), color: colour(p['colour']) } }, text('text')),
      );
      break;
    }
    case 'image': {
      const src = image(p['src']);
      if (src === undefined) return ctx.inputs.canvas === true ? h('div', { key, id, className: className('') }, hole('Add a picture', 'ps-image', field('src'))) : null;
      const first = !ctx.pictured.yes;
      ctx.pictured.yes = true;
      const img = h('img', { className: 'ps-image', ...field('src'), src, alt: str(p['alt']), width: num(p['width']), loading: first ? undefined : 'lazy', fetchPriority: first ? 'high' : undefined, decoding: 'async' });
      const href = hrefFor(ctx, p['href']);
      out = href === undefined ? h('div', { key, id, className: className('') }, img) : h('a', { key, id, className: className(''), href }, img);
      break;
    }
    case 'divider':
      out = h('hr', { key, id, className: className('ps-divider'), style: colour(p['colour']) ? { borderTopColor: colour(p['colour']) } : undefined });
      break;
    case 'spacer':
      out = h('div', { key, id, className: className(''), 'aria-hidden': 'true', style: { height: `${Math.min(400, num(p['height']) ?? 24)}px` } });
      break;
    case 'html':
      out = h('div', { key, id, className: className('ps-html'), dangerouslySetInnerHTML: { __html: str(p['html']) } });
      break;
    case 'form': {
      const formId = str(p['formId']);
      out = h('iframe', { key, id, className: className('ps-form'), src: `${ctx.inputs.formBase}${encodeURIComponent(formId)}?site=${encodeURIComponent(ctx.inputs.site)}${ctx.inputs.editing === true ? '&ps-editing=1' : ''}${/^en\b/i.test(ctx.language) ? '' : `&lang=${encodeURIComponent(ctx.language)}`}`, title: 'Form', loading: 'lazy', referrerPolicy: 'no-referrer-when-downgrade', 'data-form': formId });
      break;
    }
    case 'calendar': {
      const src = link(p['link']);
      if (src === undefined || !/^https?:\/\//.test(src) || !new URL(src).pathname.startsWith('/book/')) {
        if (ctx.inputs.editing !== true) return null;
        out = previewNote('Choose a Calendar to show here.');
        break;
      }
      if (ctx.inputs.preview === true) {
        out = previewNote('The booking calendar shows here on the published page.');
        break;
      }
      const framed = new URL(src);
      if (ctx.inputs.type === 'funnel' && ctx.nextPath !== null) framed.searchParams.set('next', ctx.nextPath);
      out = h('iframe', { key, id, className: className('ps-calendar'), src: framed.href, title: 'Book a time', loading: 'lazy' });
      break;
    }
    case 'video': {
      const src = link(p['src']);
      if (src === undefined || src.startsWith('#')) {
        if (ctx.inputs.canvas !== true) return null;
        out = h('div', { key, id, className: className('ps-hole ps-video') }, 'Add a video');
        break;
      }
      const youtube = /^https:\/\/(?:www\.|m\.)?(?:youtube\.com\/(?:watch\?(?:[^#]*&)?v=|shorts\/|live\/)|youtu\.be\/)([A-Za-z0-9_-]{6,20})/.exec(src)?.[1];
      const vimeo = /^https:\/\/(?:www\.)?vimeo\.com\/(\d{4,12})/.exec(src)?.[1];
      const title = str(p['title']) || 'Video';
      out =
        youtube !== undefined || vimeo !== undefined
          ? ctx.inputs.preview === true
            ? previewNote('The video plays here on the published page.')
            : h('iframe', { key, id, className: className('ps-video'), src: youtube !== undefined ? `https://www.youtube-nocookie.com/embed/${youtube}` : `https://player.vimeo.com/video/${vimeo ?? ''}`, title, allowFullScreen: true, loading: 'lazy' })
          : h('video', { key, id, className: className('ps-video'), src, controls: true, playsInline: true, preload: 'metadata', autoPlay: p['autoplay'] === true ? true : undefined, muted: p['autoplay'] === true ? true : undefined, title });
      break;
    }
    case 'popup': {
      ctx.scripts.add('popup');
      const name = str(p['name']).replace(/[^A-Za-z0-9_-]/g, '') || `popup${ctx.counter.n}`;
      out = h(
        'dialog',
        { key, id: name, className: className('ps-popup'), 'data-trigger': str(p['trigger']) || 'click', 'data-delay': String(num(p['delay']) ?? 0), 'aria-label': name },
        h('form', { method: 'dialog', className: 'ps-popup-close' }, h('button', { type: 'submit', 'aria-label': 'Close' }, '×')),
        kids(),
      );
      break;
    }
    case 'menu': {
      const links = Array.isArray(p['links']) ? (p['links'] as unknown[]) : [];
      out = h(
        'nav',
        { key, id, className: className('ps-menu'), style: { textAlign: align(p['align']) }, 'aria-label': 'Menu' },
        links.map((entry, i) => {
          const item = entry !== null && typeof entry === 'object' ? (entry as Record<string, unknown>) : {};
          const href = hrefFor(ctx, item['href']);
          return href === undefined ? null : h('a', { key: i, href }, str(item['label']) || href);
        }),
      );
      break;
    }
    case 'posts': {
      const category = str(p['category']).replace(/[^A-Za-z0-9 _-]/g, '');
      const limit = Math.min(100, Math.max(1, Math.round(num(p['limit']) ?? 10)));
      out = h('div', { key, id, className: className('ps-posts'), dangerouslySetInnerHTML: { __html: `<!--ps-posts:${encodeURIComponent(category)}:${limit}-->` } });
      break;
    }
    case 'products': {
      const limit = Math.min(100, Math.max(1, Math.round(num(p['limit']) ?? 24)));
      out = h('div', { key, id, className: className('ps-products-grid'), dangerouslySetInnerHTML: { __html: `<!--ps-products:${limit}-->` } });
      break;
    }
    case 'block':
      out = null;
      break;
    case 'countdown':
      ctx.scripts.add('countdown');
      out = h('div', { key, id, className: className('ps-countdown'), role: 'timer', 'data-until': str(p['until']), 'data-message': str(p['message']) }, countdownParts(ctx, str(p['until'])));
      break;
    case 'webinar-register': {
      ctx.scripts.add('webinar');
      const field = (name: string, label: string, type: string, auto: string, required: boolean) =>
        h('label', { key: name, className: 'ps-webinar-field' }, h('span', null, label), h('input', { name, type, autoComplete: auto, maxLength: name === 'email' ? 320 : 100, required: required ? true : undefined }));
      out = h(
        'form',
        { key, id, className: className('ps-webinar-register'), 'data-ps-webinar': 'register', 'data-next': link(p['next']) ?? '/confirmed', noValidate: true },
        h('fieldset', { className: 'ps-webinar-times' }, h('legend', null, str(p['timeLabel']) || 'Choose a time'), h('div', { className: 'ps-webinar-slots', dangerouslySetInnerHTML: { __html: `<!--ps-webinar-times:${encodeURIComponent(str(p['emptyText']) || 'No upcoming times yet. Check back soon.')}-->` } })),
        field('firstName', str(p['firstNameLabel']) || 'First name', 'text', 'given-name', false),
        field('lastName', str(p['lastNameLabel']) || 'Last name', 'text', 'family-name', false),
        field('email', str(p['emailLabel']) || 'Email', 'email', 'email', true),
        h('button', { className: 'ps-button', type: 'submit' }, str(p['buttonText']) || 'Save my seat'),
        h('p', { className: 'ps-webinar-status', role: 'status', 'aria-live': 'polite' }),
        ctx.inputs.preview !== true ? h('ps-webinar', { dangerouslySetInnerHTML: { __html: WEBINAR_MARK } }) : null,
      );
      break;
    }
    case 'webinar-confirmation':
      ctx.scripts.add('webinar');
      out = h(
        'div',
        { key, id, className: className('ps-webinar-confirmation'), 'data-ps-webinar': 'confirmation' },
        h('p', { className: 'ps-webinar-when', hidden: ctx.inputs.preview !== true ? true : undefined }, ctx.inputs.preview === true ? 'The time they registered for shows here, in their time zone.' : ''),
        h(
          'p',
          { className: 'ps-webinar-actions', hidden: ctx.inputs.preview !== true ? true : undefined },
          h('a', { className: 'ps-button', 'data-webinar-join': '' }, str(p['joinText']) || 'Open your watch page'),
          ' ',
          h('a', { className: 'ps-webinar-calendar', 'data-webinar-calendar': '', download: 'webinar.ics' }, str(p['calendarText']) || 'Add to calendar'),
          ' ',
          h('a', { className: 'ps-webinar-calendar', 'data-webinar-google': '', target: '_blank', rel: 'noopener' }, 'Google Calendar'),
        ),
        h('p', { className: 'ps-webinar-emailed', hidden: true }, str(p['emailedText']) || 'You were registered already, so we have emailed your personal watch link to you again.'),
        h('p', { className: 'ps-webinar-note' }, str(p['note']) || 'Your personal watch link is in your email too, with a reminder a day and an hour before.'),
        ctx.inputs.preview !== true ? h('ps-webinar', { dangerouslySetInnerHTML: { __html: WEBINAR_MARK } }) : null,
      );
      break;
    case 'webinar-watch':
      ctx.scripts.add('webinar');
      if (ctx.inputs.preview === true) {
        out = previewNote('The live room or the recording plays here, from each registrant’s own link.');
        break;
      }
      out = h(
        'div',
        { key, id, className: className('ps-webinar-watch'), 'data-ps-webinar': 'watch' },
        h('iframe', { className: 'ps-webinar-frame', title: 'Webinar', allow: 'autoplay; fullscreen; camera; microphone; display-capture', hidden: true }),
        h('p', { className: 'ps-webinar-status' }, str(p['note']) || 'Open this page from the link in your confirmation email to watch.'),
        h('ps-webinar', { dangerouslySetInnerHTML: { __html: WEBINAR_MARK } }),
      );
      break;
    default:
      out = renderCustom(ctx, { ...node, type: node.type.startsWith('custom/') ? node.type.slice('custom/'.length) : node.type, props: p }, kids(), { key, id, className: className('ps-custom') });
  }
  const query = when.query !== null && typeof when.query === 'object' ? Object.entries(when.query as Record<string, unknown>) : [];
  if (query.length > 0) {
    const rule = query.map(([name, value]) => `${encodeURIComponent(name)}${typeof value === 'string' ? `=${encodeURIComponent(value)}` : ''}`).join('&');
    return h('ps-if', { key, 'data-if': rule }, out);
  }
  return out;
}

const COUNTED = [
  ['day', 86_400, Infinity],
  ['hour', 3_600, 24],
  ['minute', 60, 60],
  ['second', 1, 60],
] as const;

function countdownParts(ctx: Context, until: string): ReactNode[] {
  const { now } = ctx.inputs;
  const left = now ? Math.max(0, Math.floor((Date.parse(until) - now) / 1000)) || 0 : 0;
  return COUNTED.map(([unit, seconds, of]) => {
    const label = new Intl.NumberFormat(ctx.language, { style: 'unit', unit, unitDisplay: 'long' }).formatToParts(2).find((part) => part.type === 'unit');
    return h('span', { key: unit, className: 'ps-count' }, h('b', null, String(Math.floor(left / seconds) % of)), h('small', null, label?.value ?? unit));
  });
}

export const WEBINAR_MARK = '<!--ps-webinar-->';
export const WEBINAR_PART = `<ps-webinar>${WEBINAR_MARK}</ps-webinar>`;

const WEBINAR_SCRIPT = `(function(){var el=document.querySelector('script.ps-webinar-data'),d=null;try{d=el?JSON.parse(el.textContent):null}catch(e){d=null}
var K='ps-webinar:'+(d&&d.id?d.id:'');
function when(iso){try{return new Intl.DateTimeFormat(undefined,{weekday:'long',day:'numeric',month:'long',year:'numeric',hour:'numeric',minute:'2-digit',timeZoneName:'short'}).format(new Date(iso))}catch(e){return iso}}
function keep(v){try{sessionStorage.setItem(K,JSON.stringify(v))}catch(e){}}
function kept(){try{return JSON.parse(sessionStorage.getItem(K)||'null')}catch(e){return null}}
function stamp(t){return new Date(t).toISOString().replace(/[-:]/g,'').replace(/\\.\\d{3}/,'')}
function ics(s){return String(s).replace(/[\\\\;,]/g,function(c){return '\\\\'+c}).replace(/\\r?\\n/g,'\\\\n')}
document.querySelectorAll('form[data-ps-webinar="register"]').forEach(function(f){var slots=f.querySelector('.ps-webinar-slots'),st=f.querySelector('.ps-webinar-status'),btn=f.querySelector('button[type="submit"]'),times=d&&d.times?d.times:[];if(!slots)return;
if(!slots.querySelector('input')){if(btn)btn.disabled=true;return}
slots.querySelectorAll('time').forEach(function(t){t.textContent=when(t.dateTime)});
f.addEventListener('submit',function(e){e.preventDefault();if(!d)return;var pick=f.querySelector('input[name="ps-webinar-time"]:checked'),t=times[pick?Number(pick.value):0],email=f.elements.namedItem('email'),first=f.elements.namedItem('firstName'),last=f.elements.namedItem('lastName');
if(!email||!email.value.trim()||!email.checkValidity()){if(email){email.focus();email.reportValidity()}return}
var body={webinarId:d.id,sessionId:t.s,startsAt:t.at,email:email.value.trim()};if(first&&first.value.trim())body.firstName=first.value.trim();if(last&&last.value.trim())body.lastName=last.value.trim();
var h={'content-type':'application/json'};
btn.disabled=true;st.textContent='';
fetch(d.api+'/sites/webinars/register',{method:'POST',headers:h,body:JSON.stringify(body)}).then(function(r){return r.json()}).then(function(j){var a=j&&j.data;if(a&&a.registrantId){keep({at:t.at,m:t.m,watch:a.watchUrl||null,name:d.name});location.href=f.getAttribute('data-next')||'/confirmed';return}
btn.disabled=false;var er=j&&j.error||{};st.textContent=er.fields&&er.fields[0]&&er.fields[0].message||er.message||'Something went wrong. Try again in a moment.'}).catch(function(){btn.disabled=false;st.textContent='Could not reach us. Check your connection and try again.'})})});
document.querySelectorAll('[data-ps-webinar="confirmation"]').forEach(function(c){var v=kept();if(!v||!v.at)return;var w=c.querySelector('.ps-webinar-when'),a=c.querySelector('.ps-webinar-actions');if(w){w.textContent=when(v.at);w.hidden=false}
var start=Date.parse(v.at),end=start+(Number(v.m)||60)*60000,title=v.name||document.title,join=c.querySelector('[data-webinar-join]'),cal=c.querySelector('[data-webinar-calendar]'),g=c.querySelector('[data-webinar-google]');
if(join){if(v.watch)join.href=v.watch;else join.hidden=true}var em=c.querySelector('.ps-webinar-emailed');if(em&&!v.watch)em.hidden=false;
if(cal){var text='BEGIN:VCALENDAR\\r\\nVERSION:2.0\\r\\nPRODID:-//site//webinar//EN\\r\\nBEGIN:VEVENT\\r\\nUID:'+stamp(start)+'-'+(d&&d.id?d.id:'webinar')+'\\r\\nDTSTAMP:'+stamp(Date.now())+'\\r\\nDTSTART:'+stamp(start)+'\\r\\nDTEND:'+stamp(end)+'\\r\\nSUMMARY:'+ics(title)+'\\r\\n'+(v.watch?'URL:'+v.watch+'\\r\\nDESCRIPTION:'+ics(v.watch)+'\\r\\n':'')+'END:VEVENT\\r\\nEND:VCALENDAR\\r\\n';try{cal.href=URL.createObjectURL(new Blob([text],{type:'text/calendar'}))}catch(x){cal.hidden=true}}
if(g)g.href='https://calendar.google.com/calendar/render?action=TEMPLATE&text='+encodeURIComponent(title)+'&dates='+stamp(start)+'/'+stamp(end)+(v.watch?'&details='+encodeURIComponent(v.watch):'');
if(a)a.hidden=false});
document.querySelectorAll('[data-ps-webinar="watch"]').forEach(function(w){var m=/\\/watch\\/([A-Za-z0-9_-]{20,200})\\/?$/.exec(location.pathname),fr=w.querySelector('iframe'),st=w.querySelector('.ps-webinar-status');if(!m||!d||!d.app||!fr)return;fr.src=d.app+'/webinar/watch/'+m[1];fr.hidden=false;if(st)st.hidden=true})})();`;

export const LIBRARY_SCRIPTS: Readonly<Record<string, string>> = {
  webinar: WEBINAR_SCRIPT,
  popup: `document.querySelectorAll('a[data-popup]').forEach(function(a){a.addEventListener('click',function(e){var d=document.getElementById(a.getAttribute('data-popup'));if(d&&d.showModal){e.preventDefault();d.showModal();}});});document.querySelectorAll('dialog.ps-popup').forEach(function(d){var t=d.getAttribute('data-trigger');var ms=Number(d.getAttribute('data-delay')||0)*1000;if(t==='load')d.showModal();if(t==='timer')setTimeout(function(){d.showModal();},ms);if(t==='exit')document.addEventListener('mouseleave',function o(){d.showModal();document.removeEventListener('mouseleave',o);});});`,
  countdown: `document.querySelectorAll('.ps-countdown').forEach(function(el){var end=Date.parse(el.getAttribute('data-until')),n=el.querySelectorAll('b');function tick(){var s=Math.max(0,Math.floor((end-Date.now())/1000));if(!s){el.textContent=el.getAttribute('data-message')||'';el.hidden=!el.textContent;return;}[Math.floor(s/86400),Math.floor(s%86400/3600),Math.floor(s%3600/60),s%60].forEach(function(v,i){if(n[i])n[i].textContent=String(v)});setTimeout(tick,1000);}tick();});`,
};

function fontFaces(fonts: readonly { family: string; url: string }[]): string {
  const formats: Readonly<Record<string, string>> = { woff2: 'woff2', woff: 'woff', ttf: 'truetype', otf: 'opentype' };
  return fonts
    .filter((f) => /^[A-Za-z0-9 _-]{1,64}$/.test(f.family) && /^(\/assets\/|https:\/\/)[A-Za-z0-9._~:/?#=&%+-]+$/.test(f.url))
    .map((f) => {
      const format = formats[f.url.split('?')[0]?.split('.').pop()?.toLowerCase() ?? ''];
      return `@font-face{font-family:"${f.family}";src:url("${f.url}")${format ? ` format("${format}")` : ''};font-display:swap}`;
    })
    .join('');
}

const STEP_NAME = /^(Step|Opt-in|Sales page|Webinar|Thank you|Registration|Confirmation|Watch)( \d+)?$/;

function headline(nodes: readonly RenderNode[]): string {
  for (const node of nodes) {
    const own = node.type === 'hero' ? str(node.props?.['headline']) : node.type === 'heading' ? str(node.props?.['text']) : '';
    const found = own.trim() || headline(node.children ?? []);
    if (found) return found;
  }
  return '';
}

const publicName = (page: RenderPage) => (STEP_NAME.test(page.name) && headline(page.body)) || page.name;

function languageName(code: string): string {
  try {
    const name = new Intl.DisplayNames([code], { type: 'language' }).of(code);
    return name ? name.charAt(0).toLocaleUpperCase(code) + name.slice(1) : code;
  } catch {
    return code;
  }
}

function faqData(page: RenderPage): string {
  if ((page.code.head ?? '').includes('"FAQPage"')) return '';
  const pairs: { question: string; answer: string }[] = [];
  const walk = (nodes: readonly RenderNode[]) => {
    for (const node of nodes) {
      if (node.type === 'faq' && Array.isArray(node.props?.['items'])) {
        for (const item of node.props['items'] as unknown[]) {
          const q = item !== null && typeof item === 'object' ? (item as Record<string, unknown>) : {};
          const question = str(q['question']).trim();
          const answer = str(q['answer']).trim();
          if (question !== '' && answer !== '') pairs.push({ question, answer });
        }
      }
      if (node.children) walk(node.children);
    }
  };
  walk(page.body);
  if (pairs.length === 0) return '';
  const data = { '@context': 'https://schema.org', '@type': 'FAQPage', mainEntity: pairs.map((pair) => ({ '@type': 'Question', name: pair.question, acceptedAnswer: { '@type': 'Answer', text: pair.answer } })) };
  return `<script type="application/ld+json">${JSON.stringify(data).replace(/</g, '\\u003c')}</script>`;
}

const BING_VERIFICATION = 'msvalidate.01';

function fontPreloads(inputs: RenderInputs): ReactNode[] {
  const named = [inputs.tokens['font.body'], inputs.tokens['font.heading']].map((value) => String(value ?? ''));
  return (inputs.fonts ?? [])
    .filter((f) => /^\/assets\/[A-Za-z0-9._~/-]+\.woff2$/.test(f.url) && named.some((value) => value.includes(f.family)))
    .slice(0, 2)
    .map((f) => h('link', { key: `fp-${f.url}`, rel: 'preload', as: 'font', type: 'font/woff2', href: f.url, crossOrigin: '' }));
}

function pageHtml(ctx: Context, body: ReactElement[], options: { noindex: boolean; title: string }): string {
  const { inputs, page } = ctx;
  const description = page.seo.description || inputs.seo.description || '';
  const imageUrl = page.seo.image || inputs.seo.image || '';
  const robots = [options.noindex ? 'noindex' : '', page.seo.nofollow === true ? 'nofollow' : ''].filter(Boolean).join(', ');
  const verification = inputs.seo.verification ?? {};
  const head: ReactNode[] = [
    h('meta', { key: 'c', charSet: 'utf-8' }),
    h('meta', { key: 'v', name: 'viewport', content: 'width=device-width, initial-scale=1' }),
    h('title', { key: 't' }, options.title),
    ...fontPreloads(inputs),
    description ? h('meta', { key: 'd', name: 'description', content: description }) : null,
    h('meta', { key: 'oty', property: 'og:type', content: 'website' }),
    h('meta', { key: 'osn', property: 'og:site_name', content: inputs.seo.title || inputs.projectName }),
    h('meta', { key: 'ot', property: 'og:title', content: options.title }),
    description ? h('meta', { key: 'od', property: 'og:description', content: description }) : null,
    imageUrl ? h('meta', { key: 'oi', property: 'og:image', content: imageUrl }) : null,
    imageUrl ? h('meta', { key: 'tc', name: 'twitter:card', content: 'summary_large_image' }) : null,
    page.seo.canonical ? h('link', { key: 'cn', rel: 'canonical', href: page.seo.canonical }) : null,
    robots ? h('meta', { key: 'r', name: 'robots', content: robots }) : null,
    verification.google ? h('meta', { key: 'vg', name: 'google-site-verification', content: verification.google }) : null,
    verification.bing ? h('meta', { key: 'vb', name: BING_VERIFICATION, content: verification.bing }) : null,
    ...page.alternates.map((alt) => h('link', { key: `alt-${alt.language}`, rel: 'alternate', hrefLang: alt.language, href: alt.path })),
    h('style', { key: 's', dangerouslySetInnerHTML: { __html: `${fontFaces(inputs.fonts ?? [])}${baseCss(inputs.tokens)}\n${ctx.css.join('\n')}` } }),
    inputs.code.css ? h('style', { key: 'pc', dangerouslySetInnerHTML: { __html: inputs.code.css } }) : null,
    page.code.css ? h('style', { key: 'gc', dangerouslySetInnerHTML: { __html: page.code.css } }) : null,
  ];
  const headHtml = renderToStaticMarkup(h('head', null, head)).replace(/<\/head>$/, () => `${inputs.code.head ?? ''}${page.code.head ?? ''}${faqData(page)}</head>`);
  const scripts = [...ctx.scripts].map((name) => `<script>${LIBRARY_SCRIPTS[name] ?? ''}</script>`).join('');
  const islands = inputs.islands.length > 0 ? '<script type="module" src="/assets/islands.js"></script>' : '';
  const switcher =
    page.alternates.length > 1
      ? h(
          'nav',
          { className: 'ps-languages', 'aria-label': 'Language' },
          page.alternates.map((alt) => h('a', { key: alt.language, href: alt.path, hrefLang: alt.language, lang: alt.language, ...(alt.language === ctx.language ? { 'aria-current': 'page' } : {}) }, languageName(alt.language))),
        )
      : null;
  const bodyHtml = renderToStaticMarkup(h('body', null, h('main', null, body), switcher)).replace(/<\/body>$/, () => `${scripts}${islands}${inputs.code.body ?? ''}${page.code.body ?? ''}</body>`);
  const language = ctx.language.replace(/[^A-Za-z-]/g, '') || 'en';
  const rightToLeft = textDirection(language) === 'rtl' || (language === 'en' && writtenRightToLeft(bodyHtml.replace(/<(script|style)[\s\S]*?<\/\1>|<[^>]*>/g, ' ')));
  const kept = rightToLeft && !bodyHtml.includes(' data-island=');
  return `<!doctype html><html lang="${language}"${rightToLeft ? ' dir="rtl"' : ''}>${headHtml}${figuresKept(bodyHtml, kept)}</html>`;
}

export function fileFor(path: string): string {
  const trimmed = path.replace(/^\/+/, '').replace(/\/+$/, '');
  return trimmed === '' ? 'index.html' : `${trimmed}/index.html`;
}

export function renderSite(inputs: RenderInputs, components: Components): Record<string, BuiltFile> {
  const files: Record<string, BuiltFile> = {};
  const html = (body: string): BuiltFile => ({ contentType: 'text/html; charset=utf-8', body });
  const pageMeta: { id: string; name: string; path: string; title: string; noindex: boolean; savedAt: string; language: string }[] = [];
  for (const variant of inputs.variants) {
    variant.pages.forEach((page, i) => {
      const next = variant.pages[i + 1];
      const ctx: Context = { inputs, language: variant.language, page, components, css: [], counter: { n: 0 }, nextPath: next ? next.path : null, scripts: new Set(), pictured: { yes: false } };
      const body = page.body.map((node, k) => renderNode(ctx, node, k)).filter((node): node is ReactElement => node !== null && node !== undefined);
      const title = page.seo.title || (inputs.seo.title ? `${publicName(page)} | ${inputs.seo.title}` : publicName(page));
      const noindex = page.seo.noindex === true;
      const doc = pageHtml(ctx, body, { noindex, title }).replace(/<ps-if data-if="([^"]*)">/g, '<!--ps-if:$1-->').replace(/<\/ps-if>/g, '<!--/ps-if-->');
      if (page.id === inputs.notFound && variant === inputs.variants[0]) files['404.html'] = html(pageHtml(ctx, body, { noindex: true, title }).replace(/<ps-if data-if="[^"]*">|<\/ps-if>/g, ''));
      files[fileFor(page.path)] = html(doc);
      pageMeta.push({ id: page.id, name: page.name, path: page.path, title, noindex: noindex || page.id === inputs.notFound, savedAt: page.savedAt, language: variant.language });
    });
  }
  files['_site.json'] = {
    contentType: 'application/json',
    body: JSON.stringify({ name: inputs.seo.title || inputs.projectName, description: inputs.seo.description ?? null, pages: pageMeta, redirects: inputs.redirects, aiCrawlers: inputs.seo.aiCrawlers ?? 'allow', llmsTxt: inputs.seo.llmsTxt !== false }),
  };
  return files;
}

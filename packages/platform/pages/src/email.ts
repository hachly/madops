// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { sharedSandbox } from './sandbox.ts';
import { convert, type HtmlToTextOptions } from 'html-to-text';
import sanitizeHtml from 'sanitize-html';
import { fillMergeFields, mergeSpotAt, type MergeSpot } from '@mados/record-core';
import { EMAIL_LOOK, escapeHtml, markLink, markParts, safeUrl, LINK_SCHEMES, WEB_SCHEMES, type MarkRun, replaceMergeFields } from '@mados/shared';
import type { Document } from './format.ts';
import { colour, fillBody, num, str, type Fill, type Filled, type Tokens, type Warning } from './tokens.ts';

export interface EmailOptions {
  tokens: Tokens;
  fill: Fill;
  owner?: string;
  title?: string;
  preview?: string;
  base?: string;
  mode?: 'light' | 'dark';
  device?: 'desktop' | 'mobile';
}

export interface RenderedEmail {
  html: string;
  text: string;
  warnings: Warning[];
}

const L = EMAIL_LOOK;
const DARK = L.dark;
const WIDTH = L.width;
const FALLBACK = L.fallback;
const px = ([a, b]: readonly [number, number]) => `${a}px ${b}px`;

const esc = escapeHtml;
const PREHEADER_PAD = '&#847;&zwnj;&nbsp;'.repeat(24);
const lines = (text: string) => esc(text).replace(/\r?\n/g, '<br>');

const STYLE_VALUE = /^(?!.*(?:url\s*\(|expression\s*\(|javascript:|vbscript:|@import|\\|behavior|binding))[^;{}<>]*$/i;
const STYLE_PROPS = [
  'color', 'background-color', 'font-family', 'font-size', 'font-weight', 'font-style', 'line-height', 'letter-spacing', 'text-align',
  'text-decoration', 'text-transform', 'vertical-align', 'white-space', 'direction', 'display', 'width', 'height', 'max-width', 'min-width',
  'margin', 'margin-top', 'margin-right', 'margin-bottom', 'margin-left', 'padding', 'padding-top', 'padding-right', 'padding-bottom',
  'padding-left', 'border', 'border-top', 'border-right', 'border-bottom', 'border-left', 'border-color', 'border-width', 'border-style',
  'border-radius', 'border-collapse',
];

export function cleanHtml(html: string): string {
  return sanitizeHtml(html, {
    allowedTags: [...sanitizeHtml.defaults.allowedTags, 'img', 'span', 'font', 'center', 'u', 's', 'small', 'big', 'sup', 'sub'],
    allowedAttributes: {
      '*': ['class', 'style', 'align', 'valign', 'width', 'height', 'bgcolor', 'color', 'dir', 'lang', 'title', 'role', 'border', 'cellpadding', 'cellspacing', 'colspan', 'rowspan', 'id'],
      a: ['href', 'name', 'target', 'rel'],
      img: ['src', 'alt', 'width', 'height'],
      font: ['face', 'size', 'color'],
    },
    allowedStyles: { '*': Object.fromEntries(STYLE_PROPS.map((prop) => [prop, [STYLE_VALUE]])) },
    allowedSchemes: [...LINK_SCHEMES],
    allowedSchemesByTag: { img: ['http', 'https', 'data'] },
    allowProtocolRelative: false,
    disallowedTagsMode: 'discard',
  });
}

const TEXT_OPTIONS: HtmlToTextOptions = {
  wordwrap: false,
  formatters: {
    altText(elem, _walk, builder) {
      const attribs = (elem as { attribs?: Record<string, unknown> }).attribs ?? {};
      const alt = typeof attribs['alt'] === 'string' ? attribs['alt'].trim() : '';
      if (alt) builder.addInline(`[${alt}]`);
    },
  },
  selectors: [
    { selector: 'a', options: { hideLinkHrefIfSameAsText: true, linkBrackets: false } },
    { selector: 'img', format: 'altText' },
    { selector: 'p', options: { leadingLineBreaks: 1, trailingLineBreaks: 1 } },
    ...(['h1', 'h2', 'h3', 'h4', 'h5', 'h6'] as const).map((selector) => ({ selector, options: { uppercase: false, leadingLineBreaks: 1, trailingLineBreaks: 1 } })),
    { selector: 'table', format: 'block' },
    { selector: 'tr', format: 'block' },
    { selector: 'td', format: 'inline' },
    { selector: 'th', format: 'inline' },
  ],
};

export function htmlText(html: string): string {
  return convert(html, TEXT_OPTIONS).trim();
}

function visibilityStyles(): string {
  return `
  .ps-phone-only, .ps-phone-only-section { display: none; max-height: 0; overflow: hidden; mso-hide: all; }
  @media only screen and (max-width:${L.phoneBreak}px) {
    .ps-desktop-only, .ps-desktop-only-section { display: none !important; }
    td.ps-phone-only { display: table-cell !important; max-height: none !important; overflow: visible !important; }
    .ps-phone-only-section { display: block !important; max-height: none !important; overflow: visible !important; }
  }`;
}

function styles(mode: 'light' | 'dark' | undefined, device: 'desktop' | 'mobile' | undefined): string {
  const dark = `.ps-body, .ps-body > div { background-color: ${DARK.background} !important; }
    .ps-section, .ps-section > table { background-color: ${DARK.background} !important; }
    .ps-text div, .ps-text p, .ps-text h1, .ps-text h2, .ps-text h3, .ps-text a:not(.ps-button) { color: ${DARK.text} !important; }
    .ps-muted div { color: ${DARK.muted} !important; }`;
  return `:root { color-scheme: light dark; supported-color-schemes: light dark; }
  @media (prefers-color-scheme: dark) { ${dark} }
  [data-ogsc] .ps-text div { color: ${DARK.text} !important; }
  @media only screen and (max-width:${L.phoneBreak}px) {
    .ps-heading div { font-size: 22px !important; line-height: 1.3 !important; }
    .ps-text td, td.ps-text { padding-left: 16px !important; padding-right: 16px !important; }
  }
  ${mode === 'dark' ? dark : ''}
  ${device === 'mobile' ? `.ps-body { max-width: ${L.phoneWidth}px !important; margin: 0 auto !important; }` : ''}`;
}

const WRITTEN_SCHEME = /^[\t\n\r ]*[a-z][a-z0-9+.-]*:/i;

function linkTo(value: string, schemes: readonly string[]): string | null {
  const href = safeUrl(value, schemes);
  return href === null || /^[a-z][a-z0-9+.-]*:$/i.test(href) ? null : href;
}

function link(raw: unknown, written: unknown): string | null {
  const value = str(raw);
  if (value === '') return null;
  const merged = typeof written === 'string' ? written.includes('{{') && !WRITTEN_SCHEME.test(written) : false;
  return linkTo(value, merged ? WEB_SCHEMES : LINK_SCHEMES);
}

const SOCIAL = new Set(['facebook', 'twitter', 'x', 'google', 'pinterest', 'linkedin', 'tumblr', 'xing', 'github', 'instagram', 'web', 'snapchat', 'youtube', 'vimeo', 'medium', 'soundcloud', 'dribbble']);

interface Out {
  mjml: string[];
  text: string[];
}

interface Ctx {
  raw: Map<string, unknown>;
  tokens: Tokens;
  fill: (text: string) => string;
  value: (field: string, spot?: MergeSpot) => string | null | undefined;
  shows: Set<'desktop' | 'phone'>;
  inPhoneSection: boolean;
}

function showOf(c: Filled): 'desktop' | 'phone' | null {
  const show = str(c.props['show']);
  return show === 'desktop' || show === 'phone' ? show : null;
}

function classes(c: Filled, base: string, ctx: Ctx, section = false): string {
  const show = showOf(c);
  if (show) ctx.shows.add(show);
  return [base, show ? `ps-${show}-only${section ? '-section' : ''}` : ''].filter(Boolean).join(' ');
}

const classAttr = (names: string) => (names ? ` css-class="${names}"` : '');

function padAttr(c: Filled, side: number): string {
  const pad = c.props['padding'];
  return typeof pad === 'number' && Number.isFinite(pad) ? ` padding="${Math.min(200, Math.max(0, Math.round(pad)))}px ${side}px"` : '';
}

const BLOCK_OPEN = '<!--ps-phone-block-->';
const BLOCK_CLOSE = '<!--/ps-phone-block-->';
const SECTION_OPEN = '<!--ps-phone-section-->';
const SECTION_CLOSE = '<!--/ps-phone-section-->';
const NOT_OUTLOOK = '<!--[if !mso]><!-->';
const NOT_OUTLOOK_END = '<!--<![endif]-->';
const OUTLOOK_ONLY = /<!--\[if (?!!)[^\]]*\]>(?!<!-->)[\s\S]*?<!\[endif\]-->/g;
const hidden = (html: string) => (html.trim() === '' ? html : `${NOT_OUTLOOK}${html}${NOT_OUTLOOK_END}`);

function screened(c: Filled, mjml: string, ctx: Ctx): string {
  return showOf(c) === 'phone' || ctx.inPhoneSection ? `<mj-raw>${BLOCK_OPEN}</mj-raw>${mjml}<mj-raw>${BLOCK_CLOSE}</mj-raw>` : mjml;
}

const bareBlock = (html: string) => html.replace(OUTLOOK_ONLY, '').split(NOT_OUTLOOK).join('').split(NOT_OUTLOOK_END).join('');

function forPhones(html: string): string {
  if (!html.includes(BLOCK_OPEN) && !html.includes(SECTION_OPEN)) return html;
  const blocks = (part: string, wrap: boolean) =>
    part.replace(/<!--ps-phone-block-->([\s\S]*?)<!--\/ps-phone-block-->/g, (_whole, inner: string) => (wrap ? hidden(bareBlock(inner)) : bareBlock(inner)));
  const sections = html.replace(/<!--ps-phone-section-->([\s\S]*?)<!--\/ps-phone-section-->/g, (_whole, inner: string) => {
    const bare = blocks(inner, false).split(NOT_OUTLOOK).join('').split(NOT_OUTLOOK_END).join('');
    let out = '';
    let at = 0;
    for (const m of bare.matchAll(OUTLOOK_ONLY)) {
      out += hidden(bare.slice(at, m.index)) + m[0];
      at = m.index + m[0].length;
    }
    return out + hidden(bare.slice(at));
  });
  return blocks(sections, true);
}

const VALUE_OPEN = '\uE000';
const VALUE_CLOSE = '\uE001';
const FROM_FIELD = '\uE002';
const PLACEHOLDER_SIGNS = /[\uE000-\uE002]/g;

interface Protected {
  text: string;
  values: string[];
}

function protectFields(written: string, ctx: Ctx): Protected {
  const values: string[] = [];
  const source = written.replace(PLACEHOLDER_SIGNS, '');
  const text = replaceMergeFields(source, ({ field, fallback, index }) => {
    const found = ctx.value(field, mergeSpotAt(source, index));
    if (found !== null && found !== undefined && found.trim() !== '') {
      values.push(found.replace(PLACEHOLDER_SIGNS, ''));
      return `${VALUE_OPEN}${values.length - 1}${VALUE_CLOSE}`;
    }
    return `${FROM_FIELD}${(fallback ?? '').trim()}`;
  });
  return { text, values };
}

const unprotect = (text: string, p: Protected) => text.replace(/\uE000(\d+)\uE001/g, (_whole, i: string) => p.values[Number(i)] ?? '').replace(PLACEHOLDER_SIGNS, '');

function runHtml(run: MarkRun, p: Protected): string {
  let html = /^ +$/.test(run.text) ? '&nbsp;'.repeat(run.text.length) : esc(unprotect(run.text, p));
  if (run.bold) html = `<strong>${html}</strong>`;
  if (run.italic) html = `<em>${html}</em>`;
  if (run.href !== undefined) {
    const merged = /[\uE000\uE002]/.test(run.href) && !WRITTEN_SCHEME.test(run.href);
    const href = linkTo(markLink(unprotect(run.href, p)), merged ? WEB_SCHEMES : LINK_SCHEMES);
    if (href !== null) html = `<a href="${esc(href)}" style="color:inherit;text-decoration:underline">${html}</a>`;
  }
  return html;
}

function markedHtml(written: string, ctx: Ctx): string {
  const p = protectFields(written, ctx);
  return markParts(p.text)
    .map((part) => {
      if (part.kind === 'lines') return part.lines.map((line) => line.map((run) => runHtml(run, p)).join('')).join('<br>');
      const tag = part.kind === 'bullets' ? 'ul' : 'ol';
      return `<${tag} style="margin:0;padding-inline-start:24px">${part.items.map((item) => `<li>${item.map((run) => runHtml(run, p)).join('')}</li>`).join('')}</${tag}>`;
    })
    .join('');
}

function content(c: Filled, ctx: Ctx, out: Out): void {
  const drawn = out.mjml.length;
  const written = out.text.length;
  drawBlock(c, ctx, out);
  if (out.mjml.length === drawn) out.text.splice(written);
}

function drawBlock(c: Filled, ctx: Ctx, out: Out): void {
  const { raw, tokens } = ctx;
  const p = c.props;
  const push = (mjml: string) => out.mjml.push(screened(c, mjml, ctx));
  const align = (fallback: string) => (['left', 'center', 'right'].includes(str(p['align'])) ? str(p['align']) : fallback);
  const font = (value: unknown, token: string | null) => esc(str(value, token ?? FALLBACK.font));
  switch (c.type) {
    case 'heading': {
      const level = Math.min(3, Math.max(1, Math.round(num(p['level'], 1))));
      const size = L.heading.sizes[level - 1] ?? L.heading.sizes[0];
      const text = str(p['text']);
      out.text.push(text, '');
      push(
        `<mj-text css-class="${classes(c, 'ps-text ps-heading', ctx)}"${padAttr(c, L.padding.text[1])} align="${align('left')}" font-size="${size}px" line-height="${L.heading.lineHeight}" font-weight="bold" color="${colour(p['colour'], tokens['colour.text'] ?? FALLBACK.text)}" font-family="${font(p['font'], tokens['font.heading'])}"><h${level} style="margin:0;font-size:${size}px;font-weight:bold;line-height:${L.heading.lineHeight}">${lines(text)}</h${level}></mj-text>`,
      );
      return;
    }
    case 'text':
    case 'footer': {
      const text = str(p['text']);
      if (text === '' && c.type === 'footer') return;
      const written = raw.get(`${c.path}.text`);
      const marked = p['marks'] === true ? markedHtml(typeof written === 'string' ? written : text, ctx) : null;
      out.text.push(marked === null ? text : htmlText(marked), '');
      const footer = c.type === 'footer';
      push(
        `<mj-text css-class="${classes(c, `ps-text${footer ? ' ps-muted' : ''}`, ctx)}"${padAttr(c, L.padding.text[1])} align="${align(footer ? 'center' : 'left')}" font-size="${footer ? L.footer.size : L.text.size}px" line-height="${L.text.lineHeight}" color="${footer ? L.footer.colour : colour(p['colour'], tokens['colour.text'] ?? FALLBACK.text)}" font-family="${font(p['font'], tokens['font.body'])}">${marked ?? lines(text)}</mj-text>`,
      );
      return;
    }
    case 'button': {
      const text = str(p['text']);
      const href = link(p['href'], raw.get(`${c.path}.href`));
      out.text.push(href === null ? text : `${text}: ${href}`, '');
      const background = colour(p['background'], tokens['colour.primary'] ?? FALLBACK.primary);
      push(
        `<mj-button css-class="${classes(c, 'ps-button-cell', ctx)}"${padAttr(c, L.padding.button[1])}${href === null ? '' : ` href="${esc(href)}"`} align="${align('left')}" background-color="${background}" color="${colour(p['colour'], L.button.colour)}" font-size="${L.button.size}px" font-weight="bold" border-radius="${L.button.radius}px" inner-padding="${px(L.button.innerPadding)}" font-family="${font(undefined, tokens['font.body'])}">${esc(text)}</mj-button>`,
      );
      return;
    }
    case 'image': {
      const src = link(p['src'], undefined);
      const alt = str(p['alt']);
      const href = link(p['href'], raw.get(`${c.path}.href`));
      if (alt || href !== null) out.text.push([alt ? `[${alt}]` : '', href ?? ''].filter(Boolean).join(' '), '');
      if (src === null || !/^https?:/i.test(src)) return;
      const width = Math.min(WIDTH, Math.max(1, Math.round(num(p['width'], WIDTH))));
      push(`<mj-image${classAttr(classes(c, '', ctx))}${padAttr(c, L.padding.image[1])} src="${esc(src)}" alt="${esc(alt)}" width="${width}px"${href === null ? '' : ` href="${esc(href)}"`} />`);
      return;
    }
    case 'divider':
      out.text.push('---', '');
      push(`<mj-divider${classAttr(classes(c, '', ctx))}${padAttr(c, L.padding.divider[1])} border-width="${L.divider.width}px" border-color="${colour(p['colour'], tokens['colour.accent'] ?? FALLBACK.accent)}" />`);
      return;
    case 'spacer':
      push(`<mj-spacer${classAttr(classes(c, '', ctx))} height="${Math.min(L.spacer.most, Math.max(0, Math.round(num(p['height'], L.spacer.height))))}px" />`);
      return;
    case 'social': {
      const items = (Array.isArray(p['links']) ? p['links'] : []).flatMap((item) => {
        if (item === null || typeof item !== 'object') return [];
        const entry = item as Record<string, unknown>;
        const href = link(entry['url'] ?? entry['href'], undefined);
        if (href === null) return [];
        const network = str(entry['network']).toLowerCase();
        return [{ name: SOCIAL.has(network) ? network : 'web', href, label: str(entry['label'], network || 'Link') }];
      });
      if (items.length === 0) return;
      out.text.push(items.map((i) => `${i.label}: ${i.href}`).join('\n'), '');
      push(
        `<mj-social${classAttr(classes(c, '', ctx))}${padAttr(c, L.padding.text[1])} mode="horizontal" icon-size="24px" font-size="13px">${items.map((i) => `<mj-social-element name="${i.name}-noshare" href="${esc(i.href)}">${esc(i.label)}</mj-social-element>`).join('')}</mj-social>`,
      );
      return;
    }
    case 'logo': {
      const src = link(p['src'], undefined) ?? link(tokens['logo'], undefined);
      const alt = str(p['alt'], 'Logo');
      const href = link(p['href'], raw.get(`${c.path}.href`));
      out.text.push([`[${alt}]`, href ?? ''].filter(Boolean).join(' '), '');
      if (src === null || !/^https?:/i.test(src)) return;
      const width = Math.min(WIDTH, Math.max(1, Math.round(num(p['width'], L.logo.width))));
      push(`<mj-image${classAttr(classes(c, '', ctx))}${padAttr(c, L.padding.image[1])} src="${esc(src)}" alt="${esc(alt)}" width="${width}px" align="${align('center')}"${href === null ? '' : ` href="${esc(href)}"`} />`);
      return;
    }
    case 'video-link': {
      const href = link(p['href'], raw.get(`${c.path}.href`));
      const src = link(p['src'], undefined);
      const alt = str(p['alt'], 'Play the video');
      const label = str(p['label'], 'Play the video');
      out.text.push(href === null ? `[${alt}]` : `${label}: ${href}`, '');
      if (src !== null && /^https?:/i.test(src)) {
        const width = Math.min(WIDTH, Math.max(1, Math.round(num(p['width'], WIDTH))));
        push(`<mj-image${classAttr(classes(c, '', ctx))}${padAttr(c, L.padding.image[1])} src="${esc(src)}" alt="${esc(alt)}" width="${width}px"${href === null ? '' : ` href="${esc(href)}"`} />`);
      }
      if (href === null) return;
      push(
        `<mj-button css-class="${classes(c, 'ps-button-cell', ctx)}" href="${esc(href)}" align="center" background-color="${colour(p['background'], tokens['colour.primary'] ?? FALLBACK.primary)}" color="${L.button.colour}" font-size="${L.button.size}px" font-weight="bold" border-radius="${L.button.radius}px" inner-padding="${px(L.button.innerPadding)}" font-family="${font(undefined, tokens['font.body'])}">&#9654;&nbsp;${esc(label)}</mj-button>`,
      );
      return;
    }
    case 'products':
      for (const item of itemsOf(p['items'])) productParts(c, item, ctx, out);
      return;
    case 'review': {
      const words = str(p['text'], 'How did we do? Tell us in a review.');
      const button = str(p['button'], 'Leave a review');
      const href = link(p['href'], raw.get(`${c.path}.href`));
      const stars = p['stars'] !== false;
      out.text.push(words, href === null ? '' : `${button}: ${href}`, '');
      const textColour = colour(p['colour'], tokens['colour.text'] ?? FALLBACK.text);
      push(
        `<mj-text css-class="${classes(c, 'ps-text', ctx)}"${padAttr(c, L.padding.text[1])} align="${align('center')}" font-size="${L.text.size}px" line-height="${L.text.lineHeight}" color="${textColour}" font-family="${font(undefined, tokens['font.body'])}">${stars ? `<span style="font-size:${L.review.starSize}px;letter-spacing:4px;color:${L.review.star}">&#9733;&#9733;&#9733;&#9733;&#9733;</span><br>` : ''}${lines(words)}</mj-text>`,
      );
      if (href !== null) {
        push(
          `<mj-button css-class="${classes(c, 'ps-button-cell', ctx)}" href="${esc(href)}" align="${align('center')}" background-color="${colour(p['background'], tokens['colour.primary'] ?? FALLBACK.primary)}" color="${L.button.colour}" font-size="${L.button.size}px" font-weight="bold" border-radius="${L.button.radius}px" inner-padding="${px(L.button.innerPadding)}" font-family="${font(undefined, tokens['font.body'])}">${esc(button)}</mj-button>`,
        );
      }
      return;
    }
    case 'faq': {
      const items = itemsOf(p['items']).flatMap((item) => {
        const question = ctx.fill(str(item['question']));
        const answer = ctx.fill(str(item['answer']));
        return question === '' && answer === '' ? [] : [{ question, answer }];
      });
      if (items.length === 0) return;
      out.text.push(items.map((i) => `${i.question}\n${i.answer}`).join('\n\n'), '');
      push(
        `<mj-text css-class="${classes(c, 'ps-text', ctx)}"${padAttr(c, L.padding.text[1])} align="left" font-size="${L.text.size}px" line-height="${L.text.lineHeight}" color="${colour(p['colour'], tokens['colour.text'] ?? FALLBACK.text)}" font-family="${font(undefined, tokens['font.body'])}">${items
          .map((i, n) => `<p style="margin:${n === 0 ? 0 : L.faq.gap}px 0 0 0;font-size:${L.text.size}px"><strong>${lines(i.question)}</strong><br>${lines(i.answer)}</p>`)
          .join('')}</mj-text>`,
      );
      return;
    }
    case 'html': {
      const clean = cleanHtml(str(p['html']));
      const text = htmlText(clean);
      if (text) out.text.push(text, '');
      push(`<mj-text css-class="${classes(c, 'ps-text ps-html', ctx)}"${padAttr(c, L.padding.text[1])} font-size="${L.text.size}px" line-height="${L.text.lineHeight}" color="${tokens['colour.text'] ?? FALLBACK.text}" font-family="${font(undefined, tokens['font.body'])}">${clean}</mj-text>`);
      return;
    }
    default:
      for (const child of c.children) content(child, ctx, out);
  }
}

const LAYOUT = new Set(['section', 'columns', 'column']);

interface SectionLook {
  pad: number;
  screen: Filled | null;
}

const PLAIN: SectionLook = { pad: L.sectionPadding, screen: null };

function sectionMjml(inner: string, background: string, look: SectionLook, ctx: Ctx): string {
  const names = look.screen ? classes(look.screen, 'ps-section', ctx, true) : 'ps-section';
  const mjml = `<mj-section css-class="${names}" background-color="${background}" padding="${look.pad}px 0">${inner}</mj-section>`;
  return look.screen && showOf(look.screen) === 'phone' ? `<mj-raw>${SECTION_OPEN}</mj-raw>${mjml}<mj-raw>${SECTION_CLOSE}</mj-raw>` : mjml;
}

function ownWidth(column: Filled): number | null {
  const width = column.type === 'column' ? column.props['width'] : undefined;
  return typeof width === 'number' && Number.isFinite(width) && width >= 1 && width <= 100 ? Math.round(width) : null;
}

function columnWidths(columns: readonly Filled[]): string[] {
  const own = columns.map(ownWidth);
  const set = own.filter((w): w is number => w !== null);
  const unset = own.length - set.length;
  if (set.length === 0) return own.map(() => '');
  if (unset === 0) return own.map((w) => ` width="${w ?? 0}%"`);
  const left = 100 - set.reduce((sum, w) => sum + w, 0);
  if (left < unset) return own.map(() => '');
  const share = Math.floor(left / unset);
  let extra = left - share * unset;
  return own.map((w) => {
    if (w !== null) return ` width="${w}%"`;
    const mine = share + (extra > 0 ? 1 : 0);
    if (extra > 0) extra--;
    return ` width="${mine}%"`;
  });
}

function columnsSection(c: Filled, ctx: Ctx, background: string, look: SectionLook, out: Out): void {
  const columns = c.children.length > 0 ? c.children : [];
  const widths = columnWidths(columns);
  const inner: string[] = [];
  for (const [i, column] of columns.entries()) {
    const cell: Out = { mjml: [], text: out.text };
    if (column.type === 'column') for (const child of column.children) content(child, ctx, cell);
    else content(column, ctx, cell);
    inner.push(`<mj-column${widths[i] ?? ''}>${cell.mjml.join('')}</mj-column>`);
  }
  out.mjml.push(sectionMjml(inner.join(''), background, look, ctx));
}

function itemsOf(value: unknown): Record<string, unknown>[] {
  return (Array.isArray(value) ? value : []).filter((item): item is Record<string, unknown> => item !== null && typeof item === 'object' && !Array.isArray(item));
}

function productParts(c: Filled, item: Record<string, unknown>, ctx: Ctx, out: Out): void {
  const { tokens } = ctx;
  const p = c.props;
  const push = (mjml: string) => out.mjml.push(screened(c, mjml, ctx));
  const fontOf = esc(str(undefined, tokens['font.body'] ?? FALLBACK.font));
  const name = ctx.fill(str(item['name']));
  const words = ctx.fill(str(item['description']));
  const price = ctx.fill(str(item['price']));
  const written = item['href'];
  const href = link(typeof written === 'string' ? ctx.fill(written) : undefined, written);
  const src = link(item['src'], undefined);
  const button = str(p['button'], 'Buy now');
  out.text.push([name, words, price, href === null ? '' : `${button}: ${href}`].filter(Boolean).join('\n'), '');
  const textColour = colour(p['colour'], tokens['colour.text'] ?? FALLBACK.text);
  if (src !== null && /^https?:/i.test(src)) push(`<mj-image${classAttr(classes(c, '', ctx))} src="${esc(src)}" alt="${esc(name === '' ? 'Product' : name)}" width="${WIDTH}px"${href === null ? '' : ` href="${esc(href)}"`} />`);
  const parts = [
    name === '' ? '' : `<strong style="font-size:${L.product.name}px">${esc(name)}</strong>`,
    words === '' ? '' : lines(words),
    price === '' ? '' : `<span style="font-size:${L.product.price}px;font-weight:bold">${esc(price)}</span>`,
  ].filter(Boolean);
  if (parts.length > 0) {
    push(`<mj-text css-class="${classes(c, 'ps-text', ctx)}" align="${['left', 'center', 'right'].includes(str(p['align'])) ? str(p['align']) : 'center'}" font-size="${L.text.size}px" line-height="${L.text.lineHeight}" color="${textColour}" font-family="${fontOf}">${parts.join('<br>')}</mj-text>`);
  }
  if (href !== null) {
    push(
      `<mj-button css-class="${classes(c, 'ps-button-cell', ctx)}" href="${esc(href)}" align="center" background-color="${colour(p['background'], tokens['colour.primary'] ?? FALLBACK.primary)}" color="${L.button.colour}" font-size="${L.button.size}px" font-weight="bold" border-radius="${L.button.radius}px" inner-padding="${px(L.button.innerPadding)}" font-family="${fontOf}">${esc(button)}</mj-button>`,
    );
  }
}

function productsSection(c: Filled, ctx: Ctx, background: string, look: SectionLook, out: Out): void {
  const items = itemsOf(c.props['items']);
  if (items.length === 0) return;
  const perRow = Math.min(3, Math.max(1, Number(str(c.props['columns'], '2')) || 2));
  const own: SectionLook = { pad: look.pad, screen: showOf(c) ? c : look.screen };
  const outer = ctx.inPhoneSection;
  ctx.inPhoneSection = own.screen !== null && showOf(own.screen) === 'phone';
  for (let at = 0; at < items.length; at += perRow) {
    const row = items.slice(at, at + perRow);
    const columns = row.map((item) => {
      const cell: Out = { mjml: [], text: out.text };
      productParts({ ...c, props: { ...c.props, show: undefined } }, item, ctx, cell);
      return `<mj-column width="${Math.floor(100 / perRow)}%">${cell.mjml.join('')}</mj-column>`;
    });
    out.mjml.push(sectionMjml(columns.join(''), background, own, ctx));
  }
  ctx.inPhoneSection = outer;
}

function sections(components: readonly Filled[], ctx: Ctx, background: string, out: Out, look: SectionLook = PLAIN): void {
  const outer = ctx.inPhoneSection;
  ctx.inPhoneSection = look.screen !== null && showOf(look.screen) === 'phone';
  let run: Filled[] = [];
  const flush = () => {
    if (run.length === 0) return;
    const inner: Out = { mjml: [], text: out.text };
    for (const one of run) content(one, ctx, inner);
    out.mjml.push(sectionMjml(`<mj-column>${inner.mjml.join('')}</mj-column>`, background, look, ctx));
    run = [];
  };
  for (const c of components) {
    if (c.type === 'products') {
      flush();
      productsSection(c, ctx, background, look, out);
      continue;
    }
    if (!LAYOUT.has(c.type)) {
      run.push(c);
      continue;
    }
    flush();
    if (c.type === 'columns') columnsSection(c, ctx, background, look, out);
    else if (c.type === 'section') {
      const pad = c.props['padding'];
      const own: SectionLook = { pad: typeof pad === 'number' && Number.isFinite(pad) ? Math.min(200, Math.max(0, Math.round(pad))) : look.pad, screen: showOf(c) ? c : look.screen };
      sections(c.children, ctx, colour(c.props['background'], background), out, own);
    } else sections(c.children, ctx, background, out, look);
  }
  flush();
  ctx.inPhoneSection = outer;
}

function rawProps(document: Document, base: string): Map<string, unknown> {
  const map = new Map<string, unknown>();
  const walk = (components: Document['body'], path: string) =>
    components.forEach((c, i) => {
      const at = `${path}.${i}`;
      for (const [name, value] of Object.entries(c.props ?? {})) map.set(`${at}.${name}`, value);
      walk(c.children ?? [], `${at}.children`);
    });
  walk(document.body, `${base}.body`);
  return map;
}

export async function renderEmail(document: Document, options: EmailOptions): Promise<RenderedEmail> {
  const base = options.base ?? 'document';
  const warnings: Warning[] = [];
  const body = fillBody('email', document.body, options.tokens, options.fill, base, warnings);
  const background = options.tokens['colour.background'] ?? FALLBACK.background;
  const out: Out = { mjml: [], text: [] };
  const ctx: Ctx = { raw: rawProps(document, base), tokens: options.tokens, fill: (text) => fillMergeFields(text, (field, spot) => options.fill.value(field, spot)), value: (field, spot) => options.fill.value(field, spot), shows: new Set(), inPhoneSection: false };
  sections(body, ctx, background, out);
  const font = esc(options.tokens['font.body'] ?? FALLBACK.font);
  const preview = (options.preview ?? '').replace(/\s+/g, ' ').trim();
  const source =
    `<mjml><mj-head><mj-title>${esc(options.title ?? '')}</mj-title>` +
    (preview === '' ? '' : `<mj-preview>${esc(preview)}${PREHEADER_PAD}</mj-preview>`) +
    '<mj-raw><meta name="color-scheme" content="light dark"><meta name="supported-color-schemes" content="light dark"></mj-raw>' +
    `<mj-attributes><mj-all font-family="${font}" /><mj-text padding="${px(L.padding.text)}" /><mj-button padding="${px(L.padding.button)}" /><mj-image padding="${px(L.padding.image)}" /><mj-divider padding="${px(L.padding.divider)}" /></mj-attributes>` +
    `<mj-style>${styles(options.mode, options.device)}${ctx.shows.size > 0 ? visibilityStyles() : ''}</mj-style></mj-head>` +
    `<mj-body css-class="ps-body" background-color="${background}" width="${WIDTH}px">${out.mjml.join('')}</mj-body></mjml>`;
  const html = forPhones(await sharedSandbox().email(source, options.owner));
  const text = out.text
    .join('\n')
    .replace(/\n{3,}/g, '\n\n')
    .trim();
  return { html, text, warnings };
}

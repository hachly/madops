// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import * as z from 'zod';
import { escapeHtml } from './html.ts';
import { safeUrl } from './url.ts';

export const SystemEmailInput = z.object({
  action: z.object({ label: z.string().trim().min(1).max(80), url: z.url().max(4_000), quiet: z.boolean().optional() }).optional(),
  lang: z.string().regex(/^[a-z]{2,3}(-[A-Za-z0-9]{2,8})*$/).optional(),
  heading: z.string().trim().min(1).max(200).optional(),
  card: z.array(z.unknown()).max(8).optional(),
});

function fieldValue(block: { value: string; url?: string }): string {
  const url = block.url === undefined ? null : safeUrl(block.url);
  if (url === null) return escapeHtml(block.value);
  return `<a href="${escapeHtml(url)}" target="_blank" class="ml-ink" style="color:${INK};text-decoration:none">${escapeHtml(block.value)}</a>`;
}

export function systemEmailAllowed(context: { tenant: { principal: { kind: string } }; via?: readonly string[] | undefined; chosen?: true | undefined }): boolean {
  return context.tenant.principal.kind === 'system' || ((context.via ?? []).length > 0 && context.chosen !== true);
}

export interface EmailBrand {
  name: string;
  logoUrl?: string | null;
  colour?: string | null;
}

export interface EmailLink {
  label: string;
  url: string;
}

export type EmailBlock =
  | { kind: 'heading'; text: string }
  | { kind: 'text'; text: string }
  | { kind: 'html'; html: string; text: string }
  | { kind: 'button'; label: string; url: string }
  | { kind: 'rows'; rows: readonly (readonly [label: string, value: string])[] }
  | { kind: 'quote'; text: string; label?: string }
  | { kind: 'note'; text: string }
  | { kind: 'card'; place?: string; blocks: readonly EmailBlock[] }
  | { kind: 'choices'; items: readonly string[] }
  | { kind: 'figure'; label: string; value: string }
  | { kind: 'field'; label: string; value: string; url?: string }
  | { kind: 'person'; name: string; detail?: string }
  | { kind: 'code'; code: string }
  | { kind: 'ticket'; weekday: string; day: string; month: string; title: string; lines: readonly string[] }
  | { kind: 'image'; url: string; alt: string; href?: string }
  | { kind: 'link'; label: string; url: string }
  | { kind: 'links'; links: readonly EmailLink[] }
  | { kind: 'video'; poster: string; url: string; label: string };

const CARD_DETAILS = new Set(['text', 'note', 'rows', 'quote', 'choices', 'figure', 'field', 'person', 'code', 'ticket']);

export const isCardDetail = (block: EmailBlock): boolean => CARD_DETAILS.has(block.kind);

export interface EmailFooter {
  from?: readonly string[];
  links?: readonly { label: string; url: string }[];
}

export interface LayoutEmail {
  brand: EmailBrand;
  subject: string;
  preheader?: string;
  lang?: string;
  body: readonly EmailBlock[];
  text?: string;
  footer: EmailFooter;
}

export interface LaidOutEmail {
  subject: string;
  text: string;
  html: string;
}

const FONT = "-apple-system,BlinkMacSystemFont,'Segoe UI',Roboto,'Helvetica Neue',Arial,sans-serif";
const WIDTH = 560;
const INK = '#171717';
const SOFT = '#525252';
const MUTED = '#737373';
const RULE = '#ebebed';
const PAGE = '#f4f4f5';
const PANEL = '#ffffff';
const EDGE = '#e7e7ea';
const CARD = '#fafafa';
const DARK = { page: '#0f0f10', panel: '#19191b', edge: '#2a2a2d', card: '#212123', ink: '#ededed', soft: '#a1a1a6', muted: '#8b8b91', rule: '#2e2e31' } as const;
const DEFAULT_COLOUR = '#111827';
const COLOUR = /^#[0-9a-f]{6}$/i;

function luminance(hex: string): number {
  const channel = (i: number) => {
    const c = parseInt(hex.slice(i, i + 2), 16) / 255;
    return c <= 0.03928 ? c / 12.92 : ((c + 0.055) / 1.055) ** 2.4;
  };
  return 0.2126 * channel(1) + 0.7152 * channel(3) + 0.0722 * channel(5);
}

function contrast(a: string, b: string): number {
  const [hi, lo] = [luminance(a), luminance(b)].sort((x, y) => y - x) as [number, number];
  return (hi + 0.05) / (lo + 0.05);
}

function lighter(hex: string): string {
  const channel = (i: number) => {
    const c = parseInt(hex.slice(i, i + 2), 16);
    return Math.round(c + (255 - c) * 0.45)
      .toString(16)
      .padStart(2, '0');
  };
  return `#${channel(1)}${channel(3)}${channel(5)}`;
}

function coloursOf(given: string | null | undefined) {
  const button = given && COLOUR.test(given) ? given.toLowerCase() : DEFAULT_COLOUR;
  const label = contrast(button, '#ffffff') >= contrast(button, INK) ? '#ffffff' : INK;
  const link = contrast(button, PANEL) >= 4.5 ? button : INK;
  const darkLink = link === INK ? DARK.ink : contrast(button, DARK.panel) >= 4.5 ? button : lighter(button);
  const fadesInDark = contrast(button, DARK.panel) < 2;
  return { button, label, link, darkLink, fadesInDark };
}

type Colours = ReturnType<typeof coloursOf>;

const paragraphsOf = (text: string): string[] =>
  text
    .replace(/\r\n?/g, '\n')
    .split(/\n[ \t]*\n/)
    .map((p) => p.trim())
    .filter((p) => p !== '');

const lines = (text: string) => escapeHtml(text).replace(/\n/g, '<br>');

const initialsOf = (name: string) =>
  name
    .split(/\s+/)
    .map((w) => [...w][0] ?? '')
    .filter((c) => /\p{L}/u.test(c))
    .slice(0, 2)
    .join('')
    .toUpperCase();

function rowsHtml(rows: readonly (readonly [string, string])[], firstRule: boolean): string {
  const inner = rows
    .map(([label, value], i) => {
      const rule = i > 0 || firstRule ? `border-top:1px solid ${RULE};` : '';
      return `<tr><td class="ml-muted ml-rule" valign="top" style="${rule}padding:10px 12px 10px 0;font-family:${FONT};font-size:13px;line-height:20px;color:${MUTED}">${lines(label)}</td><td class="ml-ink ml-rule" valign="top" align="right" style="${rule}padding:10px 0;font-family:${FONT};font-size:14px;line-height:20px;color:${INK};text-align:right">${lines(value)}</td></tr>`;
    })
    .join('');
  return `<table role="presentation" width="100%" cellpadding="0" cellspacing="0" border="0">${inner}</table>`;
}

function cardHtml(place: string | undefined, blocks: readonly EmailBlock[], c: Colours): string {
  const shownPlace = place?.trim() === '' ? undefined : place?.trim();
  let inner = '';
  if (shownPlace !== undefined) {
    inner += `<table role="presentation" cellpadding="0" cellspacing="0" border="0"><tr><td valign="middle" style="width:8px;font-size:0;line-height:0"><div style="width:8px;height:8px;border-radius:4px;background-color:${c.button}"></div></td><td class="ml-muted" style="padding:0 0 0 8px;font-family:${FONT};font-size:12px;line-height:16px;color:${MUTED}">${escapeHtml(shownPlace)}</td></tr></table>`;
  }
  let first = true;
  for (const block of blocks) {
    if (block.kind === 'card') continue;
    const html = block.kind === 'rows' ? rowsHtml(block.rows, !first) : blockHtml(block, c, true);
    if (html === '') continue;
    const top = first ? (shownPlace === undefined ? 0 : 16) : block.kind === 'rows' ? 8 : 12;
    inner += `<div style="padding:${top}px 0 0">${html}</div>`;
    first = false;
  }
  if (inner === '') return '';
  return `<table role="presentation" width="100%" cellpadding="0" cellspacing="0" border="0"><tr><td class="ml-card ml-rule" bgcolor="${CARD}" style="background-color:${CARD};border:1px solid ${RULE};border-radius:12px;padding:20px">${inner}</td></tr></table>`;
}

function blockHtml(block: EmailBlock, c: Colours, inside = false): string {
  const [tone, colour, size] = inside ? ['ml-ink', INK, 'font-size:16px;line-height:24px;font-weight:500'] : ['ml-soft', SOFT, 'font-size:15px;line-height:24px'];
  switch (block.kind) {
    case 'heading':
      return `<h1 class="ml-ink ml-h1" style="margin:0;font-family:${FONT};font-size:24px;line-height:32px;font-weight:600;letter-spacing:-0.2px;color:${INK}">${escapeHtml(block.text)}</h1>`;
    case 'text':
      return paragraphsOf(block.text)
        .map((p, i) => `<p class="${tone}" style="margin:${i === 0 ? '0' : '16px'} 0 0;font-family:${FONT};${size};color:${colour};overflow-wrap:anywhere;word-break:break-word">${lines(p)}</p>`)
        .join('\n');
    case 'html':
      if (block.html.trim() === '') return '';
      return `<div class="${tone}" style="margin:0;font-family:${FONT};font-size:15px;line-height:24px;color:${colour};overflow-wrap:anywhere;word-break:break-word">${block.html}</div>`;
    case 'button': {
      const url = safeUrl(block.url);
      if (url === null) return '';
      return `<table role="presentation" class="ml-button-table" cellpadding="0" cellspacing="0" border="0"><tr><td class="ml-button${c.fadesInDark ? ' ml-button-fades' : ''}" bgcolor="${c.button}" style="border-radius:8px;background-color:${c.button};mso-padding-alt:12px 20px"><a href="${escapeHtml(url)}" target="_blank" class="ml-button-label" style="display:inline-block;padding:12px 20px;font-family:${FONT};font-size:15px;line-height:20px;font-weight:600;color:${c.label};text-decoration:none;border-radius:8px">${escapeHtml(block.label)}</a></td></tr></table>`;
    }
    case 'rows':
      return inside ? rowsHtml(block.rows, false) : cardHtml(undefined, [block], c);
    case 'quote':
      return `${block.label === undefined ? '' : `<div class="ml-muted" style="margin:0 0 6px;font-family:${FONT};font-size:13px;line-height:20px;color:${MUTED}">${escapeHtml(block.label)}</div>`}<div class="ml-ink ml-rule" style="margin:0;padding:2px 0 2px 14px;border-left:3px solid ${RULE};font-family:${FONT};font-size:15px;line-height:24px;color:${INK}">${lines(block.text.trim())}</div>`;
    case 'note':
      return `<div class="ml-muted" style="margin:0;font-family:${FONT};font-size:13px;line-height:20px;color:${MUTED}">${lines(block.text)}</div>`;
    case 'card':
      return cardHtml(block.place, block.blocks, c);
    case 'choices':
      return `<table role="presentation" width="100%" cellpadding="0" cellspacing="0" border="0">${block.items
        .map((item, i) => {
          const rule = i > 0 ? `border-top:1px solid ${RULE};` : '';
          return `<tr><td class="ml-rule" width="16" valign="top" style="${rule}width:16px;padding:14px 0 0"><div class="ml-choice" style="width:12px;height:12px;border:1.5px solid #b4b4ba;border-radius:8px"></div></td><td class="ml-ink ml-rule" style="${rule}padding:12px 0 12px 10px;font-family:${FONT};font-size:14px;line-height:20px;color:${INK}">${lines(item)}</td></tr>`;
        })
        .join('')}</table>`;
    case 'figure':
      return `<div class="ml-muted" style="font-family:${FONT};font-size:13px;line-height:20px;color:${MUTED}">${escapeHtml(block.label)}</div><div class="ml-ink" style="margin:4px 0 0;font-family:${FONT};font-size:32px;line-height:40px;font-weight:600;font-variant-numeric:tabular-nums;color:${INK}">${escapeHtml(block.value)}</div>`;
    case 'field':
      return `<div class="ml-muted" style="font-family:${FONT};font-size:13px;line-height:20px;color:${MUTED}">${escapeHtml(block.label)}</div><div class="ml-ink" style="margin:2px 0 0;font-family:${FONT};font-size:17px;line-height:24px;font-weight:500;color:${INK};overflow-wrap:anywhere;word-break:break-word">${fieldValue(block)}</div>`;
    case 'person': {
      const initials = initialsOf(block.name);
      const avatar =
        initials === ''
          ? ''
          : `<td class="ml-avatar" width="40" height="40" align="center" valign="middle" style="width:40px;height:40px;border-radius:20px;background-color:#e6eaf2;color:#3d4a60;font-family:${FONT};font-size:14px;line-height:40px;font-weight:600;text-align:center">${escapeHtml(initials)}</td>`;
      const detail =
        block.detail === undefined || block.detail === ''
          ? ''
          : `<div class="ml-muted" style="font-family:${FONT};font-size:13px;line-height:20px;color:${MUTED};overflow-wrap:anywhere">${escapeHtml(block.detail)}</div>`;
      return `<table role="presentation" cellpadding="0" cellspacing="0" border="0"><tr>${avatar}<td valign="middle" style="padding:${avatar === '' ? '0' : '0 0 0 12px'}"><div class="ml-ink" style="font-family:${FONT};font-size:15px;line-height:20px;font-weight:600;color:${INK}">${escapeHtml(block.name)}</div>${detail}</td></tr></table>`;
    }
    case 'code':
      return `<div class="ml-ink" style="font-family:${FONT};font-size:32px;line-height:40px;font-weight:600;letter-spacing:8px;font-variant-numeric:tabular-nums;color:${INK}">${escapeHtml(block.code)}</div>`;
    case 'ticket': {
      const details = block.lines
        .filter((l) => l !== '')
        .map((l) => `<div class="ml-soft" style="font-family:${FONT};font-size:14px;line-height:22px;color:${SOFT}">${escapeHtml(l)}</div>`)
        .join('');
      return `<table role="presentation" width="100%" cellpadding="0" cellspacing="0" border="0"><tr><td class="ml-tile ml-rule" align="center" valign="top" bgcolor="${PANEL}" style="width:64px;min-width:64px;background-color:${PANEL};border:1px solid ${RULE};border-radius:10px;padding:8px 8px;text-align:center;white-space:nowrap"><div class="ml-muted" style="font-family:${FONT};font-size:12px;line-height:16px;color:${MUTED}">${escapeHtml(block.weekday)}</div><div class="ml-accent" style="font-family:${FONT};font-size:28px;line-height:34px;font-weight:600;font-variant-numeric:tabular-nums;color:${c.link}">${escapeHtml(block.day)}</div><div class="ml-muted" style="font-family:${FONT};font-size:12px;line-height:16px;color:${MUTED}">${escapeHtml(block.month)}</div></td><td valign="top" style="padding:2px 0 0 16px">${block.title.trim() === '' ? '' : `<div class="ml-ink" style="font-family:${FONT};font-size:16px;line-height:24px;font-weight:600;color:${INK}">${escapeHtml(block.title)}</div>`}${details}</td></tr></table>`;
    }
    case 'image': {
      const src = safeUrl(block.url, ['https']);
      if (src === null) return '';
      const image = `<img src="${escapeHtml(src)}" alt="${escapeHtml(block.alt)}" width="${WIDTH}" class="ml-rule" style="display:block;width:100%;max-width:${WIDTH}px;height:auto;border:1px solid ${RULE};border-radius:12px;outline:none;text-decoration:none">`;
      const link = block.href === undefined ? null : safeUrl(block.href);
      return link === null ? image : `<a href="${escapeHtml(link)}" target="_blank" style="display:block;text-decoration:none">${image}</a>`;
    }
    case 'link': {
      const url = safeUrl(block.url);
      if (url === null) return '';
      return `<div style="margin:0;font-family:${FONT};font-size:14px;line-height:20px"><a href="${escapeHtml(url)}" target="_blank" class="ml-accent" style="color:${c.link};font-weight:600;text-decoration:none">${escapeHtml(block.label)}</a></div>`;
    }
    case 'links': {
      const shown = block.links.flatMap((l) => {
        const url = safeUrl(l.url, ['http', 'https', 'mailto']);
        return url === null ? [] : [`<a href="${escapeHtml(url)}" target="_blank" class="ml-soft" style="color:${SOFT};text-decoration:underline">${escapeHtml(l.label)}</a>`];
      });
      if (shown.length === 0) return '';
      return `<div class="ml-soft" style="margin:0;font-family:${FONT};font-size:13px;line-height:20px;color:${SOFT}">${shown.join(' &nbsp;&middot;&nbsp; ')}</div>`;
    }
    case 'video': {
      const url = safeUrl(block.url);
      if (url === null) return '';
      const href = escapeHtml(url);
      const src = safeUrl(block.poster, ['https']);
      const image =
        src === null
          ? ''
          : `<tr><td style="padding:0;font-size:0;line-height:0"><a href="${href}" target="_blank" style="display:block;text-decoration:none"><img src="${escapeHtml(src)}" alt="${escapeHtml(block.label)}" width="${WIDTH}" style="display:block;width:100%;max-width:${WIDTH}px;height:auto;border:0;border-radius:11px 11px 0 0;outline:none;text-decoration:none"></a></td></tr>`;
      const rounded = image === '' ? 'border-radius:11px' : 'border-radius:0 0 11px 11px';
      const bar = `<tr><td class="ml-card" bgcolor="${CARD}" style="background-color:${CARD};${rounded};padding:14px 16px"><a href="${href}" target="_blank" style="display:block;text-decoration:none"><table role="presentation" cellpadding="0" cellspacing="0" border="0"><tr><td class="${c.fadesInDark ? 'ml-play-fades' : ''}" width="32" height="32" align="center" valign="middle" bgcolor="${c.button}" style="width:32px;height:32px;border-radius:16px;background-color:${c.button};font-size:0;line-height:0"><div class="ml-play-mark" style="display:inline-block;width:0;height:0;margin-left:3px;border-top:6px solid transparent;border-bottom:6px solid transparent;border-left:10px solid ${c.label}"></div></td><td class="ml-ink" valign="middle" style="padding:0 0 0 12px;font-family:${FONT};font-size:15px;line-height:20px;font-weight:600;color:${INK}">${escapeHtml(block.label)}</td></tr></table></a></td></tr>`;
      return `<table role="presentation" width="100%" cellpadding="0" cellspacing="0" border="0" class="ml-rule" style="border:1px solid ${RULE};border-radius:12px;border-collapse:separate">${image}${bar}</table>`;
    }
  }
}

function blockText(block: EmailBlock): string {
  switch (block.kind) {
    case 'heading':
    case 'note':
      return block.text.trim();
    case 'code':
      return block.code.trim();
    case 'text':
      return paragraphsOf(block.text).join('\n\n');
    case 'html':
      return block.text.trim();
    case 'button':
    case 'link':
      return safeUrl(block.url) === null ? '' : `${block.label}: ${block.url}`;
    case 'rows':
      return block.rows.map(([label, value]) => `${label}: ${value}`).join('\n');
    case 'quote':
      return `${block.label === undefined ? '' : `${block.label}:\n`}${block.text
        .trim()
        .split(/\r?\n/)
        .map((l) => `> ${l}`)
        .join('\n')}`;
    case 'card':
      return [block.place ?? '', ...block.blocks.map(blockText)].filter((t) => t !== '').join('\n');
    case 'choices':
      return block.items.map((i) => `- ${i}`).join('\n');
    case 'figure':
      return `${block.label}: ${block.value}`;
    case 'field':
      return `${block.label}: ${block.url !== undefined && safeUrl(block.url) !== null ? block.url : block.value}`;
    case 'person':
      return [block.name, block.detail ?? ''].filter((t) => t !== '').join('\n');
    case 'ticket':
      return [block.title, `${block.weekday} ${block.day} ${block.month}`, ...block.lines].filter((t) => t.trim() !== '').join('\n');
    case 'image':
      return '';
    case 'links':
      return block.links
        .filter((l) => safeUrl(l.url, ['http', 'https', 'mailto']) !== null)
        .map((l) => `${l.label}: ${l.url}`)
        .join('\n');
    case 'video':
      return safeUrl(block.url) === null ? '' : `${block.label}: ${block.url}`;
  }
}

function gap(prev: EmailBlock | undefined, next: EmailBlock): number {
  if (prev === undefined) return 32;
  if (prev.kind === 'heading' && (next.kind === 'text' || next.kind === 'html')) return 8;
  if (next.kind === 'note') return 16;
  const words = (b: EmailBlock) => b.kind === 'text' || b.kind === 'html' || b.kind === 'quote';
  if (words(prev) && words(next)) return 16;
  if (next.kind === 'link') return 20;
  return 24;
}

function headerHtml(brand: EmailBrand): string {
  const logo = brand.logoUrl ? safeUrl(brand.logoUrl, ['https']) : null;
  const name = `<span class="ml-ink" style="font-family:${FONT};font-size:17px;line-height:24px;font-weight:600;color:${INK}">${escapeHtml(brand.name)}</span>`;
  if (logo !== null) {
    return `<table role="presentation" cellpadding="0" cellspacing="0" border="0"><tr><td class="ml-logo" style="border-radius:8px"><img src="${escapeHtml(logo)}" alt="" height="28" style="display:block;height:28px;width:auto;max-width:200px;border:0;outline:none;text-decoration:none"></td><td style="padding:0 0 0 10px;vertical-align:middle">${name}</td></tr></table>`;
  }
  return `<div>${name}</div>`;
}

function footerHtml(footer: EmailFooter): string {
  const from = footer.from ?? [];
  const parts = from.length === 0 ? [] : [`<div style="margin:0 0 6px">${from.map(lines).join('<br>')}</div>`];
  const links = linksOf(footer);
  if (links.length > 0) {
    parts.push(
      `<div style="margin:0">${links.map((l) => `<a href="${escapeHtml(l.url)}" target="_blank" class="ml-muted" style="color:${MUTED};text-decoration:underline">${escapeHtml(l.label)}</a>`).join(' &nbsp;&middot;&nbsp; ')}</div>`,
    );
  }
  return parts.join('');
}

const linksOf = (footer: EmailFooter) =>
  (footer.links ?? []).flatMap((l) => {
    const url = safeUrl(l.url, ['http', 'https', 'mailto']);
    return url === null ? [] : [{ label: l.label, url }];
  });

function footerText(footer: EmailFooter): string {
  const from = footer.from ?? [];
  return [...from, ...linksOf(footer).map((l) => `${l.label}: ${l.url}`)].filter((l) => l !== '').join('\n');
}

function preheaderHtml(preheader: string): string {
  const pad = '&#847;&zwnj;&nbsp;'.repeat(60);
  return `<div style="display:none;font-size:1px;line-height:1px;max-height:0;max-width:0;opacity:0;overflow:hidden;mso-hide:all;color:${PAGE}">${escapeHtml(preheader)}${pad}</div>`;
}

const STYLE = (c: Colours) => `<style>
:root{color-scheme:light dark;supported-color-schemes:light dark}
body{margin:0;padding:0;width:100%;-webkit-text-size-adjust:100%;-ms-text-size-adjust:100%}
table,td{border-collapse:separate;mso-table-lspace:0pt;mso-table-rspace:0pt}
img{border:0;outline:none;text-decoration:none;-ms-interpolation-mode:bicubic}
a{color:${c.link}}
@media only screen and (max-width:600px){
.ml-outer{padding:12px 8px 24px !important}
.ml-panel{padding:28px 20px !important}
.ml-foot{padding:20px 20px 0 !important}
.ml-h1{font-size:22px !important;line-height:30px !important}
.ml-button-table{width:100% !important}
.ml-button,.ml-button-label{display:block !important;text-align:center !important}
}
@media (prefers-color-scheme:dark){
.ml-page{background-color:${DARK.page} !important}
.ml-panel{background-color:${DARK.panel} !important;border-color:${DARK.edge} !important}
.ml-card{background-color:${DARK.card} !important}
.ml-tile{background-color:${DARK.panel} !important}
.ml-ink,.ml-ink p,.ml-ink h1,.ml-ink td,.ml-ink div{color:${DARK.ink} !important}
.ml-soft,.ml-soft a{color:${DARK.soft} !important}
.ml-muted,.ml-muted a,td.ml-muted{color:${DARK.muted} !important}
.ml-rule{border-color:${DARK.rule} !important}
.ml-accent{color:${c.darkLink} !important}
.ml-avatar{background-color:#2c313c !important;color:#c9d6ee !important}
.ml-choice{border-color:#5a5a60 !important}
.ml-logo{background-color:#ffffff !important;padding:6px 10px !important}
.ml-button-fades{background-color:${DARK.ink} !important}
.ml-button-fades a{color:${DARK.page} !important}
.ml-play-fades{background-color:${DARK.ink} !important}
.ml-play-fades .ml-play-mark{border-left-color:${DARK.page} !important}
}
[data-ogsc] .ml-page{background-color:${DARK.page} !important}
[data-ogsc] .ml-panel{background-color:${DARK.panel} !important}
[data-ogsc] .ml-card{background-color:${DARK.card} !important}
[data-ogsc] .ml-ink,[data-ogsc] .ml-ink p,[data-ogsc] .ml-ink h1,[data-ogsc] .ml-ink td{color:${DARK.ink} !important}
[data-ogsc] .ml-soft{color:${DARK.soft} !important}
[data-ogsc] .ml-muted,[data-ogsc] .ml-muted a{color:${DARK.muted} !important}
[data-ogsc] .ml-logo{background-color:#ffffff !important;padding:6px 10px !important}
</style>
<!--[if mso]><style>body,table,td,div,p,a,h1{font-family:'Segoe UI',Arial,sans-serif !important}</style><![endif]-->`;

export const EMAIL_ACTION_MARK = '<!--email-action-->';
export const EMAIL_ACTION_END = '<!--/email-action-->';

export function emailActionHtml(label: string, url: string): string {
  const href = safeUrl(url);
  return `${EMAIL_ACTION_MARK}${href === null ? '' : `<p><a href="${escapeHtml(href)}">${escapeHtml(label)}</a></p>`}${EMAIL_ACTION_END}`;
}

export function emailBlocksHtml(blocks: readonly EmailBlock[]): string {
  const c = coloursOf(null);
  const out: string[] = [];
  let prev: EmailBlock | undefined;
  for (const block of blocks) {
    const html = blockHtml(block, c);
    if (html === '') continue;
    out.push(`<div style="padding:${prev === undefined ? 0 : gap(prev, block)}px 0 0">${html}</div>`);
    prev = block;
  }
  return out.join('\n');
}

export function emailBlocksText(blocks: readonly EmailBlock[]): string {
  return blocks.map(blockText).filter((t) => t !== '').join('\n\n');
}

export function layoutEmail(email: LayoutEmail): LaidOutEmail {
  const c = coloursOf(email.brand.colour);
  const lang = /^[A-Za-z]{2,3}(-[A-Za-z0-9]{2,8})*$/.test(email.lang ?? '') ? (email.lang as string) : 'en';
  const subject = email.subject.replace(/[\r\n]+/g, ' ').trim();
  let body = '';
  let prev: EmailBlock | undefined;
  for (const block of email.body) {
    const html = blockHtml(block, c);
    if (html === '') continue;
    body += `<tr><td style="padding:${gap(prev, block)}px 0 0">${html}</td></tr>\n`;
    prev = block;
  }
  const firstWords =
    email.body
      .filter((b) => b.kind === 'text' || b.kind === 'html' || b.kind === 'note')
      .flatMap((b) => paragraphsOf(blockText(b)))
      .map((p) => p.split(/\s+/).filter((word) => !word.includes('://')).join(' '))
      .find((t) => t.trim() !== '') ?? '';
  const preheader = (email.preheader ?? firstWords).replace(/\s+/g, ' ').trim().slice(0, 140);
  const footerShown = footerHtml(email.footer);
  const html = `<!doctype html>
<html lang="${escapeHtml(lang)}" dir="ltr" xmlns:o="urn:schemas-microsoft-com:office:office">
<head>
<meta charset="utf-8">
<meta name="viewport" content="width=device-width,initial-scale=1">
<meta http-equiv="X-UA-Compatible" content="IE=edge">
<meta name="x-apple-disable-message-reformatting">
<meta name="format-detection" content="telephone=no,date=no,address=no,email=no">
<meta name="color-scheme" content="light dark">
<meta name="supported-color-schemes" content="light dark">
<title>${escapeHtml(subject)}</title>
<!--[if mso]><noscript><xml><o:OfficeDocumentSettings><o:PixelsPerInch>96</o:PixelsPerInch></o:OfficeDocumentSettings></xml></noscript><![endif]-->
${STYLE(c)}
</head>
<body class="ml-page" style="margin:0;padding:0;background-color:${PAGE}">
${preheader === '' ? '' : preheaderHtml(preheader)}
<table role="presentation" width="100%" cellpadding="0" cellspacing="0" border="0" class="ml-page" bgcolor="${PAGE}" style="background-color:${PAGE}">
<tr><td align="center" class="ml-outer" style="padding:40px 16px 48px">
<!--[if mso]><table role="presentation" width="${WIDTH}" align="center" cellpadding="0" cellspacing="0" border="0"><tr><td><![endif]-->
<table role="presentation" width="100%" cellpadding="0" cellspacing="0" border="0" style="max-width:${WIDTH}px;margin:0 auto">
<tr><td class="ml-panel" bgcolor="${PANEL}" style="background-color:${PANEL};border:1px solid ${EDGE};border-radius:16px;padding:40px;text-align:left">
${headerHtml(email.brand)}
<table role="presentation" width="100%" cellpadding="0" cellspacing="0" border="0">
${body}
</table>
</td></tr>
${footerShown === '' ? '' : `<tr><td class="ml-muted ml-foot" style="padding:20px 40px 0;font-family:${FONT};font-size:12px;line-height:18px;color:${MUTED};text-align:left">${footerShown}</td></tr>\n`}</table>
<!--[if mso]></td></tr></table><![endif]-->
</td></tr>
</table>
</body>
</html>`;
  const words = email.text === undefined ? email.body.map(blockText).filter((t) => t !== '').join('\n\n') : email.text.trim();
  const footer = footerText(email.footer);
  const text = [words, footer === '' ? '' : `--\n${footer}`].filter((t) => t !== '').join('\n\n');
  return { subject, text, html };
}

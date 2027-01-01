// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { designOf, showsOnPage, withName, type ChatDesign, type ChatType, type OfferedChannel } from '../src/chat-design.ts';
import { cameFrom, keyInfo, say, spokenAs, store, stored, visitorCaller, type Answer } from './api.ts';

type Field = 'name' | 'email' | 'phone';
interface Face {
  color: string | null;
  greeting: string | null;
  preChat: Field[];
  aiNotice: string | null;
  aiAnswering: boolean;
  away: boolean;
  attachments: boolean;
  voiceNotes: boolean;
  rating: boolean;
  visitorName: string | null;
  consent: { wording: string; channel: 'sms' | 'email'; required: boolean; ticked: boolean } | null;
}
interface Facts {
  type: ChatType;
  links: { whatsapp: string | null; facebook: string | null; instagram: string | null };
  brand: string;
  business: string;
}
interface ChatFile {
  id: string;
  name: string;
  contentType: string;
  sizeBytes: number;
}
interface Message {
  body: string;
  from: 'visitor' | 'staff' | 'ai' | 'system';
  name?: string | null;
  at: string;
  buttons: { text: string; value: string }[];
  files: ChatFile[];
}
interface Chat {
  messages: Message[];
  typing: boolean;
  aiNotice: boolean;
  rated: 'up' | 'down' | null;
  ended: boolean;
  replyBy?: 'sms' | 'email' | null | undefined;
  aiAnswering?: boolean;
  away?: boolean;
}
interface Outgoing {
  fileName: string;
  contentType: string;
  contentBase64: string;
}

type Way = 'chat' | 'text' | 'email';

interface Talk {
  write(body: string, files: Outgoing[], way: Way | null): Promise<{ at: string } | { error: string }>;
  details(given: Partial<Record<Field, string>>, consent: boolean, website: string): Promise<string | null>;
  read(): Promise<Chat | null>;
  file(id: string): Promise<Blob | null>;
  rate(rating: 'up' | 'down'): Promise<string | null>;
  restart(): Promise<void>;
}

const MAX_FILES = 5;
const MAX_FILE_BYTES = 10 * 1024 * 1024;
const FILE_TYPES = 'image/jpeg,image/png,image/gif,image/webp,image/heic,application/pdf';
const VOICE_MS = 120_000;

function base64Of(file: Blob): Promise<string> {
  return new Promise((resolve, reject) => {
    const reader = new FileReader();
    reader.onload = () => resolve(typeof reader.result === 'string' ? reader.result.replace(/^data:[^,]*,/, '') : '');
    reader.onerror = () => reject(new Error('unreadable'));
    reader.readAsDataURL(file);
  });
}

const DEFAULT_COLOR = '#155eef';
const OPEN_POLL_MS = 3_000;
const SHUT_POLL_MS = 20_000;
const HIDDEN_POLL_MS = 60_000;
const INTERACTION_MS = 8_000;
const PREVIEW = 'mados-chat-preview';
const FORM_INTROS: ReadonlyMap<string, string> = new Map([
  ['Tell us how to reach you, then write your message.', 'Write your question, then tell us how to reach you.'],
  ['Please leave your details so we can reach you.', 'Write your question and leave your details so we can reach you.'],
]);
const OLD_SUCCESS = "Thanks! We'll reply by text or email soon.";

const inWords = (design: ChatDesign): ChatDesign => Object.fromEntries(Object.entries(design).map(([name, value]) => [name, typeof value === 'string' && name !== 'successMessage' ? say(value) : value])) as unknown as ChatDesign;

const LAUNCHER_PX = { small: 48, medium: 58, large: 64 } as const;
const PANEL_PX = { compact: [320, 520], standard: [340, 625], large: [400, 700] } as const;
const CORNER_PX = { square: 4, soft: 8, round: 12 } as const;
const FONTS = {
  system: 'system-ui, -apple-system, "Segoe UI", Roboto, sans-serif',
  page: 'inherit',
  serif: 'Georgia, Cambria, "Times New Roman", serif',
  rounded: 'ui-rounded, "SF Pro Rounded", Nunito, "Varela Round", system-ui, sans-serif',
  mono: 'ui-monospace, "SF Mono", Menlo, Consolas, monospace',
} as const;
const LIGHT = '--bg:#ffffff;--fg:#111828;--text:#344054;--muted:#667085;--soft:#f2f4f7;--log:#ffffff;--line:#eaecf0;--field:#d0d5dd;--card:#ffffff;--danger:#b42318;';
const DARK = '--bg:#1f2937;--fg:#f9fafb;--text:#e5e7eb;--muted:#9ca3af;--soft:#374151;--log:#1f2937;--line:#374151;--field:#4b5563;--card:#111827;--danger:#fca5a5;';

function inkOn(hex: string): string {
  const n = Number.parseInt(hex.slice(1), 16);
  const [r, g, b] = [(n >> 16) & 255, (n >> 8) & 255, n & 255].map((c) => {
    const v = c / 255;
    return v <= 0.03928 ? v / 12.92 : ((v + 0.055) / 1.055) ** 2.4;
  }) as [number, number, number];
  return 0.2126 * r + 0.7152 * g + 0.0722 * b > 0.4 ? '#111827' : '#ffffff';
}

function deeper(hex: string, share: number): string {
  const n = Number.parseInt(hex.slice(1), 16);
  const part = (shift: number) => Math.round(((n >> shift) & 255) * (1 - share));
  return `#${[part(16), part(8), part(0)].map((c) => c.toString(16).padStart(2, '0')).join('')}`;
}

function el<K extends keyof HTMLElementTagNameMap>(tag: K, attrs: Record<string, string> = {}, ...children: (Node | string)[]): HTMLElementTagNameMap[K] {
  const node = document.createElement(tag);
  for (const [name, value] of Object.entries(attrs)) node.setAttribute(name, value);
  node.append(...children);
  return node;
}

function safeHref(href: string): string | null {
  try {
    const url = new URL(href, location.href);
    return ['http:', 'https:', 'mailto:', 'tel:'].includes(url.protocol) ? url.href : null;
  } catch {
    return null;
  }
}

const SHOWN_PICTURE = /^image\/(jpeg|png|gif|webp)$/;
const OPENS_IN_TAB = /^(image\/(jpeg|png|gif|webp)|application\/pdf)$/;

function safePicture(src: string | null): string | null {
  if (src === null) return null;
  try {
    const url = new URL(src);
    return url.protocol === 'https:' || url.protocol === 'http:' ? url.href : null;
  } catch {
    return null;
  }
}

const INLINE = /(\*\*[^*\n]+\*\*|__[^_\n]+__|\*[^*\s][^*\n]*\*|_[^_\s][^_\n]*_|`[^`\n]+`|\[[^\]\n]+\]\([^)\s]+\)|https?:\/\/[^\s<>()]+[^\s<>().,;:!?'"])/g;

function inline(text: string): Node[] {
  const out: Node[] = [];
  let at = 0;
  for (const match of text.matchAll(INLINE)) {
    const token = match[0];
    const index = match.index;
    if (index > at) out.push(document.createTextNode(text.slice(at, index)));
    at = index + token.length;
    if (token.startsWith('**') || token.startsWith('__')) out.push(el('strong', {}, token.slice(2, -2)));
    else if (token.startsWith('`')) out.push(el('code', {}, token.slice(1, -1)));
    else if (token.startsWith('*') || token.startsWith('_')) out.push(el('em', {}, token.slice(1, -1)));
    else {
      const named = /^\[([^\]]+)\]\(([^)]+)\)$/.exec(token);
      const label = named?.[1] ?? token;
      const href = safeHref(named?.[2] ?? token);
      out.push(href === null ? document.createTextNode(label) : el('a', { href, target: '_blank', rel: 'noopener noreferrer nofollow' }, label));
    }
  }
  if (at < text.length) out.push(document.createTextNode(text.slice(at)));
  return out;
}

function markdown(body: string): DocumentFragment {
  const out = document.createDocumentFragment();
  let list: HTMLUListElement | HTMLOListElement | null = null;
  let paragraph: HTMLParagraphElement | null = null;
  for (const line of body.replace(/\r\n?/g, '\n').split('\n')) {
    const bullet = /^\s*[-*•]\s+(.*)$/.exec(line);
    const numbered = /^\s*\d+[.)]\s+(.*)$/.exec(line);
    const item = bullet?.[1] ?? numbered?.[1];
    if (item !== undefined) {
      paragraph = null;
      const kind = bullet ? 'UL' : 'OL';
      if (list === null || list.tagName !== kind) {
        list = bullet ? el('ul') : el('ol');
        out.append(list);
      }
      list.append(el('li', {}, ...inline(item)));
      continue;
    }
    list = null;
    if (line.trim() === '') {
      paragraph = null;
      continue;
    }
    const heading = /^#{1,6}\s+(.*)$/.exec(line);
    if (heading?.[1] !== undefined) {
      paragraph = null;
      out.append(el('p', {}, el('strong', {}, ...inline(heading[1]))));
      continue;
    }
    if (paragraph === null) {
      paragraph = el('p');
      out.append(paragraph);
    } else paragraph.append(el('br'));
    paragraph.append(...inline(line));
  }
  return out;
}

function placing(d: ChatDesign, size: number): { launcher: string; prompt: string; panel: string; panelHeight: string } {
  const side = d.position;
  const x = d.offsetX;
  const y = d.offsetY;
  if (d.vertical === 'middle') {
    const beside = `${side}: ${x + size + 12}px; top: 50%; transform: translateY(-50%);`;
    return { launcher: `${side}: ${x}px; top: 50%; transform: translateY(-50%);`, prompt: beside, panel: beside, panelHeight: 'calc(100vh - 32px)' };
  }
  const edge = d.vertical === 'top' ? 'top' : 'bottom';
  return {
    launcher: `${side}: ${x}px; ${edge}: ${y}px;`,
    prompt: `${side}: ${x}px; ${edge}: ${y + size + 14}px;`,
    panel: `${side}: ${x}px; ${edge}: ${y + size + 12}px;`,
    panelHeight: `calc(100vh - ${y + size + 32}px)`,
  };
}

function css(color: string, d: ChatDesign): string {
  const ink = inkOn(color);
  const header = d.headerColor ?? color;
  const size = LAUNCHER_PX[d.launcherSize];
  const [width, height] = d.dimension === 'custom' ? [d.width, d.height] : PANEL_PX[d.panelSize];
  const corner = CORNER_PX[d.corners];
  const pill = d.launcherText !== null;
  const launcherRadius = d.launcherShape === 'circle' ? (pill ? '999px' : '50%') : d.launcherShape === 'rounded' ? `${Math.round(size * 0.3)}px` : '6px';
  const side = d.position;
  const at = placing(d, size);
  const theme = d.theme === 'dark' ? DARK : LIGHT;
  const reply = d.replyColor === null ? '' : `.them { background: ${d.replyColor}; color: ${inkOn(d.replyColor)}; }`;
  const inPage = d.placement === 'inline';
  return `
:host { all: initial; font-family: ${FONTS[d.font]}; ${theme} ${inPage ? 'display: block; width: 100%;' : ''} }
${d.theme === 'auto' ? `@media (prefers-color-scheme: dark) { :host { ${DARK} } }` : ''}
[hidden] { display: none !important; }
* { box-sizing: border-box; font-family: inherit; }
svg.i { width: 20px; height: 20px; fill: none; stroke: currentColor; stroke-width: 2; stroke-linecap: round; stroke-linejoin: round; flex: none; }
.launcher { position: fixed; ${at.launcher} height: ${size}px; ${pill ? 'padding: 0 18px 0 14px; gap: 8px;' : `width: ${size}px;`} border-radius: ${launcherRadius}; border: 0; background: ${color}; color: ${ink}; cursor: pointer; box-shadow: 0 4px 12px rgba(0,0,0,.24); display: flex; align-items: center; justify-content: center; z-index: 2147483000; font-size: 15px; font-weight: 600; overflow: visible; }
.launcher[aria-expanded="true"] { box-shadow: 0 4px 12px rgba(0,0,0,.38); }
.launcher svg.i { width: ${Math.round(size * 0.45)}px; height: ${Math.round(size * 0.45)}px; }
.launcher img.face { width: ${pill ? size - 16 : size}px; height: ${pill ? size - 16 : size}px; border-radius: ${pill ? '50%' : 'inherit'}; object-fit: cover; flex: none; }
.launcher img.own { width: ${Math.round(size * 0.55)}px; height: ${Math.round(size * 0.55)}px; object-fit: contain; flex: none; }
.badge { position: absolute; top: -2px; ${side}: -2px; min-width: 20px; height: 20px; padding: 0 6px; border-radius: 10px; background: #d92d20; color: #fff; font-size: 12px; line-height: 20px; text-align: center; font-weight: 600; }
.prompt { position: fixed; ${at.prompt} width: 301px; max-width: calc(100vw - ${d.offsetX * 2}px); min-height: 72px; background: #ffffff; color: #344054; border-radius: 8px; box-shadow: 0 8px 20px rgba(0,0,0,.24); padding: 12px; padding-inline-end: 36px; display: flex; gap: 12px; align-items: center; z-index: 2147483000; font-size: 16px; line-height: 24px; cursor: pointer; }
.prompt::after { content: ""; position: absolute; ${d.vertical === 'top' ? 'top: -6px' : d.vertical === 'middle' ? `top: calc(50% - 6px); ${side}: -6px` : 'bottom: -6px'}; ${d.vertical === 'middle' ? '' : `${side}: ${Math.round(size / 2) - 6}px;`} width: 12px; height: 12px; background: #ffffff; transform: rotate(45deg); }
.prompt .x { position: absolute; top: 6px; inset-inline-end: 6px; background: none; border: 0; color: #667085; cursor: pointer; padding: 2px; display: flex; }
.prompt .x svg.i { width: 16px; height: 16px; }
.prompt p { margin: 0; }
.prompt .avatar, .prompt .initial { width: 40px; height: 40px; }
.avatar { width: 28px; height: 28px; border-radius: 50%; object-fit: cover; flex: none; }
.initial { width: 28px; height: 28px; border-radius: 50%; flex: none; background: ${color}; color: ${ink}; display: flex; align-items: center; justify-content: center; font-size: 13px; font-weight: 600; }
.panel { position: fixed; ${at.panel} width: ${width}px; max-width: calc(100vw - 16px); height: min(${height}px, ${at.panelHeight}); background: var(--bg); color: var(--fg); border-radius: ${corner}px; box-shadow: 0 10px 20px rgba(0,0,0,.2); display: flex; flex-direction: column; overflow: hidden; z-index: 2147483000; font-size: 14px; line-height: 20px; }
${inPage ? `.panel { position: relative; inset: auto; transform: none; margin: 0 auto; width: ${width}px; max-width: 100%; height: ${height}px; z-index: auto; }` : ''}
header { background: linear-gradient(90deg, ${header}, ${deeper(header, 0.28)}); color: ${inkOn(header)}; min-height: 72px; padding: 12px 12px; display: flex; align-items: center; gap: 10px; flex: none; }
header .avatar, header .initial { width: 46px; height: 46px; border: 2px solid rgba(255,255,255,.6); }
header .initial { background: rgba(255,255,255,.2); color: inherit; font-size: 18px; }
header .logo { height: 32px; max-width: 96px; object-fit: contain; flex: none; }
header .title { font-weight: 500; font-size: 16px; line-height: 24px; flex: 1; min-width: 0; text-align: center; }
header .business { display: block; font-weight: 600; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
header .ask { display: block; font-size: 13px; line-height: 18px; font-weight: 400; opacity: .9; }
header .status { font-size: 12px; line-height: 16px; opacity: .85; display: block; font-weight: 400; }
header button { background: none; border: 0; color: inherit; cursor: pointer; padding: 4px; display: flex; border-radius: 6px; }
header button:hover { background: rgba(255,255,255,.15); }
.notice { background: var(--soft); color: var(--fg); font-size: 12px; padding: 8px 14px; border-bottom: 1px solid var(--line); }
.log { flex: 1; overflow-y: auto; padding: 12px; display: flex; flex-direction: column; gap: 10px; background: var(--log); }
.row { display: flex; gap: 8px; align-items: flex-start; max-width: 100%; }
.row.mine { justify-content: flex-end; }
.msg { max-width: 82%; padding: 10px 14px; word-wrap: break-word; overflow-wrap: anywhere; font-size: 14px; line-height: 20px; }
.msg p { margin: 0 0 6px; } .msg p:last-child { margin-bottom: 0; }
.msg ul, .msg ol { margin: 4px 0; padding-inline-start: 20px; }
.msg code { background: rgba(127,127,127,.18); padding: 0 4px; border-radius: 4px; font-family: ui-monospace, monospace; font-size: 13px; }
.msg a, .legal a, .card a { color: inherit; text-decoration: underline; }
.them { background: var(--soft); color: var(--fg); border-radius: 8px; border-start-start-radius: 0; }
.me { background: ${color}; color: ${ink}; border-radius: 8px; border-start-end-radius: 0; margin-inline-start: auto; }
${reply}
.who { font-size: 11px; color: var(--muted); margin: 0 0 -6px; margin-inline-start: 36px; }
.choices { display: flex; flex-wrap: wrap; gap: 6px; margin-inline-start: 36px; }
.choices button, .pick button { border: 1px solid ${color}; color: var(--fg); background: var(--bg); border-radius: 16px; padding: 6px 12px; cursor: pointer; font-size: 13px; }
.typing { color: var(--muted); font-size: 12px; margin-inline-start: 36px; }
.sys { align-self: center; max-width: 90%; color: var(--text); font-size: 12px; line-height: 18px; text-align: center; padding: 2px 8px; }
.sys p { margin: 0; }
.card { background: var(--card); border: 1px solid var(--line); border-radius: 8px; padding: 10px; max-width: 82%; color: var(--fg); }
.card .title { font-size: 12px; color: var(--muted); margin: 0 0 2px; }
.card .ask { font-size: 16px; line-height: 24px; margin: 0 0 10px; }
.restart { font-size: 13px; }
.restart button { display: block; margin-top: 4px; background: none; border: 0; padding: 0; color: ${color === '#ffffff' ? '#155eef' : color}; font-size: 13px; font-weight: 600; text-transform: uppercase; letter-spacing: .02em; cursor: pointer; }
.ack { width: 28px; height: 28px; border-radius: 50%; display: flex; align-items: center; justify-content: center; color: #fff; flex: none; }
.ack svg.i { width: 16px; height: 16px; }
.rate { display: flex; gap: 8px; align-items: flex-start; }
.rate .buttons { display: flex; gap: 8px; }
.rate button { width: 50px; height: 36px; border-radius: 4px; border: 1px solid ${color}; background: ${color}; color: ${ink}; cursor: pointer; display: flex; align-items: center; justify-content: center; }
.rate button svg.i { width: 18px; height: 18px; }
.rate button[aria-pressed="false"] { opacity: .55; }
.rate button[aria-pressed="true"] { opacity: 1; box-shadow: 0 0 0 2px var(--bg), 0 0 0 4px ${color}; }
.redirect a { display: inline-block; margin-top: 8px; background: ${color}; color: ${ink}; border-radius: 6px; padding: 6px 12px; text-decoration: none; font-weight: 600; font-size: 13px; }
form.details { display: flex; flex-direction: column; gap: 8px; }
input, textarea { unicode-bidi: plaintext; }
form.details input, form.details textarea { width: 100%; height: 40px; border: 1px solid var(--field); border-radius: 8px; padding: 8px 12px; font-size: 14px; color: var(--fg); background: var(--bg); }
form.details textarea { height: 96px; resize: none; }
form.details input::placeholder, form.details textarea::placeholder { color: #667085; }
form.details button[type="submit"] { background: ${color}; color: ${ink}; border: 0; border-radius: 8px; height: 40px; font-size: 14px; font-weight: 600; cursor: pointer; }
form.details label.tick { display: flex; flex-direction: row; align-items: flex-start; gap: 8px; font-size: 12px; line-height: 16px; color: var(--fg); }
form.details label.tick input { width: 16px; height: 16px; margin-top: 1px; flex: none; }
form.details label.tick a { color: inherit; text-decoration: underline; }
form.details .trap { position: absolute; width: 1px; height: 1px; overflow: hidden; clip: rect(0 0 0 0); white-space: nowrap; }
.form-legal { font-size: 11px; line-height: 16px; color: var(--muted); background: var(--soft); border-radius: 6px; padding: 8px; }
.pick { display: flex; flex-direction: column; gap: 8px; }
.pick button { border-radius: 8px; padding: 10px 12px; text-align: start; display: flex; gap: 10px; align-items: center; font-size: 14px; }
form.compose { display: flex; gap: 8px; align-items: flex-end; padding: 8px 12px; border-top: 1px solid var(--line); background: var(--bg); flex: none; }
.box { flex: 1; min-width: 0; display: flex; align-items: center; gap: 2px; min-height: 44px; border: 1px solid var(--field); border-radius: 8px; padding: 0; padding-inline: 12px 4px; background: var(--bg); }
.box:focus-within { border-color: ${color === '#ffffff' ? '#155eef' : color}; }
form.compose textarea { flex: 1; min-width: 0; resize: none; border: 0; outline: none; padding: 11px 0; font-size: 14px; line-height: 20px; max-height: 120px; color: var(--fg); background: transparent; }
form.compose textarea::placeholder { color: #667085; }
.tool { width: 32px; height: 32px; background: none; border: 0; color: var(--muted); cursor: pointer; display: flex; align-items: center; justify-content: center; border-radius: 6px; flex: none; }
.tool:hover { background: var(--soft); }
.tool svg.i { width: 18px; height: 18px; }
.tool.on { color: #d92d20; }
button.send { width: 44px; height: 44px; border-radius: 50%; border: 0; background: #d0d5dd; color: #ffffff; display: flex; align-items: center; justify-content: center; cursor: pointer; flex: none; }
button.send.ready { background: ${color}; color: ${ink}; }
button.send svg.i { width: 18px; height: 18px; }
button:disabled { opacity: .5; cursor: default; }
.legal { font-size: 11px; color: var(--muted); padding: 0 12px 4px; background: var(--bg); }
.brand { font-size: 12px; line-height: 18px; color: var(--muted); text-align: center; padding: 2px 12px 8px; background: var(--bg); flex: none; }
.brand a { color: ${color === '#ffffff' ? '#155eef' : color}; text-decoration: none; font-weight: 500; }
.brand b { font-weight: inherit; }
.picked { display: flex; flex-wrap: wrap; gap: 6px; padding: 8px 12px 0; background: var(--bg); }
.picked:empty { display: none; }
.picked span { background: var(--soft); color: var(--fg); border-radius: 12px; padding: 3px; padding-inline: 10px 4px; font-size: 12px; display: flex; align-items: center; gap: 4px; max-width: 100%; }
.picked span button { background: none; border: 0; color: var(--muted); cursor: pointer; font-size: 14px; line-height: 1; }
.files { display: flex; flex-direction: column; gap: 6px; margin-top: 4px; }
.msg:has(> .files:first-child) { padding: 6px; }
.files img { max-width: 220px; max-height: 220px; border-radius: 6px; display: block; cursor: pointer; background: var(--soft); min-width: 60px; min-height: 40px; }
.files audio { width: 220px; max-width: 100%; }
.files a { color: inherit; text-decoration: underline; font-size: 13px; cursor: pointer; }
.error { color: var(--danger); font-size: 12px; padding: 6px 14px; background: var(--bg); }
.error:empty { display: none; }
:focus-visible { outline: 2px solid ${color === '#ffffff' ? '#111827' : color}; outline-offset: 2px; }
${
  inPage
    ? ''
    : `@media (max-width: 480px) { :host(:not([data-device="desktop"]):not([data-device="tablet"])) .panel { inset: 0; transform: none; width: 100vw; max-width: 100vw; height: 100%; border-radius: 0; } :host(:not([data-device="desktop"]):not([data-device="tablet"])) .panel:not([hidden]) ~ .launcher { display: none; } }
:host([data-device="mobile"]) .panel { inset: 0; transform: none; width: 100%; max-width: 100%; height: 100%; border-radius: 0; }
:host([data-device="mobile"]) .panel:not([hidden]) ~ .launcher, :host([data-device="mobile"]) .panel:not([hidden]) ~ .prompt { display: none; }`
}
${d.customCss ?? ''}
`;
}

const ICONS = {
  chat: ['M7.9 20A9 9 0 1 0 4 16.1L2 22Z'],
  bubbles: ['M14 9a2 2 0 0 1-2 2H6l-4 4V4a2 2 0 0 1 2-2h8a2 2 0 0 1 2 2z', 'M18 9h2a2 2 0 0 1 2 2v11l-4-4h-6a2 2 0 0 1-2-2v-1'],
  square: ['M21 15a2 2 0 0 1-2 2H7l-4 4V5a2 2 0 0 1 2-2h14a2 2 0 0 1 2 2z'],
  dots: ['M7.9 20A9 9 0 1 0 4 16.1L2 22Z', 'M8 12h.01', 'M12 12h.01', 'M16 12h.01'],
  headset: ['M3 11h3a2 2 0 0 1 2 2v3a2 2 0 0 1-2 2H5a2 2 0 0 1-2-2v-5Zm0 0a9 9 0 1 1 18 0m0 0v5a2 2 0 0 1-2 2h-1a2 2 0 0 1-2-2v-3a2 2 0 0 1 2-2h3Z', 'M21 16v2a4 4 0 0 1-4 4h-5'],
  message: ['M4 4h16a2 2 0 0 1 2 2v12a2 2 0 0 1-2 2H4a2 2 0 0 1-2-2V6a2 2 0 0 1 2-2z', 'm22 7-10 6L2 7'],
  help: ['M12 2a10 10 0 1 0 0 20 10 10 0 1 0 0-20', 'M9.09 9a3 3 0 0 1 5.83 1c0 2-3 3-3 3', 'M12 17h.01'],
  clip: ['m21.44 11.05-9.19 9.19a6 6 0 0 1-8.49-8.49l8.57-8.57A4 4 0 1 1 18 8.84l-8.59 8.57a2 2 0 0 1-2.83-2.83l8.49-8.48'],
  mic: ['M12 2a3 3 0 0 0-3 3v7a3 3 0 0 0 6 0V5a3 3 0 0 0-3-3Z', 'M19 10v2a7 7 0 0 1-14 0v-2', 'M12 19v3'],
  stop: ['M7 7h10v10H7z'],
  send: ['M14.536 21.686a.5.5 0 0 0 .937-.024l6.5-19a.496.496 0 0 0-.635-.635l-19 6.5a.5.5 0 0 0-.024.937l7.93 3.18a2 2 0 0 1 1.112 1.11z', 'm21.854 2.147-10.94 10.939'],
  up: ['M7 10v12', 'M15 5.88 14 10h5.83a2 2 0 0 1 1.92 2.56l-2.33 8A2 2 0 0 1 17.5 22H4a2 2 0 0 1-2-2v-8a2 2 0 0 1 2-2h2.76a2 2 0 0 0 1.79-1.11L12 2a3.13 3.13 0 0 1 3 3.88Z'],
  down: ['M17 14V2', 'M9 18.12 10 14H4.17a2 2 0 0 1-1.92-2.56l2.33-8A2 2 0 0 1 6.5 2H20a2 2 0 0 1 2 2v8a2 2 0 0 1-2 2h-2.76a2 2 0 0 0-1.79 1.11L12 22a3.13 3.13 0 0 1-3-3.88Z'],
  close: ['M18 6 6 18', 'm6 6 12 12'],
  chevron: ['m6 9 6 6 6-6'],
  back: ['m12 19-7-7 7-7', 'M19 12H5'],
  smile: ['M12 2a10 10 0 1 0 0 20 10 10 0 1 0 0-20', 'M8 14s1.5 2 4 2 4-2 4-2', 'M9 9h.01', 'M15 9h.01'],
  check: ['M20 6 9 17l-5-5'],
  phone: ['M22 16.92v3a2 2 0 0 1-2.18 2 19.79 19.79 0 0 1-8.63-3.07 19.5 19.5 0 0 1-6-6 19.79 19.79 0 0 1-3.07-8.67A2 2 0 0 1 4.11 2h3a2 2 0 0 1 2 1.72c.13.96.36 1.9.7 2.81a2 2 0 0 1-.45 2.11L8.09 9.91a16 16 0 0 0 6 6l1.27-1.27a2 2 0 0 1 2.11-.45c.91.34 1.85.57 2.81.7A2 2 0 0 1 22 16.92z'],
  camera: ['M17 2H7a5 5 0 0 0-5 5v10a5 5 0 0 0 5 5h10a5 5 0 0 0 5-5V7a5 5 0 0 0-5-5z', 'M16 11.37A4 4 0 1 1 12.63 8 4 4 0 0 1 16 11.37z', 'M17.5 6.5h.01'],
  page: ['M18 2h-3a5 5 0 0 0-5 5v3H7v4h3v8h4v-8h3l1-4h-4V7a1 1 0 0 1 1-1h3z'],
} as const;
type IconName = keyof typeof ICONS;

function icon(name: IconName): SVGSVGElement {
  const svg = document.createElementNS('http://www.w3.org/2000/svg', 'svg');
  svg.setAttribute('viewBox', '0 0 24 24');
  svg.setAttribute('aria-hidden', 'true');
  svg.setAttribute('class', 'i');
  for (const d of ICONS[name]) {
    const path = document.createElementNS('http://www.w3.org/2000/svg', 'path');
    path.setAttribute('d', d);
    svg.append(path);
  }
  return svg;
}

function chime(): void {
  try {
    const Context = window.AudioContext as typeof AudioContext | undefined;
    if (Context === undefined) return;
    const audio = new Context();
    const gain = audio.createGain();
    gain.connect(audio.destination);
    [660, 880].forEach((hz, i) => {
      const tone = audio.createOscillator();
      const at = audio.currentTime + i * 0.12;
      tone.frequency.value = hz;
      tone.connect(gain);
      gain.gain.setValueAtTime(0.0001, at);
      gain.gain.exponentialRampToValueAtTime(0.12, at + 0.02);
      gain.gain.exponentialRampToValueAtTime(0.0001, at + 0.2);
      tone.start(at);
      tone.stop(at + 0.22);
    });
    window.setTimeout(() => void audio.close(), 600);
  } catch {
  }
}

const FIELD_INPUT: Record<Field, { type: string; autocomplete: string; label: 'nameLabel' | 'emailLabel' | 'phoneLabel' }> = {
  name: { type: 'text', autocomplete: 'name', label: 'nameLabel' },
  email: { type: 'email', autocomplete: 'email', label: 'emailLabel' },
  phone: { type: 'tel', autocomplete: 'tel', label: 'phoneLabel' },
};

const CHANNEL_WORDS: Record<OfferedChannel, { words: string; icon: IconName }> = {
  live: { words: 'Live chat', icon: 'chat' },
  'sms-email': { words: 'Text or email us', icon: 'message' },
  whatsapp: { words: 'WhatsApp', icon: 'phone' },
  facebook: { words: 'Messenger', icon: 'page' },
  instagram: { words: 'Instagram', icon: 'camera' },
};
const HANDOFF_WORDS = { whatsapp: 'Chat on WhatsApp', facebook: 'Chat on Messenger', instagram: 'Message us on Instagram' } as const;

interface Drawn {
  host: HTMLElement;
  isOpen(): boolean;
  setOpen(open: boolean): void;
  showPrompt(words: string): void;
  refresh(): Promise<void>;
  remove(): void;
}

interface DrawOptions {
  storage: string | null;
  chat?: Chat;
  detailsGiven?: boolean;
  inlineIn: Element | null;
  ended?: boolean;
  inert?: boolean;
}

function draw(face: Face, facts: Facts, design: ChatDesign, talk: Talk, options: DrawOptions): Drawn {
  const color = face.color ?? DEFAULT_COLOR;
  const named = (name: string) => (options.storage === null ? null : `${name}:${options.storage}`);
  const DETAILS = named('ps-chat-details');
  const SEEN = named('ps-chat-seen');
  const keep = (name: string | null, value: string | null) => (name === null ? undefined : store(name, value));
  const kept = (name: string | null) => (name === null ? null : stored(name));
  const avatarSrc = design.avatarOn ? safePicture(design.avatarUrl) : null;
  const logoSrc = safePicture(design.logoUrl);
  const ownIcon = safePicture(design.iconUrl);
  const inlined = design.placement === 'inline';
  const focus = (target: HTMLElement | undefined) => (options.storage === null ? undefined : target?.focus({ preventScroll: true }));

  const host = el('div', { 'data-ps-chat': options.storage ?? 'preview', ...spokenAs() });
  const root = host.attachShadow({ mode: 'closed' });
  root.append(el('style', {}, css(color, design)));

  const business = facts.business.trim();
  const ours = business === '' ? design.teamName : business;
  const face0 = (name: string) =>
    avatarSrc !== null ? el('img', { class: 'avatar', src: avatarSrc, alt: design.avatarAlt }) : el('span', { class: 'initial', 'aria-hidden': 'true' }, (name.trim()[0] ?? '?').toUpperCase());

  const badge = el('span', { class: 'badge', hidden: '' });
  const picture: Element =
    design.launcherIcon === 'avatar' && avatarSrc !== null
      ? el('img', { class: 'face', src: avatarSrc, alt: '' })
      : design.launcherIcon === 'custom' && ownIcon !== null
        ? el('img', { class: 'own', src: ownIcon, alt: '' })
        : icon(design.launcherIcon === 'avatar' || design.launcherIcon === 'custom' ? 'chat' : design.launcherIcon);
  const shut = icon('chevron');
  shut.setAttribute('hidden', '');
  const launcher = el('button', { class: 'launcher', type: 'button', 'aria-label': design.title, 'aria-expanded': 'false' }, picture, shut, ...(design.launcherText === null ? [] : [el('span', {}, design.launcherText)]), badge);

  const status = el('span', { class: 'status' });
  const back = el('button', { type: 'button', 'aria-label': say('Back'), hidden: '' }, icon('back'));
  const close = el('button', { type: 'button', 'aria-label': say('Close chat') }, icon('chevron'));
  if (inlined) close.hidden = true;
  const header = el(
    'header',
    {},
    back,
    ...(logoSrc === null ? [face0(ours)] : [el('img', { class: 'logo', src: logoSrc, alt: '' })]),
    el('div', { class: 'title' }, ...(business === '' ? [design.title] : [el('span', { class: 'business' }, business), el('span', { class: 'ask' }, design.title)]), status),
    close,
  );
  const notice = el('div', { class: 'notice', hidden: '' });
  const log = el('div', { class: 'log', role: 'log', 'aria-live': 'polite' });
  let atEnd = true;
  log.addEventListener('scroll', () => {
    atEnd = log.scrollHeight - log.scrollTop - log.clientHeight < 60;
  });
  const error = el('div', { class: 'error', role: 'alert' });

  const text = el('textarea', { rows: '1', placeholder: design.placeholder, 'aria-label': design.placeholder, maxlength: '5000' });
  const send = el('button', { class: 'send', type: 'submit', 'aria-label': design.sendLabel, title: design.sendLabel }, icon('send'));
  let outgoing: Outgoing[] = [];
  const picked = el('div', { class: 'picked' });
  const chooser = el('input', { type: 'file', accept: FILE_TYPES, multiple: '', hidden: '' });
  const attach = el('button', { class: 'tool attach', type: 'button', 'aria-label': design.attachLabel, title: design.attachLabel }, icon('clip'));
  const canRecord = face.voiceNotes && typeof MediaRecorder !== 'undefined' && navigator.mediaDevices !== undefined;
  const mic = el('button', { class: 'tool mic', type: 'button', 'aria-label': say('Record a voice note'), title: say('Record a voice note') }, icon('mic'));
  const box = el('div', { class: 'box' }, text, ...(canRecord || options.storage === null ? (face.voiceNotes ? [mic] : []) : []), ...(face.attachments ? [attach, chooser] : []));
  const compose = el('form', { class: 'compose' }, box, send);
  if (options.inert) for (const part of [text, send, attach, mic]) part.disabled = true;
  const ready = () => send.classList.toggle('ready', text.value.trim() !== '' || outgoing.length > 0);
  text.addEventListener('input', ready);

  const legalLine = el('div', { class: 'legal' }, ...(design.legalText === null ? [] : inline(design.legalText)));
  legalLine.hidden = design.legalText === null;
  const brandName = design.brandingOn ? (design.brandingName ?? '') : facts.brand;
  const brandLink = design.brandingOn ? safePicture(design.brandingUrl) : null;
  const brand = el('div', { class: 'brand' }, `${design.brandingOn ? design.brandingTitle : say('Powered by')} `, brandLink === null ? el('b', {}, brandName) : el('a', { href: brandLink, target: '_blank', rel: 'noopener noreferrer' }, brandName));
  brand.hidden = design.poweredBy === false || brandName.trim() === '';
  const panel = el('div', { class: 'panel', role: inlined ? 'region' : 'dialog', 'aria-label': design.title, hidden: '' }, header, notice, log, error, picked, compose, legalLine, brand);
  const prompt = el('div', { class: 'prompt', role: 'status', hidden: '' });
  if (inlined) root.append(panel);
  else root.append(panel, prompt, launcher);

  let chat: Chat = options.chat ?? { messages: [], typing: false, aiNotice: false, rated: null, ended: false };
  let isOpen = false;
  let timer: number | undefined;
  let heard: number | null = options.chat ? chat.messages.filter((m) => m.from !== 'visitor').length : null;
  const formOn = face.preChat.length > 0;
  let detailsGiven = options.detailsGiven ?? (kept(DETAILS) === '1' || !formOn);
  type View = 'thread' | 'picker' | 'sms' | 'handoff';
  const offered = (design.channelsOffered.length ? design.channelsOffered : (['live', 'sms-email'] as OfferedChannel[])).filter((c) => (c === 'live' || c === 'sms-email' ? true : facts.links[c] !== null));
  const startView = (): View => (facts.type === 'all-in-one' ? (chat.messages.length > 0 ? 'thread' : 'picker') : facts.type === 'sms-email' ? 'sms' : facts.type === 'live' ? 'thread' : 'handoff');
  let view: View = startView();
  const startWay = (): Way | null => (view === 'sms' ? 'text' : null);
  let way = startWay();
  let derived = '';

  let answering = face.aiAnswering;
  let away = face.away;
  const showStatus = () => {
    status.textContent = away && !answering ? design.awayStatus : (design.subtitle ?? '');
    status.hidden = status.textContent === '';
  };

  const showNotice = () => {
    const words = face.aiNotice?.trim() ?? '';
    const saidInChat = words !== '' && chat.messages.some((m) => m.from === 'ai' && m.body.includes(words));
    const shown = words !== '' && (answering || chat.aiNotice) && !saidInChat;
    notice.hidden = !shown;
    notice.textContent = shown ? words : '';
  };

  const theirsFrom = (name: string, ...children: (Node | string)[]) => el('div', { class: 'row' }, face0(name), el('div', { class: 'msg them' }, ...children));
  const theirs = (...children: (Node | string)[]) => theirsFrom(ours, ...children);
  const sys = (words: string) => el('div', { class: 'sys' }, markdown(words));

  const choices = (buttons: { text: string; value: string }[], pick: (value: string) => void = (value) => void write(value)) =>
    el(
      'div',
      { class: 'choices' },
      ...buttons.map((b) => {
        const choice = el('button', { type: 'button' }, b.text);
        choice.addEventListener('click', () => pick(b.value));
        return choice;
      }),
    );

  const blobs = new Map<string, Promise<{ src: string; opens: boolean } | null>>();
  const blobOf = (file: ChatFile) => {
    let found = blobs.get(file.id);
    if (found === undefined) {
      found = talk.file(file.id).then((blob) => (blob === null ? null : { src: URL.createObjectURL(blob), opens: OPENS_IN_TAB.test(blob.type) }));
      blobs.set(file.id, found);
    }
    return found;
  };
  const openFile = (file: ChatFile) =>
    void blobOf(file).then((got) => {
      if (got === null) return;
      if (got.opens) window.open(got.src, '_blank');
      else el('a', { href: got.src, download: file.name }).click();
    });
  const filesOf = (files: ChatFile[]) =>
    el(
      'div',
      { class: 'files' },
      ...files.map((file) => {
        if (file.contentType.startsWith('audio/')) {
          const audio = el('audio', { controls: '', preload: 'none', 'aria-label': file.name });
          void blobOf(file).then((got) => {
            if (got !== null) audio.src = got.src;
          });
          return audio;
        }
        if (SHOWN_PICTURE.test(file.contentType)) {
          const img = el('img', { alt: file.name });
          img.addEventListener('load', () => {
            if (atEnd) log.scrollTop = log.scrollHeight;
          });
          void blobOf(file).then((got) => {
            if (got !== null) img.src = got.src;
          });
          img.addEventListener('click', () => openFile(file));
          return img;
        }
        const link = el('a', { role: 'button', tabindex: '0' }, file.name);
        link.addEventListener('click', () => openFile(file));
        return link;
      }),
    );

  const rateRow = () => {
    const buttons = el('div', { class: 'buttons' });
    for (const rating of ['up', 'down'] as const) {
      const button = el('button', { type: 'button', 'aria-label': say(rating === 'up' ? 'Good' : 'Not good'), 'aria-pressed': String(chat.rated === rating) }, icon(rating));
      button.addEventListener('click', () => {
        void (async () => {
          const refused = await talk.rate(rating);
          if (refused !== null) {
            error.textContent = refused;
            return;
          }
          chat = { ...chat, rated: rating };
          redraw();
        })();
      });
      buttons.append(button);
    }
    const ack = el('span', { class: 'ack', style: `background:${design.ackColor}` }, icon(design.ackIcon));
    return el('div', { class: 'rate' }, ack, el('div', { class: 'card' }, el('p', { class: 'title' }, design.feedbackTitle), el('p', { class: 'ask' }, chat.rated === null ? design.rateText : design.ratedText), buttons));
  };

  const restartCard = () => {
    const again = el('button', { type: 'button' }, design.restartLabel);
    again.addEventListener('click', () => {
      void (async () => {
        await talk.restart();
        chat = { messages: [], typing: false, aiNotice: false, rated: null, ended: false };
        answering = face.aiAnswering;
        away = face.away;
        heard = 0;
        detailsGiven = !formOn;
        keep(DETAILS, null);
        view = startView();
        way = startWay();
        redraw();
      })();
    });
    return el('div', { class: 'row' }, el('span', { class: 'initial', 'aria-hidden': 'true', style: 'visibility:hidden' }), el('div', { class: 'card restart' }, design.restartText, again));
  };

  const showPicked = () => {
    picked.replaceChildren(
      ...outgoing.map((file, i) => {
        const drop = el('button', { type: 'button', 'aria-label': say('Remove') }, '×');
        drop.addEventListener('click', () => {
          outgoing = outgoing.filter((_, n) => n !== i);
          showPicked();
        });
        return el('span', {}, file.fileName, drop);
      }),
    );
    ready();
  };
  attach.addEventListener('click', () => chooser.click());
  chooser.addEventListener('change', () => {
    void (async () => {
      error.textContent = '';
      for (const file of Array.from(chooser.files ?? [])) {
        if (outgoing.length >= MAX_FILES) break;
        if (file.size > MAX_FILE_BYTES) {
          error.textContent = say('{name} is over 10 MB.', { name: file.name });
          continue;
        }
        outgoing = [...outgoing, { fileName: file.name, contentType: file.type, contentBase64: await base64Of(file) }];
      }
      chooser.value = '';
      showPicked();
    })();
  });

  let recorder: MediaRecorder | null = null;
  mic.addEventListener('click', () => {
    if (options.storage === null) return;
    if (recorder !== null) {
      recorder.stop();
      return;
    }
    void (async () => {
      try {
        const stream = await navigator.mediaDevices.getUserMedia({ audio: true });
        const taking = new MediaRecorder(stream);
        const parts: Blob[] = [];
        taking.addEventListener('dataavailable', (event) => parts.push(event.data));
        taking.addEventListener('stop', () => {
          for (const track of stream.getTracks()) track.stop();
          recorder = null;
          mic.classList.remove('on');
          mic.replaceChildren(icon('mic'));
          const type = (taking.mimeType || 'audio/webm').split(';')[0] ?? 'audio/webm';
          const blob = new Blob(parts, { type });
          if (blob.size === 0) return;
          void base64Of(blob).then((contentBase64) => write('', false, [{ fileName: `Voice note.${type.includes('mp4') ? 'm4a' : type.includes('ogg') ? 'ogg' : 'webm'}`, contentType: type, contentBase64 }]));
        });
        taking.start();
        recorder = taking;
        mic.classList.add('on');
        mic.replaceChildren(icon('stop'));
        window.setTimeout(() => (recorder === taking ? taking.stop() : undefined), VOICE_MS);
      } catch {
        error.textContent = say('The microphone is not available.');
      }
    })();
  });

  const detailsCard = (withMessage: boolean): HTMLElement => {
    const inputs = face.preChat.map((field) => {
      const words = FIELD_INPUT[field];
      const required = !design.optionalFields.includes(field);
      const label = `${design[words.label]}${required ? ' *' : ''}`;
      const input = el('input', { name: field, type: words.type, autocomplete: words.autocomplete, placeholder: label, 'aria-label': label, ...(required ? { required: '' } : {}) });
      return { field, input };
    });
    const message = withMessage ? el('textarea', { name: 'message', placeholder: `${design.messageLabel} *`, 'aria-label': design.messageLabel, required: '', maxlength: '5000' }) : null;
    const go = el('button', { type: 'submit' }, design.startLabel);
    const tick = face.consent === null ? null : el('input', { type: 'checkbox', name: 'consent', ...(face.consent.ticked ? { checked: '' } : {}) });
    const trap = el('input', { name: 'website', type: 'text', tabindex: '-1', autocomplete: 'off', 'aria-hidden': 'true' });
    const form = el(
      'form',
      { class: 'details' },
      ...(message === null ? [] : [message]),
      ...inputs.map((i) => i.input),
      el('label', { class: 'trap', 'aria-hidden': 'true' }, 'Website', trap),
      ...(tick === null || face.consent === null ? [] : [el('label', { class: 'tick' }, tick, el('span', {}, ...inline(face.consent.wording)))]),
      ...(design.legalText === null ? [] : [el('div', { class: 'form-legal' }, ...inline(design.legalText))]),
      go,
    );
    form.addEventListener('submit', (event) => {
      event.preventDefault();
      void (async () => {
        go.disabled = true;
        error.textContent = '';
        const given: Partial<Record<Field, string>> = {};
        for (const { field, input } of inputs) if (input.value.trim() !== '') given[field] = input.value.trim();
        const consented = tick?.checked === true;
        if (face.consent?.required === true && !consented) {
          go.disabled = false;
          error.textContent = design.consentNeeded;
          return;
        }
        const refused = await talk.details(given, consented, trap.value);
        if (refused !== null) {
          go.disabled = false;
          error.textContent = refused;
          return;
        }
        detailsGiven = true;
        keep(DETAILS, '1');
        if (view === 'sms' && given.phone === undefined && given.email !== undefined) way = 'email';
        formCard = null;
        if (message !== null) {
          const sent = await write(message.value, false);
          if (!sent) {
            go.disabled = false;
            return;
          }
        }
        go.disabled = false;
        compose.hidden = view !== 'thread';
        redraw();
        if (view === 'thread') focus(text);
      })();
    });
    window.setTimeout(() => focus(message ?? inputs[0]?.input));
    return el('div', { class: 'row' }, el('span', { class: 'initial', 'aria-hidden': 'true', style: 'visibility:hidden' }), el('div', { class: 'card' }, form));
  };

  const pickerCard = () =>
    el(
      'div',
      { class: 'pick' },
      ...offered.map((channel) => {
        const words = CHANNEL_WORDS[channel];
        const button = el('button', { type: 'button' }, icon(words.icon), say(words.words));
        button.addEventListener('click', () => {
          if (channel === 'live') {
            view = 'thread';
            way = 'chat';
          } else if (channel === 'sms-email') {
            view = 'sms';
            way = 'text';
          } else {
            const link = facts.links[channel];
            if (link !== null && options.storage !== null) window.open(link, '_blank', 'noopener');
            return;
          }
          redraw();
        });
        return button;
      }),
    );

  const handoffCard = () => {
    const channel = facts.type === 'whatsapp' || facts.type === 'facebook' || facts.type === 'instagram' ? facts.type : 'whatsapp';
    const link = facts.links[channel];
    const go = el('a', { href: link ?? '#', target: '_blank', rel: 'noopener noreferrer' }, say(HANDOFF_WORDS[channel]));
    if (link === null || options.storage === null) go.addEventListener('click', (event) => event.preventDefault());
    return el('div', { class: 'row' }, el('span', { class: 'initial', 'aria-hidden': 'true', style: 'visibility:hidden' }), el('div', { class: 'card redirect' }, go));
  };

  const minutesSince = (at: string) => (Date.now() - Date.parse(at)) / 60_000;

  const moment = () => {
    const final = chat.messages[chat.messages.length - 1];
    const wrote = chat.messages.some((m) => m.from === 'visitor');
    const closedIdle = !chat.ended && design.closeMinutes !== null && wrote && final !== undefined && final.at !== '' && minutesSince(final.at) >= design.closeMinutes;
    const idle = !closedIdle && !chat.ended && design.idleMinutes !== null && final !== undefined && (final.from === 'staff' || final.from === 'ai') && final.at !== '' && minutesSince(final.at) >= design.idleMinutes;
    return { idle, closedIdle, key: `${String(idle)}:${String(closedIdle)}` };
  };

  const formIntro = say(FORM_INTROS.get(design.formIntro) ?? design.formIntro);
  let formCard: HTMLElement | null = null;
  const formFor = (withMessage: boolean) => {
    formCard ??= detailsCard(withMessage);
    return formCard;
  };
  const quickReplies = (pick?: (value: string) => void) => (design.quickReplies.length === 0 ? [] : [choices(design.quickReplies.map((words) => ({ text: words, value: words })), pick)]);
  const askWithMessage = () => {
    const card = formFor(true);
    const fields = () => Array.from(card.querySelectorAll<HTMLInputElement | HTMLTextAreaElement>('textarea, input:not([name=website])'));
    const fill = (value: string) => {
      const [message, ...rest] = fields();
      if (message === undefined) return;
      message.value = value;
      focus(rest.find((input) => input.value === '') ?? message);
    };
    return [theirs(markdown(formIntro)), ...quickReplies(fill), card];
  };
  const thanks = () => {
    if (design.successMessage !== null && design.successMessage !== OLD_SUCCESS) return formOn ? design.successMessage : null;
    if (chat.replyBy === 'sms') return say("Thanks! We'll text you back soon.");
    if (chat.replyBy === 'email') return say("Thanks! We'll email you back soon.");
    return view === 'sms' && chat.replyBy === null ? say("Thanks! We'll reply here soon.") : null;
  };

  const redraw = () => {
    const nearEnd = log.scrollHeight - log.scrollTop - log.clientHeight < 60;
    derived = moment().key;
    log.replaceChildren();
    back.hidden = !(facts.type === 'all-in-one' && view !== 'picker' && chat.messages.length === 0);
    const greeting = face.greeting === null ? [] : [theirs(markdown(face.greeting))];
    if (view === 'picker') {
      log.append(...greeting, pickerCard());
      compose.hidden = true;
      finish(nearEnd);
      return;
    }
    if (view === 'handoff') {
      log.append(...greeting, handoffCard());
      compose.hidden = true;
      finish(nearEnd);
      return;
    }
    log.append(...greeting);
    if (view === 'sms') {
      compose.hidden = !detailsGiven || chat.messages.length === 0;
      if (!detailsGiven || chat.messages.length === 0) {
        log.append(...askWithMessage());
        finish(nearEnd);
        return;
      }
    }
    const asking = view === 'thread' && formOn && !detailsGiven && chat.messages.length === 0;
    if (asking) {
      log.append(...askWithMessage());
      compose.hidden = true;
    } else if (view === 'thread') compose.hidden = false;
    if (!asking && view !== 'sms') formCard = null;
    const thanked = detailsGiven ? thanks() : null;
    const thank = () => {
      if (thanked !== null) log.append(theirs(markdown(thanked)));
      if (!detailsGiven || !formOn || !design.redirectOn || design.redirectUrl === null) return;
      const href = safePicture(design.redirectUrl);
      log.append(theirs(el('span', {}, design.redirectText), el('div', { class: 'redirect' }, el('a', { href: href ?? '#', target: '_blank', rel: 'noopener noreferrer' }, design.redirectLabel))));
    };
    const first = chat.messages.findIndex((m) => m.from === 'visitor');
    if (first < 0) thank();
    let last: string | null = null;
    let welcomed = false;
    const waited = answering || away || view !== 'thread' || chat.replyBy != null ? -1 : chat.messages.findIndex((m, i) => m.from === 'visitor' && !chat.messages.slice(i).some((later) => later.from === 'ai'));
    for (const [i, m] of chat.messages.entries()) {
      const person = m.from === 'staff' && m.name ? m.name : null;
      const who = m.from === 'ai' ? design.aiName : (person ?? design.teamName);
      const said = m.from === 'staff' || m.from === 'ai' ? `${m.from}:${who}` : m.from;
      if (m.from === 'system') log.append(sys(m.body));
      else if (m.from === 'visitor') log.append(el('div', { class: 'row mine' }, el('div', { class: 'msg me' }, ...(m.body.trim() === '' ? [] : [markdown(m.body)]), ...(m.files.length ? [filesOf(m.files)] : []))));
      else {
        if (m.from === 'staff' && !welcomed && design.liveWelcome !== null) log.append(sys(design.liveWelcome));
        if (m.from === 'staff') welcomed = true;
        if (said !== last) log.append(el('div', { class: 'who' }, who));
        log.append(theirsFrom(person ?? ours, ...(m.body.trim() === '' ? [] : [markdown(m.body)]), ...(m.files.length ? [filesOf(m.files)] : [])));
      }
      if (i === first) thank();
      if (i === waited && design.liveMessage !== null && chat.messages[i + 1]?.from !== 'system') log.append(theirs(markdown(design.liveMessage)));
      last = said;
    }
    const final = chat.messages[chat.messages.length - 1];
    const answered = chat.messages.some((m) => m.from === 'staff' || m.from === 'ai');
    const { idle, closedIdle } = moment();
    const ended = chat.ended || closedIdle || options.ended === true;
    if (!ended && final !== undefined && (final.from === 'staff' || final.from === 'ai') && final.buttons.length > 0) log.append(choices(final.buttons));
    else if (!ended && !asking && view === 'thread' && !chat.messages.some((m) => m.from === 'visitor')) log.append(...quickReplies());
    if (chat.typing && !ended) log.append(el('div', { class: 'typing' }, design.typingText));
    if (idle) log.append(sys(design.idleMessage));
    if (ended) log.append(sys(closedIdle ? design.closedMessage : design.endedText));
    if (ended && face.rating && answered && chat.messages.some((m) => m.from === 'visitor')) log.append(rateRow());
    if (ended && view === 'thread') log.append(restartCard());
    finish(nearEnd);
  };

  const finish = (nearEnd: boolean) => {
    showStatus();
    showNotice();
    if (nearEnd || isOpen) {
      log.scrollTop = log.scrollHeight;
      atEnd = true;
    }
  };

  const unread = () => {
    const replies = chat.messages.filter((m) => m.from !== 'visitor').length;
    if (heard !== null && replies > heard && design.sound && (!isOpen || document.hidden)) chime();
    heard = replies;
    if (isOpen) {
      keep(SEEN, String(replies));
      badge.hidden = true;
      return;
    }
    const fresh = replies - Number(kept(SEEN) ?? (options.storage === null ? String(replies) : '0'));
    badge.hidden = fresh <= 0;
    badge.textContent = fresh > 9 ? '9+' : String(fresh);
  };

  const schedule = () => {
    window.clearTimeout(timer);
    if (options.storage === null || (!isOpen && chat.messages.length === 0)) return;
    timer = window.setTimeout(() => void refresh(), document.hidden ? HIDDEN_POLL_MS : isOpen ? OPEN_POLL_MS : SHUT_POLL_MS);
  };

  const refresh = async () => {
    const read = await talk.read();
    if (read !== null) {
      const changed = JSON.stringify(read) !== JSON.stringify(chat);
      chat = read;
      answering = read.aiAnswering ?? answering;
      away = read.away ?? away;
      if (changed || moment().key !== derived) redraw();
      unread();
    }
    schedule();
  };

  const write = async (body: string, withFiles = false, extra: Outgoing[] = []): Promise<boolean> => {
    const words = body.trim();
    const files = [...(withFiles ? outgoing : []), ...extra];
    if (words === '' && files.length === 0) return false;
    send.disabled = true;
    error.textContent = '';
    const sent = await talk.write(words, files, way);
    send.disabled = false;
    if ('error' in sent) {
      error.textContent = sent.error;
      return false;
    }
    if (withFiles) {
      text.value = '';
      outgoing = [];
      showPicked();
    }
    chat = { ...chat, ended: false, replyBy: undefined, messages: [...chat.messages, { body: words, from: 'visitor', at: sent.at, buttons: [], files: [] }] };
    redraw();
    await refresh();
    return true;
  };

  const setOpen = (open: boolean) => {
    isOpen = open || inlined;
    panel.hidden = !isOpen;
    if (isOpen) prompt.hidden = true;
    if (design.launcherText === null) {
      picture.toggleAttribute('hidden', isOpen);
      shut.toggleAttribute('hidden', !isOpen);
    }
    launcher.setAttribute('aria-expanded', String(isOpen));
    launcher.setAttribute('aria-label', isOpen ? say('Close chat') : design.title);
    if (isOpen) {
      redraw();
      if (detailsGiven && view === 'thread') focus(text);
      void refresh();
    } else schedule();
    unread();
  };

  const showPrompt = (words: string) => {
    if (isOpen || inlined) return;
    const dismiss = el('button', { class: 'x', type: 'button', 'aria-label': say('Close') }, icon('close'));
    dismiss.addEventListener('click', (event) => {
      event.stopPropagation();
      prompt.hidden = true;
    });
    prompt.replaceChildren(...(design.promptStyle === 'avatar' ? [face0(ours)] : []), el('p', {}, ...inline(words)), dismiss);
    prompt.hidden = false;
  };

  launcher.addEventListener('click', () => setOpen(!isOpen));
  prompt.addEventListener('click', () => setOpen(true));
  close.addEventListener('click', () => {
    setOpen(false);
    launcher.focus({ preventScroll: true });
  });
  back.addEventListener('click', () => {
    view = 'picker';
    redraw();
  });
  panel.addEventListener('keydown', (event) => {
    if (event.key === 'Escape' && !inlined) {
      setOpen(false);
      launcher.focus({ preventScroll: true });
    }
  });
  compose.addEventListener('submit', (event) => {
    event.preventDefault();
    void write(text.value, true);
  });
  text.addEventListener('keydown', (event) => {
    if (event.key === 'Enter' && !event.shiftKey && !event.isComposing) {
      event.preventDefault();
      void write(text.value, true);
    }
  });
  const visible = () => {
    if (!document.hidden && (isOpen || chat.messages.length > 0)) void refresh();
  };
  document.addEventListener('visibilitychange', visible);
  if (inlined && options.inlineIn !== null) options.inlineIn.append(host);
  else (document.body ?? document.documentElement).append(host);
  redraw();
  if (inlined) setOpen(true);
  return {
    host,
    isOpen: () => isOpen,
    setOpen,
    showPrompt,
    refresh,
    remove: () => {
      window.clearTimeout(timer);
      document.removeEventListener('visibilitychange', visible);
      recorder?.stop();
      host.remove();
    },
  };
}

const onPhone = () => window.matchMedia('(max-width: 767px)').matches;

function shown(design: ChatDesign): Promise<void> {
  return new Promise((resolve) => {
    const after = (seconds: number) => void window.setTimeout(resolve, seconds * 1000);
    if (design.trigger === 'delay') return after(design.triggerSeconds);
    if (design.trigger === 'scroll') {
      const check = () => {
        const room = document.documentElement.scrollHeight - window.innerHeight;
        if (room > 0 && (window.scrollY / room) * 100 < design.triggerPercent) return;
        window.removeEventListener('scroll', check);
        resolve();
      };
      window.addEventListener('scroll', check, { passive: true });
      return check();
    }
    if (design.trigger === 'exit') {
      if (!window.matchMedia('(hover: hover)').matches) return after(design.triggerSeconds);
      const leave = (event: MouseEvent) => {
        if (event.relatedTarget !== null || event.clientY > 0) return;
        document.removeEventListener('mouseout', leave);
        resolve();
      };
      return document.addEventListener('mouseout', leave);
    }
    resolve();
  });
}

function interaction(): Promise<void> {
  return new Promise((resolve) => {
    const kinds = ['scroll', 'click', 'touchstart', 'keydown', 'mousemove'] as const;
    let done = false;
    const go = () => {
      if (done) return;
      done = true;
      for (const kind of kinds) window.removeEventListener(kind, go);
      resolve();
    };
    for (const kind of kinds) window.addEventListener(kind, go, { passive: true, once: true });
    window.setTimeout(go, INTERACTION_MS);
  });
}

function factsOf(raw: unknown): Facts {
  const given = raw !== null && typeof raw === 'object' ? (raw as Record<string, unknown>) : {};
  const types: readonly string[] = ['all-in-one', 'sms-email', 'live', 'facebook', 'instagram', 'whatsapp'];
  const links = given['links'] !== null && typeof given['links'] === 'object' ? (given['links'] as Record<string, unknown>) : {};
  const link = (name: string) => {
    const value = links[name];
    return typeof value === 'string' && /^https:\/\/(wa\.me|m\.me|ig\.me)\//.test(value) ? value : null;
  };
  return {
    type: typeof given['type'] === 'string' && types.includes(given['type']) ? (given['type'] as ChatType) : 'live',
    links: { whatsapp: link('whatsapp'), facebook: link('facebook'), instagram: link('instagram') },
    brand: typeof given['brand'] === 'string' ? given['brand'] : '',
    business: typeof given['business'] === 'string' ? given['business'] : '',
  };
}

function inlineSpot(script: HTMLScriptElement, key: string): Element | null {
  for (const candidate of Array.from(document.querySelectorAll('[data-chat-widget]'))) if (candidate.getAttribute('data-chat-widget') === key) return candidate;
  if (document.body?.contains(script)) {
    const spot = document.createElement('div');
    script.after(spot);
    return spot;
  }
  return null;
}

async function live(script: HTMLScriptElement, key: string): Promise<void> {
  const mounted = (window as unknown as { __psChat?: Record<string, true> }).__psChat ?? {};
  if (mounted[key]) return;
  mounted[key] = true;
  (window as unknown as { __psChat?: Record<string, true> }).__psChat = mounted;

  let base: string;
  try {
    base = new URL(script.src).origin;
  } catch {
    return;
  }
  const info = await keyInfo(base, key);
  if (info === null) return;
  const design = inWords(designOf(info.design));
  const facts = factsOf(info.chat);
  if (!showsOnPage(design, location.href) || !design.devices.includes(onPhone() ? 'mobile' : 'desktop')) return;
  const call = visitorCaller(info.api, `ps-chat-session:${key}`);
  const TOKEN = `ps-chat:${key}`;
  const GREETED = `ps-chat-greeted:${key}`;

  const kept = stored(TOKEN);
  if (kept === null) await shown(design);
  if (design.loadOnInteraction) await interaction();
  const opened = await call<{ visitorToken: string; resumed: boolean; widget: Face }>('live-chat.visitor.open', { widgetKey: key, pageUrl: location.href.slice(0, 2000), ...(kept === null ? {} : { visitorToken: kept }) });
  if (!opened.ok) {
    console.info(`Chat widget: ${opened.message}`);
    return;
  }
  let token = opened.data.visitorToken;
  store(TOKEN, token);
  const face = opened.data.widget;
  const returning = opened.data.resumed;
  if (design.hideWhenAway && face.away && !face.aiAnswering && !returning) return;
  if ((facts.type === 'whatsapp' || facts.type === 'facebook' || facts.type === 'instagram') && facts.links[facts.type] === null) return;

  const site = document.querySelector('script[data-site-key]')?.getAttribute('data-site-key') ?? '';
  const renew = async (): Promise<boolean> => {
    const again = await call<{ visitorToken: string; widget: Face }>('live-chat.visitor.open', { widgetKey: key, pageUrl: location.href.slice(0, 2000) });
    if (!again.ok) return false;
    token = again.data.visitorToken;
    store(TOKEN, token);
    return true;
  };

  const talk: Talk = {
    async write(body, files, way) {
      const sendIt = async (): Promise<Answer<{ messageId: string; at: string }>> => {
        const uploads: string[] = [];
        for (const attachment of files) {
          const added = await call<{ uploadId: string }>('live-chat.visitor.upload', { widgetKey: key, visitorToken: token, attachment });
          if (!added.ok) return added;
          uploads.push(added.data.uploadId);
        }
        return call('live-chat.visitor.write', { widgetKey: key, visitorToken: token, body, pageUrl: location.href.slice(0, 2000), cameFrom: cameFrom(site), ...(uploads.length ? { uploads } : {}), ...(way === null ? {} : { way }) });
      };
      let sent = await sendIt();
      if (!sent.ok && sent.code === 'unauthenticated' && (await renew())) sent = await sendIt();
      if (sent.ok) return { at: sent.data.at };
      return { error: sent.retryAfterSeconds !== null ? say('Please wait {seconds} seconds and send again.', { seconds: sent.retryAfterSeconds }) : sent.message };
    },
    async details(given, consent, website) {
      const saved = await call<{ saved: true }>('live-chat.visitor.details', {
        widgetKey: key,
        visitorToken: token,
        ...given,
        cameFrom: cameFrom(site),
        ...(consent ? { consent: true, pageUrl: location.href.slice(0, 2000) } : {}),
        ...(website.trim() === '' ? {} : { website: website.slice(0, 500) }),
      });
      return saved.ok ? null : saved.message;
    },
    async read() {
      const read = await call<Chat>('live-chat.visitor.read', { widgetKey: key, visitorToken: token }, { read: true });
      return read.ok ? { ...read.data, ended: read.data.ended === true } : null;
    },
    async file(id) {
      const got = await call<{ contentType: string; contentBase64: string }>('live-chat.visitor.file', { widgetKey: key, visitorToken: token, fileId: id }, { read: true });
      if (!got.ok) return null;
      const bytes = Uint8Array.from(atob(got.data.contentBase64), (c) => c.charCodeAt(0));
      return new Blob([bytes], { type: got.data.contentType });
    },
    async rate(rating) {
      const rated = await call<{ rated: string }>('live-chat.visitor.rate', { widgetKey: key, visitorToken: token, rating });
      return rated.ok ? null : rated.message;
    },
    async restart() {
      await renew();
    },
  };
  const widget = draw(face, facts, design, talk, { storage: key, inlineIn: design.placement === 'inline' ? inlineSpot(script, key) : null });

  const greet = !(design.oncePerVisitor && stored(GREETED) === '1');
  const asked = returning ? (design.returningPrompt ?? design.prompt) : design.prompt;
  const words = asked === null || !design.promptOn ? null : withName(asked, face.visitorName);
  if (greet && words !== null && words !== '' && design.placement === 'sticky') {
    window.setTimeout(() => {
      if (widget.isOpen()) return;
      widget.showPrompt(words);
      store(GREETED, '1');
    }, design.promptDelaySeconds * 1000);
  }
  if (greet && design.autoOpenSeconds !== null && design.placement === 'sticky') {
    window.setTimeout(() => {
      if (widget.isOpen()) return;
      widget.setOpen(true);
      store(GREETED, '1');
    }, design.autoOpenSeconds * 1000);
  }
  if (returning) await widget.refresh();
}

function preview(): void {
  let drawn: Drawn | null = null;
  window.addEventListener('message', (event: MessageEvent) => {
    if (event.source !== window.parent) return;
    const data = event.data as { type?: unknown; widget?: Partial<Face> & { design?: unknown }; chat?: unknown; view?: unknown; device?: unknown; messages?: unknown };
    if (data.type !== PREVIEW || typeof data.widget !== 'object') return;
    const w = data.widget;
    const design = designOf(w.design);
    const face: Face = {
      color: typeof w.color === 'string' && /^#[0-9a-f]{6}$/i.test(w.color) ? w.color : null,
      greeting: typeof w.greeting === 'string' && w.greeting.trim() !== '' ? w.greeting : null,
      preChat: design.contactForm && Array.isArray(w.preChat) ? w.preChat.filter((f): f is Field => f === 'name' || f === 'email' || f === 'phone') : [],
      aiNotice: typeof w.aiNotice === 'string' && w.aiNotice.trim() !== '' ? w.aiNotice : null,
      aiAnswering: w.aiAnswering === true,
      away: w.away === true,
      attachments: design.attachments,
      voiceNotes: design.voiceNotes,
      rating: design.rating,
      visitorName: null,
      consent: design.contactForm && design.consent !== null ? { wording: design.consent.wording, channel: design.consent.channel, required: design.consent.required, ticked: design.consent.ticked } : null,
    };
    const facts = factsOf(data.chat);
    const view = data.view === 'closed' || data.view === 'form' || data.view === 'ended' ? data.view : 'chat';
    const messages = (Array.isArray(data.messages) ? data.messages : [])
      .filter((m): m is Message => typeof m === 'object' && m !== null && typeof (m as Message).body === 'string')
      .map((m) => ({ body: m.body, from: m.from === 'visitor' || m.from === 'ai' || m.from === 'system' ? m.from : ('staff' as const), name: typeof m.name === 'string' ? m.name : null, at: '', buttons: [], files: [] }));
    let chat: Chat = { messages: view === 'chat' || view === 'ended' ? messages : [], typing: false, aiNotice: false, rated: null, ended: view === 'ended', replyBy: facts.type === 'sms-email' ? 'sms' : null };
    const talk: Talk = {
      write: () => Promise.resolve({ at: '' }),
      details: () => Promise.resolve(null),
      read: () => Promise.resolve(chat),
      file: () => Promise.resolve(null),
      rate: (rating) => {
        chat = { ...chat, rated: rating };
        return Promise.resolve(null);
      },
      restart: () => {
        chat = { messages: [], typing: false, aiNotice: false, rated: null, ended: false };
        return Promise.resolve();
      },
    };
    drawn?.remove();
    drawn = draw(face, facts, design, talk, {
      storage: null,
      inert: true,
      chat,
      detailsGiven: view !== 'form' || face.preChat.length === 0,
      inlineIn: design.placement === 'inline' ? document.querySelector('[data-chat-widget="preview"]') : null,
    });
    drawn.host.setAttribute('data-device', data.device === 'mobile' ? 'mobile' : data.device === 'tablet' ? 'tablet' : 'desktop');
    if (view === 'closed') {
      const words = design.promptOn ? (design.prompt ?? design.returningPrompt) : null;
      if (words !== null) drawn.showPrompt(withName(words, null));
    } else drawn.setOpen(true);
  });
  window.parent.postMessage({ type: `${PREVIEW}-ready` }, '*');
}

function start(): void {
  const me = document.currentScript;
  if (!(me instanceof HTMLScriptElement)) return;
  if (me.hasAttribute('data-preview')) return preview();
  const key = me.getAttribute('data-widget-key');
  if (key !== null && key !== '') void live(me, key);
}

start();

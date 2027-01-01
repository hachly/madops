// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { Fragment, createElement as h, useCallback, useEffect, useLayoutEffect, useMemo, useRef, useState, useSyncExternalStore, type ReactNode, type RefObject } from 'react';
import { createPortal } from 'react-dom';
import { createRoot } from 'react-dom/client';
import { ActionBar, Puck, createUsePuck, type Config, type Data } from '@puckeditor/core';
import { isSection, renderSection } from '../src/render/sections.ts';
import { propLabel } from '../src/prop-labels.ts';
import { baseCss } from '../src/render/base-css.ts';
import { INNER_PARTS, lookCss, type InnerLook, type InnerPart, type Look, type Side } from '../src/render/look.ts';

interface PropSpec {
  name: string;
  type: string;
  required: boolean;
  choices?: string[];
  fields?: { name: string; type: string }[];
}
interface ComponentSpec {
  type: string;
  title: string;
  props: PropSpec[];
  children: boolean;
}
interface Part {
  path: string;
  type: string;
  custom: boolean;
  controls: string[];
  labels?: Record<string, string>;
}
interface Init {
  token: string;
  api: string;
  subAccountId: string;
  projectId: string;
  pageId: string;
  mode: 'edit' | 'read-only';
  parts: Part[];
  theme?: 'light' | 'dark';
  pages?: { id: string; name: string; path: string }[];
}
interface SiteNode {
  type: string;
  props?: Record<string, unknown>;
  children?: SiteNode[];
}

const usePuck = createUsePuck();
const LIBRARY = JSON.parse(document.getElementById('library')?.textContent ?? '[]') as ComponentSpec[];
const FORM_BASE = (JSON.parse(document.getElementById('editor-config')?.textContent ?? '{}') as { formBase?: string }).formBase ?? '';
const SITE_KEY = location.hostname.split('.')[0] ?? '';
const ROOT_ZONE = 'root:default-zone';

async function call<T>(init: Init, tool: string, input: Record<string, unknown>, change: boolean): Promise<T> {
  const path = tool.split('.').join('/');
  const headers: Record<string, string> = { accept: 'application/json', authorization: `Bearer ${init.token}`, 'sub-account-id': init.subAccountId };
  let response: Response;
  if (change) {
    headers['content-type'] = 'application/json';
    headers['operation-id'] = crypto.randomUUID();
    response = await fetch(`${init.api}/${path}`, { method: 'POST', headers, body: JSON.stringify(input) });
  } else {
    const query = new URLSearchParams();
    for (const [key, value] of Object.entries(input)) for (const one of Array.isArray(value) ? value : [value]) query.append(key, String(one));
    response = await fetch(`${init.api}/${path}?${query.toString()}`, { headers });
  }
  const body = (await response.json()) as { data?: T; error?: { message: string; fields?: { message: string }[] } };
  if (body.error) throw new Error(body.error.fields?.length && !body.error.fields.some((f) => f.message === body.error?.message) ? body.error.fields.map((f) => f.message).join(' ') : body.error.message);
  return body.data as T;
}

const VIEWPORTS = [
  { width: 1280, height: 'auto' as const, label: 'Desktop', icon: 'Monitor' as const },
  { width: 810, height: 'auto' as const, label: 'Tablet', icon: 'Tablet' as const },
  { width: 390, height: 'auto' as const, label: 'Phone', icon: 'Smartphone' as const },
];
type Width = 'desktop' | 'tablet' | 'phone';
const widthOf = (px: number | '100%'): Width => (px === '100%' || px > 1024 ? 'desktop' : px > 640 ? 'tablet' : 'phone');

const TOKEN_VARS: [string, string, string, string][] = [
  ['colour.primary', 'colour-primary', '#2563eb', 'Main colour'],
  ['colour.accent', 'colour-accent', '#6b7280', 'Accent'],
  ['colour.background', 'colour-background', '#ffffff', 'Background'],
  ['colour.text', 'colour-text', '#1f2937', 'Text'],
  ['colour.button-text', 'colour-button-text', '#ffffff', 'Button text'],
  ['font.heading', 'font-heading', 'system-ui, sans-serif', 'Headline font'],
  ['font.body', 'font-body', 'system-ui, sans-serif', 'Content font'],
  ['radius.button', 'radius-button', '10px', 'Button corners'],
];
let tokens: Record<string, string> = Object.fromEntries(TOKEN_VARS.map(([name, , fallback]) => [name, fallback]));
const tokenListeners = new Set<() => void>();
function setTokens(next: Record<string, string>): void {
  tokens = next;
  for (const listener of tokenListeners) listener();
}
const useTokens = () =>
  useSyncExternalStore(
    (listener) => {
      tokenListeners.add(listener);
      return () => tokenListeners.delete(listener);
    },
    () => tokens,
  );
const tokensCss = (t: Record<string, string>) => baseCss(t);

const MADE = 'pk-';
let counter = 0;
const madeId = () => `${MADE}${Date.now().toString(36)}${(counter++).toString(36)}`;

function toPuck(nodes: readonly SiteNode[], holders: ReadonlySet<string>): Data['content'] {
  return nodes.map((node) => {
    const props: Record<string, unknown> = { ...(node.props ?? {}) };
    if (typeof props['id'] !== 'string') props['id'] = madeId();
    if (holders.has(node.type)) props['children'] = toPuck(node.children ?? [], holders);
    return { type: node.type, props } as Data['content'][number];
  });
}

function fromPuck(items: readonly { type: string; props: Record<string, unknown> }[], holders: ReadonlySet<string>): SiteNode[] {
  return items.map((item) => {
    const { id, children, ...rest } = item.props;
    const props: Record<string, unknown> = { ...rest };
    if (typeof id === 'string' && !id.startsWith(MADE)) props['id'] = id;
    for (const [key, value] of Object.entries(props)) if (value === undefined || value === '') delete props[key];
    const node: SiteNode = { type: item.type, props };
    if (holders.has(item.type)) node.children = fromPuck((children ?? []) as { type: string; props: Record<string, unknown> }[], holders);
    return node;
  });
}

function layerName(item: { type: string; props: Record<string, unknown> }): string | null {
  const own = (p: Record<string, unknown>) => ['text', 'headline', 'title', 'heading'].map((k) => p[k]).find((v): v is string => typeof v === 'string' && v.trim() !== '');
  const heading = (items: unknown): string | undefined => {
    for (const child of Array.isArray(items) ? (items as { type: string; props: Record<string, unknown> }[]) : []) {
      const found = child.type === 'heading' ? own(child.props) : heading(child.props['children']);
      if (found !== undefined) return found;
    }
    return undefined;
  };
  const id = item.props['id'];
  const words = own(item.props) ?? heading(item.props['children']) ?? (typeof id === 'string' && !id.startsWith(MADE) ? id : undefined);
  return words === undefined ? null : words.replace(/\s+/g, ' ').trim().slice(0, 48);
}

function NamedOutline() {
  const box = useRef<HTMLDivElement | null>(null);
  const getItemById = usePuck((s) => s.getItemById);
  usePuck((s) => s.appState.data);
  useLayoutEffect(() => {
    const outline = box.current;
    if (!outline) return;
    const name = () => {
      for (const row of outline.querySelectorAll<HTMLElement>('[data-puck-layer-tree-id]')) {
        const label = row.querySelector<HTMLElement>('[class*="Layer-name"]');
        const item = getItemById(row.dataset['puckLayerTreeId'] ?? '') as { type: string; props: Record<string, unknown> } | undefined;
        if (!label || !item) continue;
        const type = label.dataset['type'] ?? label.textContent ?? '';
        label.dataset['type'] = type;
        const words = layerName(item);
        const text = words === null ? type : `${type} · ${words}`;
        if (label.textContent !== text) label.textContent = text;
      }
    };
    name();
    const watch = new MutationObserver(name);
    watch.observe(outline, { childList: true, subtree: true });
    return () => watch.disconnect();
  });
  return h('div', { ref: box }, h(Puck.Outline));
}

interface FormChoice {
  label: string;
  value: string;
}

const STYLE_PROPS = new Set(['look', 'tone', 'layout', 'columns', 'side', 'align', 'colour', 'background', 'padding', 'width', 'height', 'gap', 'font', 'variant', 'spacing', 'level', 'breakpoints', 'visibleWhen']);

function ColourField({ value, onChange, label }: { value: unknown; onChange: (v: unknown) => void; label: string }) {
  const t = useTokens();
  const token = typeof value === 'object' && value !== null && typeof (value as { token?: unknown }).token === 'string' ? (value as { token: string }).token : null;
  const text = typeof value === 'string' ? value : '';
  const shown = token ? (t[token] ?? '') : text;
  return h(
    'div',
    { className: 'ed-field' },
    h('span', null, label),
    h(
      'div',
      { className: 'ed-swatches' },
      ...TOKEN_VARS.filter(([name]) => name.startsWith('colour.')).map(([name, , , words]) => h('button', { key: name, type: 'button', title: words, 'aria-label': words, 'aria-pressed': token === name, className: 'ed-swatch', style: { background: t[name] ?? '' }, onClick: () => onChange({ token: name }) })),
      h('input', { type: 'color', 'aria-label': `${label}: pick`, value: /^#[0-9a-f]{6}$/i.test(shown) ? shown : '#000000', onChange: (e: { target: HTMLInputElement }) => onChange(e.target.value) }),
    ),
    h('input', { 'aria-label': label, value: token ? '' : text, placeholder: token ? (TOKEN_VARS.find(([name]) => name === token)?.[3] ?? token) : 'Theme', onChange: (e: { target: HTMLInputElement }) => onChange(e.target.value || undefined) }),
  );
}

const FONT_CHOICES: [string, string][] = [
  ['Modern sans', 'ui-sans-serif, system-ui, -apple-system, Segoe UI, Roboto, sans-serif'],
  ['Classic serif', 'Georgia, Times New Roman, serif'],
  ['Elegant serif', 'ui-serif, New York, Charter, Georgia, serif'],
  ['Rounded', 'ui-rounded, SF Pro Rounded, Nunito, system-ui, sans-serif'],
  ['Typewriter', 'ui-monospace, SF Mono, Menlo, monospace'],
];
function FontField({ value, onChange, label }: { value: unknown; onChange: (v: unknown) => void; label: string }) {
  const token = typeof value === 'object' && value !== null && typeof (value as { token?: unknown }).token === 'string' ? (value as { token: string }).token : '';
  const text = typeof value === 'string' ? value : '';
  const current = token ? `token:${token}` : text;
  return h(
    'label',
    { className: 'ed-field' },
    h('span', null, label),
    h(
      'select',
      { value: current, onChange: (e: { target: HTMLSelectElement }) => { const v = e.target.value; onChange(v === '' ? undefined : v.startsWith('token:') ? { token: v.slice(6) } : v); } },
      h('option', { value: '' }, 'Theme'),
      h('option', { value: 'token:font.heading' }, 'Site headline font'),
      h('option', { value: 'token:font.body' }, 'Site content font'),
      ...FONT_CHOICES.map(([words, stack]) => h('option', { key: stack, value: stack }, words)),
      text && !FONT_CHOICES.some(([, stack]) => stack === text) ? h('option', { value: text }, text) : null,
    ),
  );
}

interface InnerPick {
  id: string;
  props: string[];
  label: string;
  part?: InnerPart;
}
let innerPick: InnerPick | null = null;
const pickListeners = new Set<() => void>();
const setInnerPick = (next: InnerPick | null) => {
  innerPick = next;
  for (const listener of pickListeners) listener();
};
const useInnerPick = () =>
  useSyncExternalStore(
    (listener) => {
      pickListeners.add(listener);
      return () => pickListeners.delete(listener);
    },
    () => innerPick,
  );

function pickOf(id: string, path: (string | number)[]): InnerPick {
  const top = String(path[0] ?? '');
  if (path.length > 1) return { id, props: [top], label: propLabel(top) };
  if (/Text$|Href$/.test(top)) {
    const stem = top.replace(/(Text|Href)$/, '');
    const part: { part?: InnerPart } = stem === 'button' || stem === 'secondary' ? { part: stem } : {};
    return { id, props: [`${stem}Text`, `${stem}Href`], label: stem === 'button' ? 'Button' : stem === 'secondary' ? 'Second button' : propLabel(stem), ...part };
  }
  if (top === 'image') return { id, props: ['image', 'imageAlt'], label: 'Picture', part: 'image' };
  return { id, props: [top], label: propLabel(top) };
}

const partInfo = new Map<string, { type: string; props: Record<string, unknown> }>();

let sitePages: { id: string; name: string; path: string }[] = [];

const pictures: { upload: ((file: File) => Promise<string>) | null; library: ((query: string) => Promise<{ name: string; url: string }[]>) | null } = { upload: null, library: null };

function LinkField({ value, onChange, label }: { value: unknown; onChange: (v: unknown) => void; label: string }) {
  const v = typeof value === 'string' ? value : '';
  const kind = v === '#next' ? 'next' : v.startsWith('tel:') ? 'phone' : v.startsWith('mailto:') ? 'email' : v.startsWith('#') ? 'section' : v.startsWith('/') ? 'page' : v === '' ? 'none' : 'web';
  const [chosen, setChosen] = useState(kind);
  const shown = chosen;
  const set = (next: string) => onChange(next === '' ? undefined : next);
  return h(
    'div',
    { className: 'ed-field ed-link' },
    h('span', null, label),
    h(
      'select',
      { 'aria-label': `${label}: leads to`, value: shown, onChange: (e: { target: HTMLSelectElement }) => { const k = e.target.value; setChosen(k); if (k === 'next') set('#next'); else if (k === 'none') set(''); else if (k === 'page') set(sitePages[0]?.path ?? '/'); else set(''); } },
      h('option', { value: 'none' }, 'Nowhere yet'),
      h('option', { value: 'page' }, 'A page of this site'),
      h('option', { value: 'next' }, 'The next funnel step'),
      h('option', { value: 'section' }, 'A section of this page'),
      h('option', { value: 'web' }, 'A web address'),
      h('option', { value: 'phone' }, 'A phone number'),
      h('option', { value: 'email' }, 'An email address'),
    ),
    shown === 'page'
      ? h('select', { 'aria-label': `${label}: page`, value: v, onChange: (e: { target: HTMLSelectElement }) => set(e.target.value) }, ...sitePages.map((p) => h('option', { key: p.id, value: p.path }, `${p.name} (${p.path})`)))
      : shown === 'section'
        ? h('input', { 'aria-label': `${label}: section id`, placeholder: 'faq, pricing, signup…', value: v.replace(/^#/, ''), onChange: (e: { target: HTMLInputElement }) => set(e.target.value.trim() ? `#${e.target.value.trim().replace(/^#/, '')}` : '') })
        : shown === 'phone'
          ? h('input', { type: 'tel', 'aria-label': `${label}: phone`, placeholder: '+44 20 7946 0000', value: v.replace(/^tel:/, ''), onChange: (e: { target: HTMLInputElement }) => set(e.target.value.trim() ? `tel:${e.target.value.replace(/[^0-9+]/g, '')}` : '') })
          : shown === 'email'
            ? h('input', { type: 'email', 'aria-label': `${label}: email`, placeholder: 'hello@yourbusiness.com', value: v.replace(/^mailto:/, ''), onChange: (e: { target: HTMLInputElement }) => set(e.target.value.trim() ? `mailto:${e.target.value.trim()}` : '') })
            : shown === 'web'
              ? h('input', { type: 'url', 'aria-label': `${label}: web address`, placeholder: 'https://', value: v, onChange: (e: { target: HTMLInputElement }) => set(e.target.value.trim()) })
              : null,
  );
}

function ImageField({ value, onChange, label }: { value: unknown; onChange: (v: unknown) => void; label: string }) {
  const v = typeof value === 'string' ? value : '';
  const [busy, setBusy] = useState<string | null>(null);
  const [library, setLibrary] = useState<{ name: string; url: string }[] | null>(null);
  const [query, setQuery] = useState('');
  const file = useRef<HTMLInputElement | null>(null);
  const load = (q: string) => {
    if (!pictures.library) return;
    setBusy('Loading the media library…');
    pictures.library(q).then((found) => (setLibrary(found), setBusy(null)), (error: unknown) => setBusy(error instanceof Error ? error.message : 'The media library did not load.'));
  };
  return h(
    'div',
    { className: 'ed-field ed-image' },
    h('span', null, label),
    v ? h('img', { className: 'ed-image-shown', src: v.startsWith('/assets/') ? undefined : v, alt: '' }) : h('div', { className: 'ed-image-none' }, 'No picture'),
    h(
      'div',
      { className: 'ed-image-actions' },
      h('button', { type: 'button', onClick: () => file.current?.click(), disabled: !pictures.upload }, 'Upload'),
      h('button', { type: 'button', onClick: () => (library ? setLibrary(null) : load('')), disabled: !pictures.library }, library ? 'Close library' : 'Media library'),
      v ? h('button', { type: 'button', onClick: () => onChange(undefined) }, 'Remove') : null,
    ),
    h('input', {
      ref: file,
      type: 'file',
      accept: 'image/png,image/jpeg,image/webp,image/gif,image/svg+xml',
      hidden: true,
      onChange: (e: { target: HTMLInputElement }) => {
        const picked = e.target.files?.[0];
        e.target.value = '';
        if (!picked || !pictures.upload) return;
        if (picked.size > 5_000_000) return setBusy('A picture is at most 5 MB.');
        setBusy('Uploading…');
        pictures.upload(picked).then((path) => (onChange(path), setBusy(null)), (error: unknown) => setBusy(error instanceof Error ? error.message : 'The picture did not upload.'));
      },
    }),
    busy ? h('p', { className: 'ed-hint' }, busy) : null,
    library
      ? h(
          'div',
          { className: 'ed-library' },
          h('input', { placeholder: 'Search pictures', value: query, onChange: (e: { target: HTMLInputElement }) => setQuery(e.target.value), onKeyDown: (e: { key: string }) => e.key === 'Enter' && load(query) }),
          library.length === 0 ? h('p', { className: 'ed-hint' }, 'No pictures in the media library yet.') : null,
          h('div', { className: 'ed-library-grid' }, ...library.map((pic) => h('button', { key: pic.url, type: 'button', title: pic.name, onClick: () => (onChange(pic.url), setLibrary(null)) }, h('img', { src: pic.url, alt: pic.name, loading: 'lazy' })))),
        )
      : null,
    h('input', { 'aria-label': `${label}: address`, placeholder: 'https:// or /assets/…', value: v, onChange: (e: { target: HTMLInputElement }) => onChange(e.target.value.trim() || undefined) }),
  );
}

function LookField({ value, onChange }: { value: unknown; onChange: (v: unknown) => void }) {
  const whole: Look = typeof value === 'object' && value !== null ? value : {};
  const selectedId = usePuck((s) => (s.selectedItem?.props as Record<string, unknown> | undefined)?.['id']);
  const pick = useInnerPick();
  const part = pick && pick.id === selectedId ? pick.part : undefined;
  if (!part) return h(LookBox, { key: `${String(selectedId)}:whole`, look: whole, onChange, selectedId, part: undefined });
  const onPart = (next: unknown) => {
    const parts: Record<string, unknown> = { ...whole.parts, [part]: next };
    if (next === undefined) delete parts[part];
    const rest: Record<string, unknown> = { ...whole, parts };
    if (Object.keys(parts).length === 0) delete rest['parts'];
    onChange(Object.keys(rest).length > 0 ? rest : undefined);
  };
  return h(LookBox, { key: `${String(selectedId)}:${part}`, look: whole.parts?.[part] ?? {}, onChange: onPart, selectedId, part });
}

function LookBox({ look, onChange, selectedId, part }: { look: InnerLook; onChange: (v: unknown) => void; selectedId: unknown; part: InnerPart | undefined }) {
  const set = (patch: { [K in keyof InnerLook]?: InnerLook[K] | undefined }) => {
    const next: Record<string, unknown> = { ...look, ...patch };
    for (const [k, v] of Object.entries(next)) if (v === undefined) delete next[k];
    onChange(Object.keys(next).length > 0 ? next : undefined);
  };
  const num = (v: string) => (v.trim() === '' ? undefined : Number(v));
  const [lineText, setLineText] = useState(look.lineHeight === undefined ? '' : String(look.lineHeight));
  const [sizeText, setSizeText] = useState(look.fontSize === undefined ? '' : String(look.fontSize));
  const drawn = (key: 'padding' | 'margin'): [Side, Side, Side, Side] => {
    const frame = document.getElementById('preview-frame');
    const id = typeof selectedId === 'string' ? selectedId.replace(/[^A-Za-z0-9_-]/g, '') : '';
    if (!(frame instanceof HTMLIFrameElement) || !frame.contentWindow || !id) return [null, null, null, null];
    const el = frame.contentDocument?.querySelector(`.ed-p-${id}${part ? ` .${INNER_PARTS[part]}` : ''}`);
    if (!el) return [null, null, null, null];
    const cs = frame.contentWindow.getComputedStyle(el);
    const at = (side: string): Side => (parseFloat(cs.getPropertyValue(`${key}-${side}`)) === 0 ? 0 : null);
    return [at('top'), at('right'), at('bottom'), at('left')];
  };
  const drawnColour = (prop: 'background-color' | 'color'): string => {
    const frame = document.getElementById('preview-frame');
    const id = typeof selectedId === 'string' ? selectedId.replace(/[^A-Za-z0-9_-]/g, '') : '';
    if (!(frame instanceof HTMLIFrameElement) || !frame.contentWindow || !id) return '#ffffff';
    const el = frame.contentDocument?.querySelector(`.ed-p-${id}${part ? ` .${INNER_PARTS[part]}` : ''}`);
    const rgb = el ? /^rgba?\((\d+), (\d+), (\d+)(?:, ([\d.]+))?\)$/.exec(frame.contentWindow.getComputedStyle(el).getPropertyValue(prop)) : null;
    if (!rgb || rgb[4] === '0') return '#ffffff';
    return `#${[rgb[1], rgb[2], rgb[3]].map((n) => Number(n).toString(16).padStart(2, '0')).join('')}`;
  };
  const side = (key: 'padding' | 'margin', i: number, label: string) =>
    h('input', {
      key: `${key}${i}`,
      className: `ed-box-in ed-box-${['t', 'r', 'b', 'l'][i] ?? 't'}`,
      'aria-label': `${key === 'padding' ? 'Space inside' : 'Space around'}, ${label}`,
      inputMode: 'numeric',
      value: String(look[key]?.[i] ?? ''),
      placeholder: drawn(key)[i] === 0 ? '0' : 'auto',
      onChange: (e: { target: HTMLInputElement }) => {
        const n = num(e.target.value);
        const [t = null, r = null, b = null, l = null] = look[key] ?? drawn(key);
        const now: [Side, Side, Side, Side] = [t, r, b, l];
        now[i] = n !== undefined && Number.isFinite(n) ? n : null;
        set({ [key]: now.every((x) => x === null) ? undefined : now });
      },
    });
  const labels = ['top', 'right', 'bottom', 'left'];
  return h(
    'div',
    { className: 'ed-field ed-look' },
    h('span', null, 'Spacing'),
    h('div', { className: 'ed-box ed-box-margin' }, h('em', null, 'Around'), ...labels.map((l, i) => side('margin', i, l)), h('div', { className: 'ed-box ed-box-padding' }, h('em', null, 'Inside'), ...labels.map((l, i) => side('padding', i, l)), h('div', { className: 'ed-box-core' }))),
    h(
      'div',
      { className: 'ed-look-row' },
      h('label', null, 'Border', h('input', { inputMode: 'numeric', 'aria-label': 'Border width', value: look.border ? String(look.border.width) : '', placeholder: '0', onChange: (e: { target: HTMLInputElement }) => { const w = num(e.target.value); set({ border: w ? { width: w, style: look.border?.style ?? 'solid', ...(look.border?.colour ? { colour: look.border.colour } : {}) } : undefined }); } })),
      h('label', null, 'Style', h('select', { value: look.border?.style ?? 'solid', disabled: !look.border, onChange: (e: { target: HTMLSelectElement }) => look.border && set({ border: { ...look.border, style: e.target.value as 'solid' } }) }, h('option', { value: 'solid' }, 'Solid'), h('option', { value: 'dashed' }, 'Dashed'), h('option', { value: 'dotted' }, 'Dotted'))),
      h('label', null, 'Colour', h('input', { type: 'color', disabled: !look.border, value: typeof look.border?.colour === 'string' ? look.border.colour : '#d0d5dd', onChange: (e: { target: HTMLInputElement }) => look.border && set({ border: { ...look.border, colour: e.target.value } }) })),
    ),
    h(
      'div',
      { className: 'ed-look-row' },
      h('label', null, 'Corners', h('input', { inputMode: 'numeric', 'aria-label': 'Corner radius', value: look.radius === undefined ? '' : String(look.radius), placeholder: '0', onChange: (e: { target: HTMLInputElement }) => set({ radius: num(e.target.value) }) })),
      h('label', null, 'Line height', h('input', { inputMode: 'decimal', 'aria-label': 'Line height', value: lineText, placeholder: '1.5', onChange: (e: { target: HTMLInputElement }) => {
        setLineText(e.target.value);
        const n = num(e.target.value);
        if (n === undefined || (Number.isFinite(n) && n >= 0.8 && n <= 3)) set({ lineHeight: n });
      } })),
    ),
    part
      ? h(
          'div',
          { className: 'ed-look-row' },
          h('label', null, 'Fill', h('input', { type: 'color', 'aria-label': 'Fill colour', value: typeof look.background === 'string' ? look.background : drawnColour('background-color'), onChange: (e: { target: HTMLInputElement }) => set({ background: e.target.value }) })),
          part === 'image' ? null : h('label', null, 'Words', h('input', { type: 'color', 'aria-label': 'Words colour', value: typeof look.colour === 'string' ? look.colour : drawnColour('color'), onChange: (e: { target: HTMLInputElement }) => set({ colour: e.target.value }) })),
          part === 'image' ? null : h('label', null, 'Size', h('input', { inputMode: 'numeric', 'aria-label': 'Words size', value: sizeText, placeholder: 'auto', onChange: (e: { target: HTMLInputElement }) => {
            setSizeText(e.target.value);
            const n = num(e.target.value);
            if (n === undefined || (Number.isFinite(n) && n >= 8 && n <= 200)) set({ fontSize: n });
          } })),
          look.background !== undefined || look.colour !== undefined ? h('button', { className: 'ed-link-btn', onClick: () => set({ background: undefined, colour: undefined }) }, 'Reset colours') : null,
        )
      : null,
  );
}

function field(prop: PropSpec, forms: readonly FormChoice[]): Record<string, unknown> {
  if (prop.name === 'formId') return { type: 'select', label: 'Form', options: [{ label: 'Choose a form', value: '' }, ...forms] };
  switch (prop.type) {
    case 'rich-text':
    case 'html':
      return { type: 'textarea', label: propLabel(prop.name) };
    case 'number':
      return { type: 'number', label: propLabel(prop.name), min: 0, max: 10000 };
    case 'url':
      return { type: 'custom', label: propLabel(prop.name), render: ({ value, onChange }: { value: unknown; onChange: (v: unknown) => void }) => h(LinkField, { value, onChange, label: propLabel(prop.name) }) };
    case 'image':
      return { type: 'custom', label: propLabel(prop.name), render: ({ value, onChange }: { value: unknown; onChange: (v: unknown) => void }) => h(ImageField, { value, onChange, label: propLabel(prop.name) }) };
    case 'colour':
      return { type: 'custom', label: propLabel(prop.name), render: ({ value, onChange }: { value: unknown; onChange: (v: unknown) => void }) => h(ColourField, { value, onChange, label: propLabel(prop.name) }) };
    case 'font':
      return { type: 'custom', label: propLabel(prop.name), render: ({ value, onChange }: { value: unknown; onChange: (v: unknown) => void }) => h(FontField, { value, onChange, label: propLabel(prop.name) }) };
    case 'boolean':
      return { type: 'radio', label: propLabel(prop.name), options: [{ label: 'Yes', value: true }, { label: 'No', value: false }] };
    case 'choice':
      return { type: 'select', label: propLabel(prop.name), options: [{ label: '—', value: '' }, ...(prop.choices ?? []).map((c) => ({ label: c, value: c }))] };
    case 'list': {
      const fields = prop.fields ?? [{ name: 'label', type: 'text' }, { name: 'href', type: 'url' }];
      return {
        type: 'array',
        label: propLabel(prop.name),
        getItemSummary: (item: Record<string, unknown>) => ['title', 'name', 'question', 'label', 'value'].map((k) => item[k]).find((v): v is string | number => typeof v === 'string' || typeof v === 'number')?.toString() ?? 'Item',
        arrayFields: Object.fromEntries(fields.map((f) => [f.name, { label: propLabel(f.name), type: f.name === 'text' || f.name === 'answer' || f.name === 'quote' || f.name === 'features' ? 'textarea' : 'text' }])),
      };
    }
    default:
      return { type: 'text', label: propLabel(prop.name) };
  }
}

function BreakpointField({ value, onChange, keys }: { value: unknown; onChange: (v: unknown) => void; keys: readonly PropSpec[] }) {
  const width = widthOf(usePuck((s) => s.appState.ui.viewports.current.width));
  const bp = (value ?? {}) as Record<string, Record<string, unknown>>;
  if (width === 'desktop') return h('p', { className: 'ed-hint' }, 'Desktop is the base. Switch the canvas to tablet or phone to change this part there only.');
  const here = bp[width] ?? {};
  const set = (key: string, v: unknown) => {
    const next = { ...here, [key]: v };
    if (v === '' || v === undefined) delete next[key];
    const all = { ...bp, [width]: next };
    if (Object.keys(next).length === 0) delete all[width];
    onChange(Object.keys(all).length ? all : undefined);
  };
  return h(
    'div',
    { className: 'ed-bp' },
    h('p', { className: 'ed-hint' }, `On ${width === 'tablet' ? 'tablets' : 'phones'} only`),
    keys.length === 0 ? h('p', { className: 'ed-hint' }, 'This part has no settings that change by screen size.') : null,
    ...keys.map((prop) =>
      h(
        'label',
        { key: prop.name, className: 'ed-row' },
        h('span', null, prop.name),
        prop.choices
          ? h('select', { value: typeof here[prop.name] === 'string' ? (here[prop.name] as string) : '', onChange: (e: { target: HTMLSelectElement }) => set(prop.name, e.target.value) }, h('option', { value: '' }, 'As desktop'), ...prop.choices.map((c) => h('option', { key: c, value: c }, c)))
          : h('input', { type: prop.type === 'number' ? 'number' : 'text', value: here[prop.name] === undefined ? '' : String(here[prop.name]), onChange: (e: { target: HTMLInputElement }) => set(prop.name, prop.type === 'number' ? (e.target.value === '' ? '' : Number(e.target.value)) : e.target.value) }),
      ),
    ),
  );
}

function ShowOnField({ value, onChange }: { value: unknown; onChange: (v: unknown) => void }) {
  const devices = ((value ?? {}) as { devices?: string[] }).devices ?? ['desktop', 'tablet', 'phone'];
  const toggle = (d: string) => {
    const next = devices.includes(d) ? devices.filter((x) => x !== d) : [...devices, d];
    onChange(next.length === 3 || next.length === 0 ? undefined : { ...(value as object), devices: next });
  };
  return h('div', { className: 'ed-show' }, ...['desktop', 'tablet', 'phone'].map((d) => h('label', { key: d }, h('input', { type: 'checkbox', checked: devices.includes(d), onChange: () => toggle(d) }), d)));
}

const str = (value: unknown) => (typeof value === 'string' ? value : '');
const colour = (value: unknown) =>
  typeof value === 'string' && /^#[0-9a-f]{3,8}$/i.test(value)
    ? value
    : typeof value === 'object' && value !== null && typeof (value as { token?: unknown }).token === 'string' && /^colour\.[a-z-]+$/.test((value as { token: string }).token)
      ? `var(--${(value as { token: string }).token.replace('.', '-')})`
      : undefined;
const linksInEditor = {
  href: (value: unknown) => (typeof value === 'string' && value.trim() !== '' ? '#' : undefined),
  image: (value: unknown) => (typeof value === 'string' && /^(https?:\/\/|data:image\/)/.test(value.trim()) ? value.trim() : undefined),
};

const fitHeight = (height: number) => Math.min(Math.max(Math.round(height), 0), 5000);

function Framed({ src, minHeight, title }: { src: string; minHeight: number; title: string }) {
  const frame = useRef<HTMLIFrameElement | null>(null);
  const [height, setHeight] = useState<number | null>(null);
  useEffect(() => {
    const view = frame.current?.ownerDocument.defaultView;
    if (!view) return;
    const onMessage = (event: MessageEvent<unknown>) => {
      if (event.source === null || event.source !== frame.current?.contentWindow) return;
      const d = event.data as { type?: unknown; height?: unknown } | null;
      if (d?.type === 'ps-height' && typeof d.height === 'number' && Number.isFinite(d.height) && d.height > 0) setHeight(fitHeight(d.height));
    };
    view.addEventListener('message', onMessage);
    return () => view.removeEventListener('message', onMessage);
  }, [src]);
  return h('iframe', {
    ref: frame,
    src,
    title,
    loading: 'lazy',
    referrerPolicy: 'strict-origin',
    sandbox: 'allow-scripts allow-same-origin allow-forms',
    style: { width: '100%', ...(height === null ? { minHeight } : { height }), border: 0, display: 'block', pointerEvents: 'none', background: '#fff' },
  });
}

const framed = (src: string, minHeight: number, title: string): ReactNode => h(Framed, { src, minHeight, title });

function partCss(cls: string, props: Record<string, unknown>): string {
  const rules = (p: Record<string, unknown>) => {
    const out: string[] = [];
    if (colour(p['background'])) out.push(`background:${colour(p['background']) ?? ''}`);
    if (p['align'] === 'left' || p['align'] === 'center' || p['align'] === 'right') out.push(`text-align:${p['align']}`);
    if (typeof p['padding'] === 'number') out.push(`padding-top:${p['padding']}px;padding-bottom:${p['padding']}px`);
    return out.map((r) => r.replace(/;/g, ' !important;') + ' !important').join(';');
  };
  const css: string[] = [];
  for (const rule of lookCss(cls, props['look'])) css.push(rule);
  const bp = (props['breakpoints'] ?? {}) as { tablet?: Record<string, unknown>; phone?: Record<string, unknown> };
  if (bp.tablet && rules(bp.tablet)) css.push(`@media (max-width:1024px){.${cls}{${rules(bp.tablet)}}}`);
  if (bp.phone && rules(bp.phone)) css.push(`@media (max-width:640px){.${cls}{${rules(bp.phone)}}}`);
  const devices = ((props['visibleWhen'] ?? {}) as { devices?: string[] }).devices;
  if (devices && devices.length < 3) {
    if (!devices.includes('desktop')) css.push(`@media (min-width:1025px){.${cls}{opacity:.3}}`);
    if (!devices.includes('tablet')) css.push(`@media (min-width:641px) and (max-width:1024px){.${cls}{opacity:.3}}`);
    if (!devices.includes('phone')) css.push(`@media (max-width:640px){.${cls}{opacity:.3}}`);
  }
  return css.join('\n');
}

interface TextAt {
  path: (string | number)[];
  paragraph: number | null;
}

const NOT_WORDS = /href$|src$|^image$|^logo$|^avatar$|^link$|^id$|^formId$/;

function textAt(props: Record<string, unknown>, shown: string): TextAt | null {
  const want = shown.trim();
  if (want === '') return null;
  const found: TextAt[] = [];
  const visit = (value: unknown, path: (string | number)[]) => {
    const key = path[path.length - 1];
    if (typeof value === 'string') {
      if (typeof key === 'string' && NOT_WORDS.test(key)) return;
      if (value.trim() === want) found.unshift({ path, paragraph: null });
      else {
        const index = value.split(/\n\s*\n/).findIndex((part) => part.trim() === want);
        if (index >= 0) found.push({ path, paragraph: index });
      }
    } else if (Array.isArray(value)) value.forEach((item, i) => visit(item, [...path, i]));
    else if (value !== null && typeof value === 'object' && path.length < 3) for (const [k, v] of Object.entries(value)) visit(v, [...path, k]);
  };
  for (const [k, v] of Object.entries(props)) if (k !== 'puck' && k !== 'children' && k !== 'breakpoints') visit(v, [k]);
  return found[0] ?? null;
}

function withText(props: Record<string, unknown>, at: TextAt, text: string): Record<string, unknown> {
  const next = structuredClone(props);
  let holder: Record<string | number, unknown> = next;
  for (const key of at.path.slice(0, -1)) holder = holder[key] as Record<string | number, unknown>;
  const last = at.path[at.path.length - 1] as string | number;
  const value = holder[last];
  const old = typeof value === 'string' ? value : '';
  if (at.paragraph === null) holder[last] = text;
  else {
    const parts = old.split(/\n\s*\n/);
    parts[at.paragraph] = text;
    holder[last] = parts.join('\n\n');
  }
  return next;
}

const wordEditors = new Map<string, (el: HTMLElement) => boolean>();
const heardIn = new WeakSet<Document>();

function wordsAt(part: Element, x: number, y: number): HTMLElement | null {
  let best: HTMLElement | null = null;
  let area = Infinity;
  for (const el of part.querySelectorAll<HTMLElement>('*')) {
    if (el.children.length > 0 || (el.textContent ?? '').trim() === '') continue;
    const r = el.getBoundingClientRect();
    if (x < r.left || x > r.right || y < r.top || y > r.bottom || r.width * r.height >= area) continue;
    best = el;
    area = r.width * r.height;
  }
  return best;
}

function listenForWords(doc: Document): void {
  if (heardIn.has(doc)) return;
  heardIn.add(doc);
  doc.addEventListener(
    'click',
    (event) => {
      const parts = doc.elementsFromPoint(event.clientX, event.clientY).flatMap((e) => [...e.querySelectorAll<HTMLElement>(':scope > [data-ps-words]')]);
      for (const part of parts) {
        const id = part.dataset['psWords'] ?? '';
        const info = partInfo.get(id);
        if (!info || !isSection(info.type)) continue;
        const picture = [...part.querySelectorAll('img')].find((img) => {
          const box = img.getBoundingClientRect();
          return event.clientX >= box.left && event.clientX <= box.right && event.clientY >= box.top && event.clientY <= box.bottom;
        });
        if (picture) {
          const src = picture.getAttribute('src') ?? '';
          const prop = Object.entries(info.props).find(([, v]) => typeof v === 'string' && v !== '' && (src === v || src.endsWith(v)))?.[0];
          if (prop) return setInnerPick(pickOf(id, [prop]));
        }
        const el = wordsAt(part, event.clientX, event.clientY);
        const at = el ? textAt(info.props, el.textContent ?? '') : null;
        return setInnerPick(at ? pickOf(id, at.path) : null);
      }
    },
    true,
  );
  doc.addEventListener(
    'dblclick',
    (event) => {
      const parts = doc.elementsFromPoint(event.clientX, event.clientY).flatMap((e) => [...e.querySelectorAll<HTMLElement>(':scope > [data-ps-words]')]);
      for (const part of parts) {
        const el = wordsAt(part, event.clientX, event.clientY);
        const edit = wordEditors.get(part.dataset['psWords'] ?? '');
        if (el && edit?.(el)) {
          event.preventDefault();
          event.stopPropagation();
          return;
        }
      }
    },
    true,
  );
}

function InlineWords({ id, props, children }: { id: string; props: Record<string, unknown>; children: ReactNode }) {
  const dispatch = usePuck((s) => s.dispatch);
  const getItemById = usePuck((s) => s.getItemById);
  const getSelectorForId = usePuck((s) => s.getSelectorForId);
  const [round, setRound] = useState(0);
  const box = useRef<HTMLDivElement | null>(null);
  const start = (el: HTMLElement): boolean => {
    const before = el.textContent ?? '';
    const at = textAt(props, before);
    if (at === null || el.isContentEditable) return false;
    el.setAttribute('contenteditable', 'plaintext-only');
    el.style.pointerEvents = 'auto';
    el.style.outline = '2px solid #2563eb';
    el.focus();
    el.ownerDocument.getSelection()?.selectAllChildren(el);
    const finish = (keep: boolean) => {
      el.removeEventListener('blur', onBlur);
      el.removeEventListener('keydown', onKey, true);
      el.removeAttribute('contenteditable');
      const text = (el.textContent ?? '').replace(/\s+/g, ' ').trim();
      const item = getItemById(id);
      const selector = getSelectorForId(id);
      if (keep && text !== '' && text !== before.trim() && item && selector) {
        dispatch({ type: 'replace', destinationIndex: selector.index, destinationZone: selector.zone, data: { ...item, props: { ...withText(item.props as Record<string, unknown>, at, text), id } } });
      }
      setRound((n) => n + 1);
    };
    const onBlur = () => finish(true);
    const onKey = (key: KeyboardEvent) => {
      key.stopPropagation();
      if (key.key === 'Enter' && !key.shiftKey) {
        key.preventDefault();
        el.blur();
      } else if (key.key === 'Escape') {
        key.preventDefault();
        el.removeEventListener('blur', onBlur);
        finish(false);
      }
    };
    el.addEventListener('blur', onBlur);
    el.addEventListener('keydown', onKey, true);
    return true;
  };
  useEffect(() => {
    if (box.current) listenForWords(box.current.ownerDocument);
    wordEditors.set(id, start);
    return () => void wordEditors.delete(id);
  });
  return h('div', { key: round, ref: box, 'data-ps-words': id, style: { display: 'contents' } }, children);
}

let componentsSource: string | null = null;
let componentParts: Part[] = [];
const componentsHeard = new Set<() => void>();

async function loadComponents(init: Init): Promise<void> {
  try {
    const read = await call<{ module: string; components: { name: string; controls: { name: string; label: string }[] }[] }>(init, 'sites.editor.components', { projectId: init.projectId }, false);
    componentParts = read.components.map((c) => ({ path: '', type: `custom/${c.name}`, custom: true, controls: c.controls.map((x) => x.name), labels: Object.fromEntries(c.controls.map((x) => [x.name, x.label])) }));
    componentsSource = read.module === '' ? null : read.module;
  } catch {
    componentsSource = null;
  }
  for (const heard of componentsHeard) heard();
}

const partFrames = new Map<MessageEventSource, (height: number) => void>();
window.addEventListener('message', (event: MessageEvent<unknown>) => {
  const sized = event.source === null ? undefined : partFrames.get(event.source);
  const d = event.data as { type?: unknown; height?: unknown } | null;
  if (sized && d?.type === 'mados-part-size' && typeof d.height === 'number' && Number.isFinite(d.height)) sized(fitHeight(d.height));
});

const EDITOR_PROPS = new Set(['id', 'puck', 'editMode', 'breakpoints', 'visibleWhen', 'children']);

function CustomPart(props: { name: string; values: Record<string, unknown>; className: string; fallback: ReactNode }) {
  const frame = useRef<HTMLIFrameElement | null>(null);
  const known = useRef<Window | null>(null);
  const [height, setHeight] = useState(80);
  const [, heard] = useState(0);
  const t = useTokens();
  useEffect(() => {
    const listen = () => heard((n) => n + 1);
    componentsHeard.add(listen);
    return () => void componentsHeard.delete(listen);
  }, []);
  const source = componentsSource;
  const values = JSON.parse(JSON.stringify(Object.fromEntries(Object.entries(props.values).filter(([key]) => !EDITOR_PROPS.has(key))))) as Record<string, unknown>;
  const post = () => {
    const win = frame.current?.contentWindow;
    if (!win || source === null) return;
    known.current = win;
    partFrames.set(win, setHeight);
    win.postMessage({ type: 'mados-part', source, name: props.name, props: values, css: tokensCss(t) }, '*');
  };
  useEffect(post);
  useEffect(() => () => {
    if (known.current) partFrames.delete(known.current);
  }, []);
  if (source === null) return props.fallback;
  return h('iframe', { ref: frame, src: new URL('/part.html', window.location.href).href, sandbox: 'allow-scripts', title: props.name, className: props.className, onLoad: post, style: { display: 'block', width: '100%', height, border: 0, pointerEvents: 'none', background: 'transparent' } });
}

const childCount = new Map<string, number>();
function countChildren(items: readonly { props: Record<string, unknown> }[]): void {
  for (const item of items) {
    const kids = item.props['children'];
    if (typeof item.props['id'] === 'string') childCount.set(item.props['id'], Array.isArray(kids) ? kids.length : 0);
    if (Array.isArray(kids)) countChildren(kids as { props: Record<string, unknown> }[]);
  }
}

function render(type: string, props: Record<string, unknown>): ReactNode {
  const Slot = props['children'] as ((p?: Record<string, unknown>) => ReactNode) | undefined;
  const kids = typeof Slot === 'function' ? h(Slot, {}) : null;
  const cls = `ed-p-${(typeof props['id'] === 'string' ? props['id'] : '').replace(/[^A-Za-z0-9_-]/g, '')}`;
  const css = partCss(cls, props);
  const body = ((): ReactNode => {
    if (isSection(type)) return renderSection(type, props, kids === null || (childCount.get(typeof props['id'] === 'string' ? props['id'] : '') ?? 0) === 0 ? [] : [kids], linksInEditor, { className: cls });
    switch (type) {
      case 'section':
        return h('section', { className: cls, style: { padding: '48px 16px', background: colour(props['background']) } }, h('div', { style: { maxWidth: 1080, margin: '0 auto' } }, kids));
      case 'container':
      case 'column':
        return h('div', { className: cls, style: { flex: '1 1 240px' } }, kids);
      case 'columns':
        return h('div', { className: cls, style: { display: 'flex', flexWrap: 'wrap', gap: 24 } }, kids);
      case 'heading':
        return h(`h${Math.min(6, Math.max(1, Number(props['level'] ?? 1)))}`, { className: cls, style: { color: colour(props['colour']), textAlign: str(props['align']) || undefined } }, str(props['text']));
      case 'text':
        return h('p', { className: cls, style: { color: colour(props['colour']), whiteSpace: 'pre-line' } }, str(props['text']));
      case 'button':
        return h('p', { className: cls }, h('span', { style: { display: 'inline-block', padding: '12px 20px', borderRadius: 'var(--radius-button)', background: colour(props['background']) ?? 'var(--colour-primary)', color: 'var(--colour-button-text)', fontWeight: 'bold' } }, str(props['text'])));
      case 'image':
        return str(props['src'])
          ? h('img', { className: cls, src: str(props['src']), alt: str(props['alt']), width: Number(props['width']) || undefined, style: { maxWidth: '100%', height: 'auto', display: 'block', margin: '0 auto' } })
          : h('div', { className: `${cls} ed-empty` }, 'Image');
      case 'divider':
        return h('hr', { className: cls });
      case 'spacer':
        return h('div', { className: cls, style: { height: Number(props['height'] ?? 24) } });
      case 'popup':
        return h('div', { className: cls, style: { border: '1px dashed #999', padding: 16 } }, h('strong', null, `Popup ${str(props['name'])}`), kids);
      case 'form': {
        const formId = str(props['formId']);
        return /^[0-9a-f-]{36}$/.test(formId) && FORM_BASE !== '' ? framed(`${FORM_BASE}${formId}?site=${encodeURIComponent(SITE_KEY)}&ps-editing=1`, 420, 'Form') : h('div', { className: `${cls} ed-empty` }, 'Form: choose one');
      }
      case 'calendar': {
        const link = str(props['link']).trim();
        const page = /^https?:\/\//.test(link) && URL.canParse(link) ? new URL(link) : null;
        return page !== null && page.pathname.startsWith('/book/') ? framed(page.href, 720, 'Book a time') : h('div', { className: `${cls} ed-empty` }, str(props['calendarId']) === '' ? 'Calendar: choose one' : 'The booking calendar shows here on the published page.');
      }
      default:
        if (type.startsWith('custom/')) {
          const name = type.slice('custom/'.length);
          return h(CustomPart, { name, values: props, className: cls, fallback: h('div', { className: `${cls} ed-custom` }, h('strong', null, name), h('span', null, 'Loading your component…')) });
        }
        return h('div', { className: `${cls} ed-custom` }, h('strong', null, type));
    }
  })();
  const id = typeof props['id'] === 'string' ? props['id'] : '';
  if (id) partInfo.set(id, { type, props });
  return h(InlineWords, { id, props, children: h(Fragment, null, css ? h('style', null, css) : null, body) });
}

function configFor(parts: readonly Part[], forms: readonly FormChoice[]): { config: Config; holders: Set<string> } {
  const holders = new Set<string>();
  const components: Record<string, unknown> = {};
  for (const spec of LIBRARY) {
    const fields: Record<string, unknown> = {};
    for (const prop of spec.props) fields[prop.name] = field(prop, forms);
    if (spec.children) {
      holders.add(spec.type);
      fields['children'] = { type: 'slot' };
    }
    const changing = spec.props.filter((p) => p.type === 'choice' || p.type === 'number' || p.name === 'align');
    fields['breakpoints'] = { type: 'custom', label: 'By screen size', render: (p: { value: unknown; onChange: (v: unknown) => void }) => h(BreakpointField, { ...p, keys: changing }) };
    fields['visibleWhen'] = { type: 'custom', label: 'Show on', render: (p: { value: unknown; onChange: (v: unknown) => void }) => h(ShowOnField, p) };
    fields['look'] = { type: 'custom', label: 'Spacing, border and corners', render: (p: { value: unknown; onChange: (v: unknown) => void }) => h(LookField, p) };
    components[spec.type] = { label: spec.title, fields, render: (props: Record<string, unknown>) => render(spec.type, props) };
  }
  for (const part of parts) {
    if (!part.custom || components[part.type]) continue;
    const fields: Record<string, unknown> = Object.fromEntries(part.controls.map((name) => [name, { type: 'text', label: part.labels?.[name] ?? propLabel(name) }]));
    fields['look'] = { type: 'custom', label: 'Spacing, border and corners', render: (p: { value: unknown; onChange: (v: unknown) => void }) => h(LookField, p) };
    holders.add(part.type);
    fields['children'] = { type: 'slot' };
    components[part.type] = { label: part.type.slice('custom/'.length), fields, render: (props: Record<string, unknown>) => render(part.type, props) };
  }
  const root = {
    fields: {},
    render: ({ children }: { children: ReactNode }) => {
      const t = useTokens();
      return h(Fragment, null, h('style', null, `${tokensCss(t)}:root{color-scheme:light}html body{background:var(--colour-background)!important;color:var(--colour-text)}`), children);
    },
  };
  return { config: { components, root } as unknown as Config, holders };
}

interface Session {
  init: Init;
  version: number;
}

type Panel = 'add' | 'layers' | 'styles' | 'history' | null;

type DraftPageState = 'waiting' | 'writing' | 'written' | 'done' | 'failed';
interface Draft {
  id?: string;
  status: 'running' | 'done' | 'failed' | 'discarded';
  type?: string;
  done: number;
  total: number;
  doing: string;
  error: string | null;
  notes: string[];
  pages: { id: string; title: string; path: string; state: DraftPageState; version?: number }[];
}
const isDraft = (value: unknown): value is Draft => typeof value === 'object' && value !== null && typeof (value as Draft).status === 'string' && Array.isArray((value as Draft).pages);
const PAGE_STATE: Record<DraftPageState, [string, string]> = {
  waiting: ['○', 'Waiting'],
  writing: ['◐', 'Writing'],
  written: ['✓', 'Written'],
  done: ['✓', 'Done'],
  failed: ['✕', 'Not written'],
};
const KEPT_STATES: readonly DraftPageState[] = ['written', 'done'];

function DraftCard(props: { draft: Draft; pageId: string; acting: 'retry' | 'discard' | null; problem: string | null; behind: boolean; onRetry: () => void; onDiscard: () => void; onShowLatest: () => void; onDismiss: () => void }) {
  const { draft } = props;
  const kept = draft.pages.filter((p) => KEPT_STATES.includes(p.state));
  const what = draft.type ?? 'site';
  const list = h(
    'ol',
    { className: 'ed-plan' },
    ...draft.pages.map((p) =>
      h(
        'li',
        { key: p.id, className: `ed-plan-${p.state}`, 'aria-current': p.id === props.pageId ? 'page' : undefined, 'data-state': p.state },
        h('span', { className: 'ed-plan-mark', 'aria-hidden': true }, PAGE_STATE[p.state][0]),
        h('span', { className: 'ed-plan-title' }, p.title || p.path),
        h('span', { className: 'ed-hint' }, p.id === props.pageId ? `${PAGE_STATE[p.state][1]} · open here` : PAGE_STATE[p.state][1]),
      ),
    ),
  );
  if (draft.status === 'running')
    return h(
      'div',
      { className: 'ed-draft', role: 'status', 'data-status': 'running' },
      h('strong', null, `Building your ${what}`),
      h('p', { className: 'ed-hint' }, `${draft.doing || 'Writing'}… ${draft.done} of ${draft.total} steps`),
      list,
      props.behind ? h('div', { className: 'ed-draft-behind' }, h('p', { className: 'ed-hint' }, 'The AI wrote more of this page while you were editing it.'), h('button', { className: 'ed-chip-btn', onClick: props.onShowLatest }, 'Show it')) : null,
    );
  if (draft.status === 'failed')
    return h(
      'div',
      { className: 'ed-draft ed-draft-stopped', role: 'alert', 'data-status': 'failed' },
      h('strong', null, 'Drafting stopped'),
      h('p', null, draft.error ?? 'The draft could not go on.'),
      h('p', { className: 'ed-hint' }, kept.length ? `${kept.length} of ${draft.pages.length} pages written.` : 'No page is written yet.', ' Retry goes on from where it stopped. Discard keeps the Site as it is.'),
      list,
      props.problem ? h('p', { className: 'ed-hint', role: 'alert' }, props.problem) : null,
      h(
        'div',
        { className: 'ed-draft-actions' },
        h('button', { className: 'ed-primary', disabled: props.acting !== null, onClick: props.onRetry }, props.acting === 'retry' ? 'Retrying…' : 'Retry'),
        h('button', { className: 'ed-chip-btn', disabled: props.acting !== null, onClick: props.onDiscard }, props.acting === 'discard' ? 'Discarding…' : 'Discard'),
      ),
    );
  if (draft.status === 'discarded') return h('div', { className: 'ed-draft', 'data-status': 'discarded' }, h('p', { className: 'ed-hint' }, 'This draft was discarded. What was written stays as you see it.'), h('button', { className: 'ed-chip-btn', onClick: props.onDismiss }, 'OK'));
  return h(
    'div',
    { className: 'ed-draft ed-draft-done', 'data-status': 'done' },
    h('div', { className: 'ed-changes-head' }, h('strong', null, `Your ${what} is drafted`), h('button', { className: 'ed-chip-btn', onClick: props.onDismiss, 'aria-label': 'Hide this' }, 'Hide')),
    draft.notes.length ? h('div', { className: 'ed-missing' }, h('strong', null, 'To finish before you publish'), h('ul', null, ...draft.notes.map((n) => h('li', { key: n }, n)))) : null,
  );
}

const CATEGORIES: { name: string; types: (spec: ComponentSpec) => boolean }[] = [
  { name: 'Sections', types: (s) => isSection(s.type) },
  { name: 'Rows and layout', types: (s) => ['section', 'container', 'columns', 'column', 'divider', 'spacer'].includes(s.type) },
  { name: 'Text and buttons', types: (s) => ['heading', 'text', 'button', 'menu', 'social'].includes(s.type) },
  { name: 'Media', types: (s) => ['image', 'video', 'gallery', 'html'].includes(s.type) },
  { name: 'Forms and booking', types: (s) => ['form', 'calendar', 'countdown', 'popup'].includes(s.type) },
  { name: 'Webinar', types: (s) => ['webinar-register', 'webinar-confirmation', 'webinar-watch'].includes(s.type) },
  { name: 'Blog and store', types: (s) => ['posts', 'products', 'block'].includes(s.type) },
];

function sampleProps(spec: ComponentSpec): Record<string, unknown> {
  const words = (name: string): string =>
    /headline|^title$|^name$/.test(name) ? 'Your headline here' : /eyebrow|badge/.test(name) ? 'A short line' : /buttonText|secondaryText|label/.test(name) ? 'Get started' : /quote/.test(name) ? 'Clear, kind and quick to book.' : /question/.test(name) ? 'How does it work?' : /value|price/.test(name) ? '120' : 'One or two lines about what this part says.';
  const out: Record<string, unknown> = { id: `preview-${spec.type}` };
  for (const prop of spec.props) {
    if (prop.type === 'text' || prop.type === 'rich-text') out[prop.name] = words(prop.name);
    else if (prop.type === 'choice' && prop.choices?.[0]) out[prop.name] = prop.choices[0];
    else if (prop.type === 'list') {
      const fields = prop.fields ?? [{ name: 'label', type: 'text' }];
      out[prop.name] = [0, 1, 2].map(() => Object.fromEntries(fields.filter((f) => f.type !== 'image' && f.type !== 'url').map((f) => [f.name, f.name === 'icon' ? 'check' : words(f.name)])));
    }
  }
  if (spec.type === 'heading') out['text'] = 'Your headline here';
  if (spec.type === 'button') out['text'] = 'Get started';
  return out;
}

const PREVIEWED = (type: string) => isSection(type) || ['heading', 'text', 'button', 'divider', 'spacer', 'columns', 'section', 'container', 'menu', 'social', 'countdown'].includes(type);

function PreviewTile({ spec }: { spec: ComponentSpec }) {
  const t = useTokens();
  const box = useRef<HTMLDivElement | null>(null);
  const [root, setRoot] = useState<ShadowRoot | null>(null);
  useLayoutEffect(() => {
    if (box.current && !root) setRoot(box.current.shadowRoot ?? box.current.attachShadow({ mode: 'open' }));
  }, [root]);
  const sample = useMemo(() => sampleProps(spec), [spec]);
  return h(
    'div',
    { ref: box, className: 'ed-preview', 'aria-hidden': true },
    root ? createPortal(h(Fragment, null, h('style', null, `${tokensCss(t).replace(':root{', ':host{')}:host{display:block;overflow:hidden;pointer-events:none}.pv{width:1100px;transform:scale(.235);transform-origin:0 0;background:var(--colour-background);color:var(--colour-text);font-family:var(--font-body);font-size:var(--size-body);line-height:1.5}`), h('div', { className: 'pv' }, render(spec.type, sample))), root) : null,
  );
}

function withInserted(items: Data['content'], zone: string, index: number, item: Data['content'][number]): Data['content'] {
  if (zone === ROOT_ZONE) return [...items.slice(0, index), item, ...items.slice(index)];
  const [id, slot = 'children'] = zone.split(':');
  return items.map((it) => {
    const props = it.props as Record<string, unknown>;
    if (props['id'] === id) {
      const kids = (Array.isArray(props[slot]) ? props[slot] : []) as Data['content'];
      return { ...it, props: { ...props, [slot]: [...kids.slice(0, index), item, ...kids.slice(index)] } } as Data['content'][number];
    }
    return Array.isArray(props['children']) ? ({ ...it, props: { ...props, children: withInserted(props['children'] as Data['content'], zone, index, item) } } as Data['content'][number]) : it;
  });
}

const PLACEHOLDER_PICTURE = 'data:image/png;base64,iVBORw0KGgoAAAANSUhEUgAAABAAAAAJCAIAAAC0SDtlAAAAFElEQVR42mO4cPUuSYhhVMOg0AAAGLJpML6r5wMAAAAASUVORK5CYII=';

function AddPanel({ holders }: { holders: ReadonlySet<string> }) {
  const dispatch = usePuck((s) => s.dispatch);
  const selected = usePuck((s) => s.appState.ui.itemSelector);
  const selectedItem = usePuck((s) => s.selectedItem);
  const [category, setCategory] = useState(CATEGORIES[0]?.name ?? '');
  const [search, setSearch] = useState('');
  const shown = LIBRARY.filter((spec) => (search.trim() ? spec.title.toLowerCase().includes(search.trim().toLowerCase()) : CATEGORIES.find((c) => c.name === category)?.types(spec)));
  const add = (spec: ComponentSpec) => {
    const props: Record<string, unknown> = { id: madeId() };
    for (const prop of spec.props) {
      if (!prop.required) continue;
      if (prop.type === 'url') props[prop.name] = '/';
      else if (prop.type === 'choice' && prop.choices?.[0]) props[prop.name] = prop.choices[0];
      else if (prop.type === 'number') props[prop.name] = 0;
      else if (prop.type === 'image') props[prop.name] = PLACEHOLDER_PICTURE;
      else if (prop.type === 'text' || prop.type === 'rich-text') props[prop.name] = spec.type === 'button' ? 'Click here' : prop.name === 'headline' || spec.type === 'heading' ? 'Your headline here' : `Your ${propLabel(prop.name).toLowerCase()} here`;
    }
    if (spec.type === 'image') props['width'] = 640;
    if (holders.has(spec.type)) props['children'] = [];
    const item = { type: spec.type, props } as Data['content'][number];
    const selId = (selectedItem?.props as Record<string, unknown> | undefined)?.['id'];
    let zone = ROOT_ZONE;
    let index = 0;
    let placed = item;
    dispatch({
      type: 'setData',
      recordHistory: true,
      data: (prev: Data) => {
        const element = !isSection(spec.type) && !['section', 'container', 'columns'].includes(spec.type);
        if (element && selectedItem && typeof selId === 'string' && holders.has(selectedItem.type)) {
          zone = `${selId}:children`;
          index = zoneItems(prev, zone).length;
        } else if (element && selected && selected.zone && selected.zone !== ROOT_ZONE) {
          zone = selected.zone;
          index = selected.index + 1;
        } else {
          zone = ROOT_ZONE;
          const end = prev.content.length > 0 && prev.content[prev.content.length - 1]?.type === 'footer' ? prev.content.length - 1 : prev.content.length;
          index = selected && (selected.zone ?? ROOT_ZONE) === ROOT_ZONE ? selected.index + 1 : end;
          if (element) placed = { type: 'section', props: { id: madeId(), children: [item] } } as Data['content'][number];
        }
        return { ...prev, content: withInserted(prev.content, zone, index, placed) };
      },
    });
    if (placed === item) dispatch({ type: 'setUi', ui: { itemSelector: { index, zone } } });
    else dispatch({ type: 'setUi', ui: { itemSelector: { index: 0, zone: `${String((placed.props as Record<string, unknown>)['id'])}:children` } } });
    setTimeout(() => {
      const frame = document.getElementById('preview-frame');
      if (frame instanceof HTMLIFrameElement) frame.contentDocument?.querySelector(`[data-puck-component="${String(props['id'])}"]`)?.scrollIntoView({ behavior: 'smooth', block: 'center' });
    }, 200);
  };
  return h(
    'div',
    { className: 'ed-add' },
    h('div', { className: 'ed-panel-head' }, h('strong', null, 'Add elements')),
    h(
      'div',
      { className: 'ed-add-cols' },
      h('nav', { className: 'ed-cats' }, ...CATEGORIES.map((c) => h('button', { key: c.name, 'aria-pressed': c.name === category && search === '', onClick: () => (setCategory(c.name), setSearch('')) }, c.name))),
      h(
        'div',
        { className: 'ed-tiles-wrap' },
        h('input', { className: 'ed-search', placeholder: 'Search elements', value: search, onChange: (e: { target: HTMLInputElement }) => setSearch(e.target.value) }),
        h('p', { className: 'ed-hint' }, selectedItem && !isSection(selectedItem.type) ? 'Elements go inside the selected part; sections go after it.' : 'Sections go after the selected one; an element gets a section of its own.'),
        h(
          'div',
          { className: 'ed-tiles' },
          ...shown.map((spec) =>
            h(
              'button',
              { key: spec.type, className: PREVIEWED(spec.type) ? 'ed-tile ed-tile-wide' : 'ed-tile', onClick: () => add(spec), title: `Add ${spec.title}`, 'data-part': spec.type },
              PREVIEWED(spec.type) ? h(PreviewTile, { spec }) : h('span', { className: 'ed-tile-icon', 'aria-hidden': true }, spec.title.charAt(0)),
              h('span', null, spec.title),
            ),
          ),
        ),
      ),
    ),
  );
}

function StylesPanel({ onSave }: { onSave: (t: Record<string, string>) => void }) {
  const t = useTokens();
  const timer = useRef<number | null>(null);
  const due = useRef<Record<string, string> | null>(null);
  const set = (name: string, value: string) => {
    const next = { ...t, [name]: value };
    setTokens(next);
    due.current = next;
    if (timer.current !== null) window.clearTimeout(timer.current);
    timer.current = window.setTimeout(() => {
      due.current = null;
      onSave(next);
    }, 800);
  };
  useEffect(
    () => () => {
      if (timer.current !== null) window.clearTimeout(timer.current);
      if (due.current) onSave(due.current);
    },
    [],
  );
  return h(
    'div',
    { className: 'ed-styles' },
    h('div', { className: 'ed-panel-head' }, h('strong', null, 'Site styles')),
    h('p', { className: 'ed-hint' }, 'Every page and section of the Site uses these.'),
    ...TOKEN_VARS.map(([name, , , label]) =>
      h(
        'label',
        { key: name, className: 'ed-row' },
        h('span', null, label),
        name.startsWith('colour.')
          ? h('input', { type: 'color', value: /^#[0-9a-f]{6}$/i.test(t[name] ?? '') ? t[name] : '#000000', onChange: (e: { target: HTMLInputElement }) => set(name, e.target.value) })
          : h('input', { type: 'text', value: t[name] ?? '', onChange: (e: { target: HTMLInputElement }) => set(name, e.target.value) }),
      ),
    ),
  );
}

function HistoryPanel({ session, onRestore }: { session: Session; onRestore: (version: number) => void }) {
  const [versions, setVersions] = useState<{ version: number; at: string; summary: string }[] | null>(null);
  useEffect(() => {
    void call<{ versions: { version: number; at: string; summary: string }[] }>(session.init, 'sites.versions.list', { projectId: session.init.projectId, limit: 30 }, false).then(
      (read) => setVersions(read.versions),
      () => setVersions([]),
    );
  }, [session.init, session.version]);
  return h(
    'div',
    { className: 'ed-history' },
    h('div', { className: 'ed-panel-head' }, h('strong', null, 'Version history')),
    versions === null ? h('p', { className: 'ed-hint' }, 'Loading…') : null,
    ...(versions ?? []).map((v) =>
      h(
        'div',
        { key: v.version, className: 'ed-version' },
        h('div', null, h('strong', null, `Version ${v.version}`), v.version === session.version ? h('span', { className: 'ed-current' }, 'Current') : null, h('p', { className: 'ed-hint' }, `${new Date(v.at).toLocaleString()} · ${v.summary}`)),
        v.version === session.version ? null : h('button', { className: 'ed-chip-btn', onClick: () => onRestore(v.version) }, 'Restore'),
      ),
    ),
  );
}

function useRoom(): [RefObject<HTMLElement | null>, number] {
  const box = useRef<HTMLElement | null>(null);
  const [room, setRoom] = useState(1000);
  useEffect(() => {
    const el = box.current;
    if (!el) return;
    const observer = new ResizeObserver(() => setRoom(Math.max(320, el.clientWidth - 48)));
    observer.observe(el);
    return () => observer.disconnect();
  }, []);
  return [box, room];
}

function Canvas({ live, previewUrl, building, zoom, empty, onStart }: { live: boolean; previewUrl: string | null; building: boolean; zoom: 'fit' | '100'; empty: boolean; onStart: (how: 'blank' | 'element') => void }) {
  const width = usePuck((s) => s.appState.ui.viewports.current.width);
  const [box, room] = useRoom();
  const px = width === '100%' ? room : width;
  const scale = zoom === 'fit' ? Math.min(1, room / px) : 1;
  const frame = { width: px, height: `${100 / scale}%`, transform: `scale(${scale})` };
  const sizer = { width: Math.round(px * scale) };
  return h(
    'main',
    { className: 'ed-canvas', ref: box },
    h('div', { className: 'ed-sizer', style: { ...sizer, display: live ? 'none' : 'block' } }, h('div', { className: 'ed-frame', style: frame }, h(Puck.Preview))),
    live
      ? h(
          'div',
          { className: 'ed-sizer', style: sizer },
          h(
          'div',
          { className: 'ed-frame ed-live', style: frame },
          previewUrl
            ? h('iframe', {
                key: previewUrl,
                src: previewUrl,
                title: 'Live preview',
                sandbox: 'allow-scripts allow-forms',
              })
            : null,
        ),
          building ? h('div', { className: 'ed-building' }, 'Building the preview…') : null,
        )
      : null,
    empty && !live
      ? h(
          'div',
          { className: 'ed-start' },
          h('h2', null, 'Start creating your page'),
          h('p', null, 'Add a blank section or insert an element.'),
          h('div', { className: 'ed-start-buttons' }, h('button', { onClick: () => onStart('blank') }, '▭ Blank section'), h('button', { onClick: () => onStart('element') }, '＋ Insert element')),
        )
      : null,
  );
}

function Breadcrumb() {
  const selected = usePuck((s) => s.selectedItem);
  const getParentById = usePuck((s) => s.getParentById);
  const config = usePuck((s) => s.config);
  const label = (type: string) => (config.components[type] as { label?: string } | undefined)?.label ?? type;
  const trail: string[] = [];
  let at = selected as { type: string; props: { id: string } } | null;
  for (let guard = 0; at && at.type !== 'root' && guard < 20; guard++) {
    trail.unshift(label(at.type));
    at = (getParentById(at.props.id) as typeof at | undefined) ?? null;
  }
  return h('footer', { className: 'ed-trail' }, h('span', null, 'Page'), ...trail.map((t, i) => h(Fragment, { key: i }, h('span', { className: 'ed-sep' }, '›'), h('span', { className: i === trail.length - 1 ? 'ed-trail-last' : undefined }, t))));
}

let fieldTab: 'general' | 'styles' = 'general';
const tabListeners = new Set<() => void>();
const setFieldTab = (tab: 'general' | 'styles') => {
  fieldTab = tab;
  for (const listener of tabListeners) listener();
};
const useFieldTab = () =>
  useSyncExternalStore(
    (listener) => {
      tabListeners.add(listener);
      return () => tabListeners.delete(listener);
    },
    () => fieldTab,
  );

function TabFields({ children, fields }: { children: ReactNode; fields?: Partial<Record<string, ReactNode>> }) {
  const tab = useFieldTab();
  const pick = useInnerPick();
  const selected = usePuck((s) => s.selectedItem);
  if (!fields) return h(Fragment, null, children);
  const mine = pick && pick.id === (selected?.props as Record<string, unknown> | undefined)?.['id'] ? pick : null;
  const show = (name: string) => {
    if (mine && tab === 'general') return mine.props.includes(name);
    if (mine?.part && tab === 'styles') return name === 'look';
    return STYLE_PROPS.has(name) ? tab === 'styles' : tab === 'general';
  };
  return h(Fragment, null, ...Object.entries(fields).filter(([name]) => show(name)).map(([name, node]) => h(Fragment, { key: name }, node)));
}

function Settings() {
  const selected = usePuck((s) => s.selectedItem);
  const config = usePuck((s) => s.config);
  const tab = useFieldTab();
  const setTab = setFieldTab;
  const title = selected ? ((config.components[selected.type] as { label?: string } | undefined)?.label ?? selected.type) : 'Page';
  const pick = useInnerPick();
  const id = (selected?.props as Record<string, unknown> | undefined)?.['id'];
  const picked = pick && pick.id === id ? pick : null;
  useEffect(() => {
    if (pick && pick.id !== id) setInnerPick(null);
  }, [pick, id]);
  return h(
    'aside',
    { className: 'ed-right' },
    h('div', { className: 'ed-panel-head' }, picked ? h('strong', null, `${picked.label} `, h('span', { className: 'ed-hint' }, `in ${title}`)) : h('strong', null, title), picked ? h('button', { className: 'ed-link-btn', onClick: () => setInnerPick(null) }, `Whole ${title.toLowerCase()}`) : null),
    selected
      ? h('div', { className: 'ed-tabs' }, h('button', { 'aria-pressed': tab === 'general', onClick: () => setTab('general') }, 'General'), h('button', { 'aria-pressed': tab === 'styles', onClick: () => setTab('styles') }, 'Styles'))
      : h('p', { className: 'ed-hint ed-pad' }, 'Select a part of the page to see and change its settings here.'),
    h('div', { className: 'ed-fields' }, h(Puck.Fields)),
  );
}

function zoneItems(data: Data, zone: string | undefined): readonly { type: string; props: Record<string, unknown> }[] {
  if (zone === undefined || zone === 'root:default-zone') return data.content;
  const [id, slot = 'children'] = zone.split(':');
  const find = (items: readonly { props: Record<string, unknown> }[]): readonly { type: string; props: Record<string, unknown> }[] | null => {
    for (const item of items) {
      if (item.props['id'] === id) return (item.props[slot] ?? []) as never;
      const inner = Array.isArray(item.props['children']) ? find(item.props['children'] as never) : null;
      if (inner) return inner;
    }
    return null;
  };
  return find(data.content) ?? [];
}

function MoveBar({ label, children, parentAction, dragHandle }: { label?: string; children: ReactNode; parentAction: ReactNode; dragHandle?: ReactNode }) {
  const dispatch = usePuck((s) => s.dispatch);
  const selector = usePuck((s) => s.appState.ui.itemSelector);
  const data = usePuck((s) => s.appState.data);
  const zone = selector?.zone ?? 'root:default-zone';
  const count = zoneItems(data, zone).length;
  const move = (by: -1 | 1) => {
    if (!selector) return;
    const to = selector.index + by;
    if (to < 0 || to >= count) return;
    dispatch({ type: 'move', sourceIndex: selector.index, sourceZone: zone, destinationIndex: to, destinationZone: zone });
    dispatch({ type: 'setUi', ui: { itemSelector: { index: to, zone } } });
  };
  return h(
    ActionBar,
    { ...(label ? { label } : {}) },
    h(ActionBar.Group, null, dragHandle, parentAction, h(ActionBar.Action, { label: 'Move up', disabled: !selector || selector.index === 0, onClick: () => move(-1), children: '↑' }), h(ActionBar.Action, { label: 'Move down', disabled: !selector || selector.index >= count - 1, onClick: () => move(1), children: '↓' }), children),
  );
}

function Frame(props: {
  session: Session;
  holders: ReadonlySet<string>;
  onSaveTokens: (t: Record<string, string>) => void;
  onRestore: (version: number) => void;
  draft: ReactNode;
  previewUrl: string | null;
  building: boolean;
  panel: Panel;
  setPanel: (p: Panel) => void;
  liveView: boolean;
  setLiveView: (on: boolean) => void;
  zoom: 'fit' | '100';
  setZoom: (z: 'fit' | '100') => void;
  drafting: boolean;
}) {
  const dispatch = usePuck((s) => s.dispatch);
  const history = usePuck((s) => s.history);
  const current = usePuck((s) => s.appState.ui.viewports.current.width);
  const empty = usePuck((s) => s.appState.data.content.length === 0);
  const { zoom, setZoom } = props;
  const keepView = (step: () => void) => {
    const width = current;
    step();
    dispatch({ type: 'setUi', ui: { viewports: { current: { width, height: 'auto' }, controlsVisible: false, options: VIEWPORTS } } });
  };
  useEffect(() => {
    dispatch({ type: 'setUi', ui: { viewports: { current: { width: 1280, height: 'auto' }, controlsVisible: false, options: VIEWPORTS } } });
  }, [dispatch]);
  const tools: [Exclude<Panel, null>, string, string][] = [
    ['add', '＋', 'Add elements'],
    ['layers', '≡', 'Layers'],
    ['styles', 'Aa', 'Site styles'],
    ['history', '⟲', 'Version history'],
  ];
  const start = (how: 'blank' | 'element') => {
    if (how === 'element') return props.setPanel('add');
    dispatch({ type: 'setData', recordHistory: true, data: (prev: Data) => ({ content: [...prev.content, { type: 'section', props: { id: madeId(), children: [] } } as Data['content'][number]] }) });
  };
  return h(
    'div',
    { className: `ed-shell${props.panel ? '' : ' ed-no-left'}` },
    h(
      'div',
      { className: 'ed-toolrow' },
      h('div', { className: 'ed-tools' }, ...tools.map(([key, icon, label]) => h('button', { key, className: 'ed-tool', 'aria-pressed': props.panel === key, title: label, onClick: () => props.setPanel(props.panel === key ? null : key) }, h('span', { 'aria-hidden': true }, icon), h('span', { className: 'ed-tool-label' }, label)))),
      h(
        'div',
        { className: 'ed-center' },
        h('div', { className: 'ed-seg' }, ...VIEWPORTS.map((v) => h('button', { key: v.label, 'aria-pressed': current === v.width || (current === '100%' && v.width === 1280), title: `${v.label} ${v.width} px`, onClick: () => dispatch({ type: 'setUi', ui: { viewports: { current: { width: v.width, height: 'auto' }, controlsVisible: false, options: VIEWPORTS } } }) }, v.label))),
        h('select', { className: 'ed-zoom', 'aria-label': 'Zoom', value: zoom, onChange: (e: { target: HTMLSelectElement }) => setZoom(e.target.value === '100' ? '100' : 'fit') }, h('option', { value: 'fit' }, 'Fit'), h('option', { value: '100' }, '100%')),
      ),
      h('div', { className: 'ed-tools-right' }, h('button', { className: 'ed-tool', 'aria-pressed': props.liveView, title: 'Show the built page, its own code running, in place of the editable canvas', onClick: () => props.setLiveView(!props.liveView) }, h('span', { className: 'ed-tool-label' }, 'Live page')), h('button', { className: 'ed-icon', title: 'Undo', disabled: !history.hasPast, onClick: () => keepView(() => history.back()) }, '↶'), h('button', { className: 'ed-icon', title: 'Redo', disabled: !history.hasFuture, onClick: () => keepView(() => history.forward()) }, '↷')),
    ),
    h('div', { className: 'ed-address' }, props.previewUrl ? h('a', { href: props.previewUrl, target: '_blank', rel: 'noopener' }, props.previewUrl.replace(/^https?:\/\//, '')) : h('span', { className: 'ed-hint' }, 'The preview address shows once the page is built')),
    props.panel
      ? h(
          'aside',
          { className: `ed-left ed-left-${props.panel}` },
          props.draft,
          props.panel === 'add'
              ? h(AddPanel, { holders: props.holders })
              : props.panel === 'layers'
                ? h('div', null, h('div', { className: 'ed-panel-head' }, h('strong', null, 'Layers')), h(NamedOutline))
                : props.panel === 'styles'
                  ? h(StylesPanel, { onSave: props.onSaveTokens })
                  : h(HistoryPanel, { session: props.session, onRestore: props.onRestore }),
        )
      : null,
    h(Canvas, { live: props.liveView, previewUrl: props.previewUrl, building: props.building, zoom, empty: empty && !props.drafting, onStart: start }),
    h(Settings),
    h(Breadcrumb),
  );
}

function Editor({ init }: { init: Init }) {
  const [data, setData] = useState<Data | null>(null);
  const [puckKey, setPuckKey] = useState(0);
  const [status, setStatus] = useState(init.mode === 'edit' ? 'Loading…' : 'Read only: someone else is editing this page, or you may not edit it.');
  const [forms, setForms] = useState<FormChoice[]>([]);
  const [panel, setPanel] = useState<Panel>('layers');
  const [liveView, setLiveView] = useState(false);
  const [zoom, setZoom] = useState<'fit' | '100'>('fit');
  const body = useRef<SiteNode[]>([]);
  const [previewUrl, setPreviewUrl] = useState<string | null>(null);
  const [building, setBuilding] = useState(false);
  const session = useRef<Session>({ init, version: 0 });
  const [version, setVersion] = useState(0);
  const timer = useRef<number | null>(null);
  const saving = useRef<Promise<void>>(Promise.resolve());
  const pending = useRef<Data | null>(null);
  const stylesSaving = useRef<Promise<void>>(Promise.resolve());
  const previewAt = useRef(0);
  const [draft, setDraft] = useState<Draft | null>(null);
  const [draftHidden, setDraftHidden] = useState(false);
  const [draftActing, setDraftActing] = useState<'retry' | 'discard' | null>(null);
  const [draftProblem, setDraftProblem] = useState<string | null>(null);
  const [behind, setBehind] = useState(false);
  const [following, setFollowing] = useState(0);
  const holders = useMemo(() => configFor(init.parts, []).holders, [init.parts]);
  const [knownParts, setKnownParts] = useState<Part[]>([]);
  useEffect(() => {
    const listen = () => setKnownParts(componentParts);
    componentsHeard.add(listen);
    return () => {
      componentsHeard.delete(listen);
    };
  }, []);
  const config = useMemo(() => configFor([...init.parts, ...knownParts], forms).config, [init.parts, knownParts, forms]);

  const bumpVersion = (v: number) => {
    session.current.version = v;
    setVersion(v);
  };

  useEffect(() => {
    void call<{ forms: { name: string; formId: string }[] }>(init, 'sites.editor.forms', { projectId: init.projectId }, false).then(
      (read) => setForms(read.forms.map((f) => ({ label: f.name, value: f.formId }))),
      () => setForms([]),
    );
    void loadComponents(init);
  }, [init]);

  const reload = useCallback(async () => {
    const read = await call<{ version: number; files: { path: string; content: string }[] }>(init, 'sites.files.read', { projectId: init.projectId, paths: [`pages/${init.pageId}.json`, 'styles.json'] }, false);
    sitePages = (Array.isArray(init.pages) ? init.pages : []).filter((p) => typeof p.id === 'string' && typeof p.name === 'string' && typeof p.path === 'string').slice(0, 500);
    const page = JSON.parse(read.files.find((f) => f.path.startsWith('pages/'))?.content ?? '{"body":[]}') as { body: SiteNode[] };
    const styles = read.files.find((f) => f.path === 'styles.json');
    if (styles) setTokens({ ...tokens, ...(JSON.parse(styles.content) as { tokens: Record<string, string> }).tokens });
    bumpVersion(read.version);
    void loadComponents(init);
    body.current = page.body;
    const content = toPuck(page.body, holders);
    countChildren(content);
    setData({ root: { props: {} }, content });
    setPuckKey((k) => k + 1);
  }, [init, holders]);

  useEffect(() => {
    pictures.upload = async (file: File) => {
      const base64 = await new Promise<string>((resolve, reject) => {
        const reader = new FileReader();
        reader.onload = () => resolve(typeof reader.result === 'string' ? reader.result.replace(/^data:[^,]*,/, '') : '');
        reader.onerror = () => reject(new Error('The picture could not be read.'));
        reader.readAsDataURL(file);
      });
      const made = await call<{ url: string }>(init, 'sites.editor.media.upload', { projectId: init.projectId, name: file.name.slice(0, 200) || 'picture', contentType: file.type || 'image/png', contentBase64: base64 }, true);
      return made.url;
    };
    pictures.library = async (query: string) => (await call<{ pictures: { name: string; url: string }[] }>(init, 'sites.editor.media', { projectId: init.projectId, ...(query.trim() ? { query: query.trim() } : {}) }, false)).pictures;
    return () => {
      pictures.upload = null;
      pictures.library = null;
    };
  }, [init]);

  const refreshPreview = useCallback(async () => {
    previewAt.current = session.current.version;
    setBuilding(true);
    try {
      const made = await call<{ url: string }>(init, 'sites.previews.create', { projectId: init.projectId, pageId: init.pageId }, false);
      setPreviewUrl(made.url);
      return null;
    } catch (error) {
      return (error as Error).message;
    } finally {
      setBuilding(false);
    }
  }, [init]);

  useEffect(() => {
    reload().then(
      () => {
        if (init.mode === 'edit') setStatus('Saved');
        void refreshPreview();
      },
      (error: unknown) => setStatus(`The page could not be read: ${(error as Error).message}`),
    );
  }, [reload, refreshPreview, init.mode]);

  useEffect(() => {
    let over = false;
    let poll: number | null = null;
    let last: Draft | null = null;
    const follow = async () => {
      let next: Draft | null;
      try {
        const out = await call<unknown>(init, 'sites.editor.generation', { projectId: init.projectId }, false);
        const g: unknown = typeof out === 'object' && out !== null && 'generation' in out ? out.generation : out;
        next = isDraft(g) ? g : null;
      } catch {
        next = null;
      }
      if (over) return;
      setDraft(next);
      if (next) window.parent.postMessage({ type: 'mados-editor-generation', status: next.status, done: next.done, total: next.total }, new URL(init.api).origin);
      const was = last?.pages.find((p) => p.id === init.pageId);
      const now = next?.pages.find((p) => p.id === init.pageId);
      const moved = last !== null && next !== null && (was?.state !== now?.state || was?.version !== now?.version || (last.status === 'running' && next.status !== 'running'));
      last = next;
      if (moved) {
        if (pending.current !== null) setBehind(true);
        else {
          await saving.current;
          if (over) return;
          await reload();
          void refreshPreview();
        }
      }
      if (next?.status === 'running' && !over) poll = window.setTimeout(() => void follow(), 2000);
    };
    void follow();
    return () => {
      over = true;
      if (poll !== null) window.clearTimeout(poll);
    };
  }, [init, following, reload, refreshPreview]);

  const actOnDraft = (action: 'retry' | 'discard') => {
    if (draftActing !== null) return;
    setDraftActing(action);
    setDraftProblem(null);
    const origin = new URL(init.api).origin;
    const id = crypto.randomUUID();
    const finish = (answer: { ok: boolean; message?: string }) => {
      window.removeEventListener('message', heard);
      window.clearTimeout(gaveUp);
      setDraftActing(null);
      if (!answer.ok) return setDraftProblem(answer.message ?? 'That did not work. Try again from Sites › AI Studio.');
      if (action === 'retry') setFollowing((n) => n + 1);
      else setDraft((d) => (d ? { ...d, status: 'discarded' } : d));
    };
    const heard = (event: MessageEvent<unknown>) => {
      const d = event.data as { type?: unknown; id?: unknown; ok?: unknown; message?: unknown } | null;
      if (event.source !== window.parent || event.origin !== origin || d?.type !== 'mados-editor-generation-acted' || d.id !== id) return;
      finish({ ok: d.ok === true, ...(typeof d.message === 'string' ? { message: d.message.slice(0, 500) } : {}) });
    };
    const gaveUp = window.setTimeout(() => finish({ ok: false, message: 'The app did not answer. Try again from Sites › AI Studio.' }), 30_000);
    window.addEventListener('message', heard);
    window.parent.postMessage({ type: 'mados-editor-generation-act', id, action, ...(draft?.id ? { generationId: draft.id } : {}) }, origin);
  };

  const saveNow = useCallback((next: Data) => {
    pending.current = null;
    const body = fromPuck(next.content, holders);
    saving.current = saving.current.then(() =>
      call<{ project: { version: number } }>(init, 'sites.pages.update', { projectId: init.projectId, pageId: init.pageId, expectedVersion: session.current.version, document: { format: 1, kind: 'web', body } }, true).then(
        (out) => {
          bumpVersion(out.project.version);
          setStatus('Saved');
        },
        (error: unknown) => setStatus(`Not saved: ${(error as Error).message}`),
      ),
    );
    return saving.current;
  }, [init, holders]);

  const onChange = (next: Data) => {
    countChildren(next.content);
    if (init.mode !== 'edit') return;
    pending.current = next;
    body.current = fromPuck(next.content, holders);
    if (timer.current !== null) window.clearTimeout(timer.current);
    setStatus('Saving…');
    timer.current = window.setTimeout(() => void saveNow(next), 800);
  };

  const flush = async () => {
    if (timer.current !== null) window.clearTimeout(timer.current);
    timer.current = null;
    if (pending.current) await saveNow(pending.current);
    await saving.current;
  };

  useEffect(() => {
    if (!liveView) return;
    void (async () => {
      await flush();
      await stylesSaving.current;
      if (session.current.version !== previewAt.current) await refreshPreview();
    })();
  }, [liveView]);

  const restore = async (to: number, what: string) => {
    await flush();
    setStatus(`${what}…`);
    try {
      const out = await call<{ version: number }>(init, 'sites.versions.restore', { projectId: init.projectId, version: to }, true);
      bumpVersion(out.version);
      await reload();
      setStatus(what === 'Undoing' ? 'Undone' : 'Restored');
      void refreshPreview();
    } catch (error) {
      setStatus(`Not ${what === 'Undoing' ? 'undone' : 'restored'}: ${(error as Error).message}`);
    }
  };

  const saveTokens = async (t: Record<string, string>) => {
    try {
      const read = await call<{ files: { path: string; content: string }[] }>(init, 'sites.files.read', { projectId: init.projectId, paths: ['styles.json'] }, false);
      const styles = JSON.parse(read.files[0]?.content || '{"tokens":{},"css":"","fonts":[]}') as { tokens: Record<string, string> };
      await flush();
      const out = await call<{ version: number }>(init, 'sites.files.write', { projectId: init.projectId, expectedVersion: session.current.version, files: [{ path: 'styles.json', content: `${JSON.stringify({ ...styles, tokens: { ...styles.tokens, ...t } }, null, 2)}\n` }] }, true);
      bumpVersion(out.version);
      setStatus('Saved');
    } catch (error) {
      setStatus(`Styles not saved: ${(error as Error).message}`);
    }
  };

  const appOrigin = useMemo(() => new URL(init.api).origin, [init.api]);
  useEffect(() => {
    window.parent.postMessage({ type: 'mados-editor-status', status }, appOrigin);
  }, [status, appOrigin]);
  useEffect(() => {
    const heard = (event: MessageEvent<unknown>) => {
      const d = event.data as { type?: unknown; id?: unknown } | null;
      if (event.source !== window.parent || event.origin !== appOrigin || d?.type !== 'mados-editor-flush' || typeof d.id !== 'string') return;
      const id = d.id;
      void flush().then(
        () => window.parent.postMessage({ type: 'mados-editor-flushed', id }, appOrigin),
        () => window.parent.postMessage({ type: 'mados-editor-flushed', id, failed: true }, appOrigin),
      );
    };
    window.addEventListener('message', heard);
    return () => window.removeEventListener('message', heard);
  });

  if (!data) return h('p', { role: 'status', style: { padding: 24, font: '14px system-ui' } }, status);
  return h(
    Puck,
    { key: puckKey, config, data, onChange, viewports: VIEWPORTS, iframe: { enabled: true }, height: '100vh', overrides: { fields: TabFields, actionBar: MoveBar } } as never,
    h(Frame, {
      session: { init, version },
      holders,
      onSaveTokens: (t) => {
        stylesSaving.current = saveTokens(t);
      },
      onRestore: (v) => void restore(v, 'Restoring'),
      previewUrl,
      building,
      panel,
      setPanel,
      liveView,
      setLiveView,
      zoom,
      setZoom,
      drafting: draft?.status === 'running',
      draft:
          draft && !draftHidden
            ? h(DraftCard, {
                draft,
                pageId: init.pageId,
                acting: draftActing,
                problem: draftProblem,
                behind,
                onRetry: () => actOnDraft('retry'),
                onDiscard: () => actOnDraft('discard'),
                onShowLatest: () => {
                  if (timer.current !== null) window.clearTimeout(timer.current);
                  timer.current = null;
                  pending.current = null;
                  setBehind(false);
                  void reload().then(() => refreshPreview());
                },
                onDismiss: () => setDraftHidden(true),
              })
            : null,
    }),
  );
}

const SHELL_CSS = `
:root{--ed-warn-bg:#fffaeb;--ed-warn-soft:#fff4ed;--ed-accent:#155eef;--ed-line:#eaecf0;--ed-edge:#d0d5dd;--ed-muted:#667085;--ed-text:#101828;--ed-text-2:#344054;--ed-placeholder:#98a2b3;--ed-bg:#f2f4f7;--ed-surface:#fff;--ed-surface-subtle:#fcfcfd;--ed-accent-soft:#eff4ff;--ed-accent-text:#004eeb;--ed-ok-bg:#ecfdf3;--ed-ok-text:#067647;--ed-shadow:0 1px 2px rgba(16,24,40,.05);--ed-focus:0 0 0 4px #d1e0ff}
html.ed-dark{color-scheme:dark;--ed-warn-bg:#2a2210;--ed-warn-soft:#2b1a10;--ed-line:#25282d;--ed-edge:#343840;--ed-muted:#99a0aa;--ed-text:#e6e8eb;--ed-text-2:#c3c8cf;--ed-placeholder:#99a0aa;--ed-bg:#0f1012;--ed-surface:#141518;--ed-surface-subtle:#17191c;--ed-accent-soft:#1b2540;--ed-accent-text:#84adff;--ed-ok-bg:#0d2a1c;--ed-ok-text:#75e0a7;--ed-shadow:none;--ed-focus:0 0 0 4px #1b2540;--puck-color-surface:#141518;--puck-color-surface-subtle:#17191c;--puck-color-surface-muted:#1b1d21;--puck-color-border:#25282d;--puck-color-border-hover:#343840;--puck-color-border-muted:#25282d;--puck-color-text:#e6e8eb;--puck-color-text-secondary:#c3c8cf;--puck-color-text-muted:#99a0aa;--puck-color-text-subtle:#99a0aa;--puck-color-interactive-soft:#1b2540;--puck-color-interactive-soft-hover:#22305a;--puck-color-interactive-subtle:#1b2540}
html.ed-dark body{background:var(--ed-surface)}
body{margin:0}
.ed-shell{display:grid;grid-template-columns:300px 1fr 320px;grid-template-rows:44px 30px 1fr 26px;height:100vh;font:14px/1.45 Inter,system-ui,sans-serif;color:var(--ed-text);background:var(--ed-surface)}
.ed-shell.ed-no-left{grid-template-columns:0 1fr 320px}
.ed-shell button{font:inherit;cursor:pointer}
.ed-shell input:focus,.ed-shell select:focus,.ed-shell textarea:focus{outline:0;border-color:var(--ed-accent);box-shadow:var(--ed-focus)}.ed-shell button:focus-visible{outline:0;box-shadow:var(--ed-focus)}
.ed-icon{width:32px;height:32px;border:1px solid var(--ed-edge);box-shadow:var(--ed-shadow);background:var(--ed-surface);border-radius:4px;display:inline-flex;align-items:center;justify-content:center}.ed-icon:disabled{opacity:.4;cursor:default}
.ed-primary{background:var(--ed-accent);color:#fff;border:0;border-radius:4px;height:32px;padding:0 12px;font-weight:500;display:inline-flex;align-items:center;gap:6px}.ed-primary:disabled{opacity:.5;cursor:default}
.ed-toolrow{grid-column:1/-1;display:flex;align-items:center;gap:12px;padding:0 10px;border-bottom:1px solid var(--ed-line)}
.ed-tools{display:flex;gap:2px}
.ed-tool{display:flex;align-items:center;gap:6px;border:0;background:none;height:32px;padding:0 9px;border-radius:4px;color:var(--ed-text-2)}.ed-tool:hover{background:var(--ed-bg)}
.ed-tool[aria-pressed=true]{background:var(--ed-accent-soft);color:var(--ed-accent)}
.ed-tool-label{font-size:13px}
.ed-center{margin:0 auto;display:flex;gap:10px;align-items:center}
.ed-seg{display:flex;gap:2px;background:var(--ed-bg);border-radius:4px;padding:2px}.ed-seg button{border:0;background:none;height:28px;padding:0 12px;border-radius:3px;font-size:13px;color:var(--ed-text-2)}.ed-seg button[aria-pressed=true]{background:var(--ed-surface);box-shadow:0 1px 2px rgba(16,24,40,.08);font-weight:600}
.ed-zoom{border:1px solid var(--ed-edge);box-shadow:var(--ed-shadow);border-radius:4px;height:32px;padding:0 8px;font:inherit;font-size:13px;background:var(--ed-surface)}
.ed-tools-right{display:flex;gap:6px}
.ed-address{grid-column:1/-1;display:flex;align-items:center;justify-content:center;font-size:12.5px;border-bottom:1px solid var(--ed-line);background:var(--ed-surface-subtle)}.ed-address a{color:var(--ed-accent);text-decoration:none}
.ed-left{grid-column:1;grid-row:3/5;overflow:auto;border-right:1px solid var(--ed-line);background:var(--ed-surface);min-height:0;display:flex;flex-direction:column}
.ed-left-add{position:relative;width:560px;z-index:5;box-shadow:8px 0 24px rgba(16,24,40,.06)}
.ed-panel-head{display:flex;align-items:center;gap:8px;padding:12px 14px;border-bottom:1px solid var(--ed-line);font-size:15px}
.ed-pad{padding:14px}
.ed-hint{color:var(--ed-muted);font-size:12.5px;margin:4px 0}
.ed-canvas{grid-column:2;grid-row:3;min-height:0;overflow:auto;background:var(--ed-bg);display:flex;padding:24px 24px 0;position:relative}
.ed-sizer{position:relative;flex:none;margin:0 auto;height:100%}
.ed-frame{position:absolute;top:0;left:0;transform-origin:top left;background:var(--ed-surface);box-shadow:0 1px 3px rgba(16,24,40,.1);display:flex}.ed-frame>*{flex:1}
.ed-live iframe{border:0;width:100%;height:100%;background:var(--ed-surface)}
.ed-building{position:absolute;top:12px;left:50%;transform:translateX(-50%);z-index:3;background:#101828;color:#fff;border-radius:999px;padding:6px 14px;font-size:13px}
.ed-start{position:absolute;top:120px;left:50%;transform:translateX(-50%);text-align:center;max-width:560px;z-index:2}.ed-start h2{margin:0 0 8px;font-size:22px}.ed-start p{color:var(--ed-muted);margin:0 0 18px}
.ed-start-buttons{display:flex;gap:10px;justify-content:center}.ed-start-buttons button{border:1px solid var(--ed-edge);box-shadow:var(--ed-shadow);background:var(--ed-surface);border-radius:8px;height:40px;padding:0 16px;font-weight:500}
.ed-right{grid-column:3;grid-row:3;overflow:auto;border-left:1px solid var(--ed-line);min-height:0}
.ed-tabs{display:flex;gap:18px;padding:0 14px;border-bottom:1px solid var(--ed-line)}.ed-tabs button{border:0;background:none;height:40px;padding:0;color:var(--ed-muted);font-weight:500;border-bottom:2px solid transparent}.ed-tabs button[aria-pressed=true]{color:var(--ed-accent);border-bottom-color:var(--ed-accent)}
.ed-trail{grid-column:2/-1;grid-row:4;display:flex;align-items:center;gap:6px;padding:0 12px;font-size:12px;color:var(--ed-muted);border-top:1px solid var(--ed-line)}.ed-sep{opacity:.5}.ed-trail-last{color:#c4320a;background:var(--ed-warn-soft);border-radius:4px;padding:1px 6px;font-weight:600}
.ed-row{display:flex;justify-content:space-between;align-items:center;gap:8px;margin:8px 0;font-size:13px}.ed-row input,.ed-row select{width:140px;height:32px;box-sizing:border-box;padding:0 8px;border:1px solid var(--ed-edge);box-shadow:var(--ed-shadow);border-radius:4px;font:inherit}.ed-row input[type=color]{width:44px;height:30px;padding:2px}
.ed-styles,.ed-history,.ed-bp{padding:0 14px 14px}.ed-styles .ed-panel-head,.ed-history .ed-panel-head{margin:0 -14px 8px}
.ed-show{display:flex;gap:12px;font-size:13px}
.ed-empty{padding:28px;background:var(--ed-bg);color:var(--ed-muted);text-align:center}
.ed-custom{display:flex;flex-direction:column;gap:4px;padding:28px;border:1.5px dashed #84adff;background:var(--ed-accent-soft);color:#00359e;text-align:center}
.ed-version{display:flex;justify-content:space-between;gap:10px;padding:10px 0;border-bottom:1px solid var(--ed-line)}.ed-version p{margin:2px 0 0}.ed-current{margin-left:8px;font-size:11px;background:var(--ed-ok-bg);color:var(--ed-ok-text);border-radius:999px;padding:1px 8px}
.ed-chip-btn{border:1px solid var(--ed-edge);box-shadow:var(--ed-shadow);background:var(--ed-surface);border-radius:4px;height:28px;padding:0 9px;font-size:12.5px}
.ed-add-cols{display:grid;grid-template-columns:180px 1fr;min-height:0;flex:1}
.ed-cats{display:flex;flex-direction:column;padding:8px;border-right:1px solid var(--ed-line)}.ed-cats button{border:0;background:none;text-align:left;height:32px;padding:0 10px;border-radius:4px;color:var(--ed-text-2);font-size:13px}.ed-cats button[aria-pressed=true]{background:var(--ed-accent-soft);color:var(--ed-accent);font-weight:500}
.ed-tiles-wrap{padding:10px;overflow:auto}.ed-search{width:100%;box-sizing:border-box;height:32px;padding:0 10px;border:1px solid var(--ed-edge);box-shadow:var(--ed-shadow);border-radius:4px;font:inherit;margin-bottom:10px}
.ed-tiles{display:grid;grid-template-columns:repeat(3,minmax(0,1fr));gap:8px}.ed-tile-wide{grid-column:span 3;align-items:stretch}.ed-preview{align-self:stretch;height:118px;min-width:0;border-radius:6px;border:1px solid var(--ed-line);background:#fff;overflow:hidden}.ed-tile{display:flex;flex-direction:column;align-items:center;gap:6px;padding:12px 6px;border:1px solid var(--ed-line);border-radius:10px;background:var(--ed-surface);font-size:12.5px;color:var(--ed-text-2)}.ed-tile:hover{border-color:var(--ed-accent)}
.ed-tile-icon{width:30px;height:30px;border-radius:8px;background:var(--ed-bg);display:flex;align-items:center;justify-content:center;font-weight:700;color:var(--ed-accent)}
.ed-link select,.ed-link input,.ed-image input{width:100%}.ed-image-shown{max-width:100%;max-height:120px;object-fit:contain;border-radius:6px;border:1px solid var(--ed-line);background:var(--ed-surface-subtle)}.ed-image-none{padding:18px;text-align:center;border:1px dashed var(--ed-edge);border-radius:6px;color:var(--ed-muted)}.ed-image-actions{display:flex;gap:6px;flex-wrap:wrap}.ed-image-actions button,.ed-link-btn{padding:4px 10px;border:1px solid var(--ed-edge);border-radius:6px;background:var(--ed-surface);color:var(--ed-text);font:inherit;font-size:12.5px;cursor:pointer}.ed-library{display:flex;flex-direction:column;gap:6px}.ed-library-grid{display:grid;grid-template-columns:repeat(3,1fr);gap:6px;max-height:240px;overflow:auto}.ed-library-grid button{padding:0;border:1px solid var(--ed-line);border-radius:6px;overflow:hidden;aspect-ratio:1;background:var(--ed-surface-subtle);cursor:pointer}.ed-library-grid img{width:100%;height:100%;object-fit:cover}
.ed-look{gap:8px}.ed-box{position:relative;border:1px dashed var(--ed-edge);border-radius:6px;padding:22px 34px;font-size:11px}.ed-box em{position:absolute;top:3px;left:6px;font-style:normal;color:var(--ed-muted)}.ed-box-padding{background:var(--ed-surface-subtle)}.ed-box-core{height:18px;border-radius:4px;background:var(--ed-accent-soft)}.ed-box-in{position:absolute;width:34px!important;height:20px!important;padding:0 2px!important;text-align:center;font-size:11px!important;border:0!important;background:transparent;box-shadow:none!important}.ed-box-t{top:1px;left:calc(50% - 17px)}.ed-box-b{bottom:1px;left:calc(50% - 17px)}.ed-box-l{left:1px;top:calc(50% - 10px)}.ed-box-r{right:1px;top:calc(50% - 10px)}.ed-look-row{display:flex;gap:8px}.ed-look-row label{display:flex;flex-direction:column;gap:3px;flex:1;font-size:12px}.ed-look-row input,.ed-look-row select{width:100%;min-width:0}
.ed-swatches{display:flex;flex-wrap:wrap;align-items:center;gap:6px}.ed-swatch{width:24px;height:24px;border-radius:50%;border:1px solid var(--ed-edge);cursor:pointer;padding:0}.ed-swatch[aria-pressed=true]{outline:2px solid var(--ed-accent-text);outline-offset:2px}.ed-swatches input[type=color]{width:28px;height:28px;padding:0;border:1px solid var(--ed-edge);border-radius:6px;background:none;cursor:pointer}.ed-field select{height:32px;border:1px solid var(--ed-edge);border-radius:4px;font:inherit;background:var(--ed-surface);color:var(--ed-text)}
.ed-field{display:flex;flex-direction:column;gap:4px;font-size:13px;color:var(--ed-text-2)}.ed-field input{height:32px;box-sizing:border-box;padding:0 10px;border:1px solid var(--ed-edge);box-shadow:var(--ed-shadow);border-radius:4px;font:inherit}
.ed-missing{background:var(--ed-warn-bg);border:1px solid #fedf89;border-radius:10px;padding:8px 10px;font-size:13px;margin:6px 0}.ed-missing ul{margin:4px 0 0;padding-left:18px}
.ed-changes{background:var(--ed-bg);border:1px solid var(--ed-line);border-radius:12px;padding:8px 10px;margin-top:6px}.ed-changes-head{display:flex;justify-content:space-between;align-items:center;margin-bottom:4px}.ed-change{font-size:13px;padding:3px 0;color:var(--ed-text-2)}
.ed-draft{margin:0 0 10px;border:1px solid var(--ed-line);border-radius:10px;padding:10px 12px;display:flex;flex-direction:column;gap:6px;background:var(--ed-surface-subtle)}.ed-draft p{margin:0}.ed-draft-stopped{border-color:#fda29b}.ed-draft-actions{display:flex;gap:8px}.ed-draft-behind{display:flex;align-items:center;gap:8px;justify-content:space-between}
.ed-plan{list-style:none;margin:0;padding:0;display:flex;flex-direction:column;gap:4px}.ed-plan li{display:grid;grid-template-columns:18px 1fr auto;gap:6px;align-items:center;font-size:13px}.ed-plan li .ed-hint{margin:0}.ed-plan-mark{color:var(--ed-muted);text-align:center}.ed-plan-done .ed-plan-mark,.ed-plan-written .ed-plan-mark{color:var(--ed-ok-text)}.ed-plan-writing .ed-plan-mark{color:var(--ed-accent);animation:ed-pulse 1.2s ease-in-out infinite}@keyframes ed-pulse{50%{opacity:.35}}.ed-plan-failed .ed-plan-mark{color:#d92d20}.ed-plan li[aria-current=page] .ed-plan-title{font-weight:600}@keyframes ed-pulse{50%{opacity:.35}}@media (prefers-reduced-motion:reduce){.ed-plan-mark{animation:none!important}}.ed-chip{display:inline-flex;align-items:center;gap:4px;background:var(--ed-accent-soft);color:var(--ed-accent-text);border-radius:999px;height:22px;padding:0 8px;font-size:12px;font-weight:500}.ed-chip button{border:0;background:none;color:inherit;padding:0 0 0 2px}
`;

function start(init: Init) {
  const theme = (dark: boolean) => {
    document.documentElement.classList.toggle('ed-dark', dark);
    document.documentElement.classList.toggle('dark', dark);
    document.documentElement.classList.toggle('light', !dark);
  };
  theme(init.theme === 'dark');
  const appOrigin = URL.canParse(init.api) ? new URL(init.api).origin : '';
  window.addEventListener('message', (event: MessageEvent<unknown>) => {
    const d = event.data as { type?: unknown; theme?: unknown } | null;
    if (event.source === window.parent && event.origin === appOrigin && d?.type === 'mados-editor-theme') theme(d.theme === 'dark');
  });
  const style = document.createElement('style');
  style.textContent = SHELL_CSS;
  document.head.append(style);
  const root = document.getElementById('root');
  if (root) createRoot(root).render(h(Editor, { init }));
}

const fragment = new URLSearchParams(window.location.hash.slice(1));
if (fragment.get('token')) {
  history.replaceState(null, '', window.location.pathname + window.location.search);
  start({
    token: fragment.get('token') ?? '',
    api: fragment.get('api') ?? '',
    subAccountId: fragment.get('sub') ?? '',
    projectId: fragment.get('project') ?? '',
    pageId: fragment.get('page') ?? new URLSearchParams(window.location.search).get('page') ?? '',
    mode: fragment.get('mode') === 'read-only' ? 'read-only' : 'edit',
    parts: [],
    theme: fragment.get('theme') === 'dark' ? 'dark' : 'light',
  });
} else {
  window.addEventListener('message', function once(event: MessageEvent<unknown>) {
    const init = event.data as Partial<Init> & { type?: string };
    if (init.type !== 'mados-editor-init' || typeof init.token !== 'string') return;
    window.removeEventListener('message', once);
    start(init as Init);
  });
  window.parent.postMessage({ type: 'mados-editor-ready' }, '*');
}

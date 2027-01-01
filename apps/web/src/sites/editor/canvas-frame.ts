// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

export interface Part {
  id: string;
  path: string;
  field: string;
  component: string;
  style: string | null;
  value?: string;
  nodeId?: string;
  item?: string;
  source?: string;
}

export interface Canvas {
  sourceHash: string;
  html: string;
  forms?: Record<string, string>;
  revision: number;
  elements: Part[];
}

export interface Selection {
  part: Part;
  element: HTMLElement;
}

function inert(html: string) {
  const template = document.createElement('template');
  template.innerHTML = html;
  for (const node of template.content.querySelectorAll('script,link,base,meta,object,embed,template,portal,frame,frameset')) node.remove();
  for (const node of template.content.querySelectorAll('*')) {
    for (const attr of node.getAttributeNames()) {
      if (/^on|^(srcdoc|autofocus|contenteditable|formaction|action|ping|name|target|download|popover|data-canvas-.*)$/i.test(attr)) node.removeAttribute(attr);
    }
  }
  return template;
}

export function fitForms(doc: Document) {
  for (const frame of doc.querySelectorAll<HTMLIFrameElement>('iframe[data-form]')) {
    const body = frame.contentDocument?.body;
    if (body?.childElementCount) {
      frame.style.minHeight = '0';
      frame.style.height = `${Math.ceil(body.getBoundingClientRect().height)}px`;
    }
  }
}

export function inertPage({ html, forms }: Pick<Canvas, 'html' | 'forms'>, embedNote = '') {
  const root = getComputedStyle(document.documentElement);
  const accent = root.getPropertyValue('--accent');
  const muted = root.getPropertyValue('--text-secondary');
  const quiet = root.getPropertyValue('--bg');
  const template = inert(html);
  for (const time of template.content.querySelectorAll<HTMLTimeElement>('.ps-webinar-slot time')) time.textContent = new Date(time.dateTime).toLocaleString(undefined, { dateStyle: 'full', timeStyle: 'short' });
  for (const node of template.content.querySelectorAll('iframe')) {
    node.removeAttribute('src');
    node.removeAttribute('loading');
    const form = forms?.[node.dataset['form'] ?? ''];
    if (form) node.setAttribute('srcdoc', `<html class="${/<html[^>]* class="([\w -]*)"/.exec(form)?.[1] ?? ''}"><body>${inert(form).innerHTML}</body></html>`);
    else if (embedNote) node.setAttribute('srcdoc', `<style>body{margin:0;height:100vh;display:grid;place-items:center;font:14px/1.5 system-ui,sans-serif;color:${muted};background:${quiet};text-align:center;padding:0 24px;box-sizing:border-box}</style><p>${new Option(embedNote).innerHTML}</p>`);
  }
  return `<!doctype html><html><head><meta http-equiv="Content-Security-Policy" content="default-src 'none'; img-src https: data:; media-src https:; style-src 'unsafe-inline'; font-src https: data:; base-uri 'none'; form-action 'none'"><meta name="referrer" content="no-referrer"><meta name="viewport" content="width=device-width,initial-scale=1"></head><body>${template.innerHTML}
    <style>html{scroll-padding:80px 0 200px}body{padding-bottom:124px!important}iframe{pointer-events:none}
    [data-ps-path], [data-ps-field]{cursor:pointer}
    [data-canvas-hover]{outline:1px solid ${accent}!important;outline-offset:3px}
    [data-canvas-selected]{outline:2px solid ${accent}!important;outline-offset:4px}
    [data-canvas-working]{outline:2px solid ${accent}!important;outline-offset:5px}
    [data-canvas-working=changed]{box-shadow:0 0 0 10px color-mix(in srgb,${accent} 14%,transparent)!important}
    [contenteditable]{cursor:text;white-space:pre-wrap}
    @media(max-width:600px){body{padding-bottom:230px!important}}</style></body></html>`;
}

export const isPicture = (part: Part) => /(^|\/)(image|src|avatar|logo)$/.test(part.field);

export function indexPage(doc: Document, canvas: Canvas): Selection[] {
  const bindings = new Map(canvas.elements.map((part) => [part.path + ':' + part.field, part]));
  const all: Selection[] = [];
  const seen = new Set<string>();
  const ambiguous = new Set<string>();
  for (const element of doc.querySelectorAll('[data-ps-path]')) {
    const path = element.getAttribute('data-ps-path') ?? '';
    if (seen.has(path)) ambiguous.add(path);
    seen.add(path);
  }
  for (const element of doc.querySelectorAll<HTMLElement>('[data-ps-path],[data-ps-field]')) {
    const owner = element.closest('[data-ps-path]');
    const key = owner?.getAttribute('data-ps-path');
    if (!key || ambiguous.has(key)) continue;
    const section = bindings.get(key + ':');
    if (section && element === owner) all.push({ element, part: section });
    const field = element.getAttribute('data-ps-field');
    const part = field ? bindings.get(key + ':' + field) : null;
    if (part) all.push({ element, part });
  }
  return all;
}

export function atPoint(parts: Selection[], event: MouseEvent) {
  const target = event.target as HTMLElement | null;
  if (!target?.closest) return;
  const embed = [...target.querySelectorAll('iframe')].find((frame) => {
    const box = frame.getBoundingClientRect();
    return event.clientX >= box.left && event.clientX <= box.right && event.clientY >= box.top && event.clientY <= box.bottom;
  });
  return parts.findLast((s) => s.element.contains(embed ?? target));
}

export function beginTyping(selection: Selection, typed: (value: string) => void, done: (value: string) => void) {
  const { element, part } = selection;
  if (part.value === undefined || element.isContentEditable || isPicture(part)) return false;
  const before = part.value;
  const initial = element.innerHTML;
  element.contentEditable = 'plaintext-only';
  element.innerText = before;
  element.focus();
  const range = element.ownerDocument.createRange();
  range.selectNodeContents(element);
  const active = element.ownerDocument.getSelection();
  active?.removeAllRanges();
  active?.addRange(range);
  let cancel = false;
  const read = () => element.innerText.trim();
  function input() {
    typed(read());
  }
  function key(e: KeyboardEvent) {
    if (e.key === 'Escape' || (e.key === 'Enter' && !e.shiftKey && !e.isComposing)) {
      e.preventDefault();
      e.stopPropagation();
      cancel = e.key === 'Escape';
      element.blur();
    }
  }
  element.addEventListener('keydown', key);
  element.addEventListener('input', input);
  element.addEventListener('blur', () => {
    const value = cancel ? before : read();
    element.removeEventListener('keydown', key);
    element.removeEventListener('input', input);
    element.removeAttribute('contenteditable');
    element.innerHTML = initial;
    if (value !== before) element.innerText = value;
    done(value);
  }, { once: true });
  return true;
}

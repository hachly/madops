// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: MIT

export interface Selected {
  text: string;
  links: string[];
}

export function readSelection(): Selected | null {
  const most = 4000;
  const box = document.activeElement;
  if (box instanceof HTMLTextAreaElement || (box instanceof HTMLInputElement && ['text', 'search', 'tel', 'url'].includes(box.type))) {
    const text = box.value.slice(box.selectionStart ?? 0, box.selectionEnd ?? 0);
    if (text.trim()) return { text: text.slice(0, most), links: [] };
  }
  const selection = getSelection();
  if (!selection || selection.rangeCount === 0 || !selection.toString().trim()) return null;
  const range = selection.getRangeAt(0);
  const around = range.commonAncestorContainer;
  const element = around instanceof Element ? around : around.parentElement;
  const inside = element ? [...element.querySelectorAll('a[href]')].filter((a) => range.intersectsNode(a)) : [];
  const above = element?.closest('a[href]');
  const links = (above ? [above, ...inside] : inside).map((a) => a.getAttribute('href') ?? '').filter((href) => /^(mailto|tel):/i.test(href));
  return { text: selection.toString().slice(0, most), links: links.slice(0, 10).map((href) => href.slice(0, 400)) };
}

export interface SomeoneSeen {
  name: string;
  text: string;
  links: string[];
}

export function readPeople(): SomeoneSeen[] {
  const most = 60;
  const seen: SomeoneSeen[] = [];
  const add = (name: unknown, text: string, links: string[]): void => {
    if (seen.length < most) seen.push({ name: typeof name === 'string' ? name.trim().slice(0, 200) : '', text: text.slice(0, 2000), links: links.slice(0, 6).map((link) => link.slice(0, 400)) });
  };
  const list = (value: unknown): unknown[] => (Array.isArray(value) ? (value as unknown[]) : value === undefined ? [] : [value]);
  const written = (value: unknown): string[] => list(value).filter((one) => typeof one === 'string');

  let left = 3000;
  const walk = (node: unknown): void => {
    if (left-- < 0 || node === null || typeof node !== 'object') return;
    if (Array.isArray(node)) return node.forEach(walk);
    const thing = node as Record<string, unknown>;
    if (written(thing['@type']).includes('Person')) {
      const named = written(thing['name'])[0] ?? [...written(thing['givenName']), ...written(thing['familyName'])].join(' ');
      add(named, '', [...written(thing['email']).map((email) => `mailto:${email.replace(/^mailto:/i, '')}`), ...written(thing['telephone']).map((phone) => `tel:${phone}`)]);
    }
    Object.values(thing).forEach(walk);
  };
  for (const script of [...document.querySelectorAll('script[type="application/ld+json"]')].slice(0, 20)) {
    try {
      walk(JSON.parse((script.textContent ?? '').slice(0, 500_000)));
    } catch {
    }
  }

  const marked = '[itemtype$="schema.org/Person"], .h-card, .vcard';
  const value = (inside: Element, selector: string): string[] =>
    [...inside.querySelectorAll(selector)].map((part) => (part.getAttribute('content') ?? part.getAttribute('href') ?? (part as HTMLElement).innerText).replace(/^(mailto|tel):/i, '')).slice(0, 3);
  for (const card of [...document.querySelectorAll(marked)].slice(0, most)) {
    const name = card.querySelector('[itemprop="name"], .p-name, .fn');
    add(name?.getAttribute('content') ?? (name as HTMLElement | null)?.innerText, '', [
      ...value(card, '[itemprop="email"], .u-email, .email').map((email) => `mailto:${email}`),
      ...value(card, '[itemprop="telephone"], .p-tel, .tel').map((phone) => `tel:${phone}`),
    ]);
  }

  const reach = 'a[href^="mailto:" i], a[href^="tel:" i]';
  const hrefs = (inside: Element, scheme: string): Set<string> => new Set([...inside.querySelectorAll(`a[href^="${scheme}:" i]`)].map((a) => (a.getAttribute('href') ?? '').split('?')[0]?.toLowerCase() ?? ''));
  const taken: Element[] = [];
  for (const link of [...document.querySelectorAll<HTMLAnchorElement>(reach)].slice(0, 400)) {
    if (seen.length >= most || taken.some((card) => card.contains(link))) continue;
    let card: HTMLElement = link;
    for (let above = link.parentElement; above && above !== document.body; above = above.parentElement) {
      if (hrefs(above, 'mailto').size > 1 || hrefs(above, 'tel').size > 2 || above.innerText.length > 600) break;
      card = above;
    }
    taken.push(card);
    const inside = card === link ? [link] : [...card.querySelectorAll(reach)];
    add('', card.innerText, inside.map((a) => a.getAttribute('href') ?? ''));
  }

  for (const link of [...document.querySelectorAll('a[href^="data:text/vcard" i], a[href^="data:text/x-vcard" i]')].slice(0, most)) {
    try {
      const [, type = '', body = ''] = /^data:([^,]*),(.*)$/is.exec((link.getAttribute('href') ?? '').slice(0, 20_000)) ?? [];
      add('', /;base64/i.test(type) ? new TextDecoder().decode(Uint8Array.from(atob(body), (c) => c.charCodeAt(0))) : decodeURIComponent(body), []);
    } catch {
    }
  }
  return seen;
}

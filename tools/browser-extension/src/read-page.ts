// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: MIT

export interface Mark {
  text: string;
  label: string;
  link: string;
  id: string;
}

export interface Seen {
  address: string;
  title: string;
  marks: Record<string, Mark[]>;
  told: string[];
}

export function readPage(looks: Record<string, string>): Seen {
  const words = (value: unknown, most: number): string => (typeof value === 'string' ? value.trim().slice(0, most) : '');
  const marks: Record<string, Mark[]> = {};
  for (const [name, selector] of Object.entries(looks)) {
    marks[name] = [...document.querySelectorAll<HTMLElement>(selector)].slice(0, 6).map((element) => ({
      text: words(element.innerText, 2000) || words(element.getAttribute('content'), 2000),
      label: words(element.getAttribute('aria-label'), 400),
      link: words((element as HTMLAnchorElement).href, 1500),
      id: words(element.getAttribute('data-item-id'), 200),
    }));
  }
  const told = [...document.querySelectorAll('script[type="application/ld+json"]')].slice(0, 20).map((script) => (script.textContent ?? '').slice(0, 300_000));

  const scoped = (scope: Element, depth: number): Record<string, unknown> => {
    const node: Record<string, unknown> = { '@type': (scope.getAttribute('itemtype') ?? '').split('/').at(-1) };
    for (const part of [...scope.querySelectorAll<HTMLElement>('[itemprop]')].slice(0, 200)) {
      if (part.parentElement?.closest('[itemscope]') !== scope) continue;
      const value = part.hasAttribute('itemscope') ? (depth > 3 ? '' : scoped(part, depth + 1)) : (part.getAttribute('content') ?? part.getAttribute('href') ?? words(part.innerText, 500));
      for (const name of (part.getAttribute('itemprop') ?? '').split(/\s+/)) if (/^[a-z]+$/i.test(name)) node[name] ??= value;
    }
    return node;
  };
  const scopes = [...document.querySelectorAll('[itemscope][itemtype*="schema.org/"]:not([itemprop])')].filter((scope) => !scope.parentElement?.closest('[itemscope]'));
  for (const scope of scopes.slice(0, 20)) told.push(JSON.stringify(scoped(scope, 0)).slice(0, 300_000));

  return { address: location.href, title: words(document.title, 500), marks, told };
}

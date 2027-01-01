// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { Parser } from 'htmlparser2';
import { type Network } from '@mados/code-runtime';
import type { SiteNode } from './format.ts';
import type { StartPage } from './starters.ts';

export type { Network };

const MAX_COMPONENTS = 400;

const DROPPED: Readonly<Record<string, string>> = { script: 'script', noscript: 'script', form: 'form', iframe: 'frame', object: 'embedded object', embed: 'embedded object', style: 'style sheet', template: 'template' };
const SECTIONS = new Set(['section', 'header', 'footer', 'main', 'article', 'aside']);

export function readPage(html: string, base: URL): { pages: StartPage[]; notes: string[] } {
  const dropped = new Map<string, number>();
  const sections: SiteNode[][] = [[]];
  let skipping = 0;
  let title = '';
  let inTitle = false;
  let text: { tag: string; text: string } | null = null;
  let link: { href: string; text: string } | null = null;
  let count = 0;
  const current = () => sections[sections.length - 1] ?? [];
  const push = (node: SiteNode) => {
    if (count >= MAX_COMPONENTS) return;
    count++;
    current().push(node);
  };
  const absolute = (href: string): string | null => {
    try {
      const target = new URL(href, base);
      return target.protocol === 'https:' || target.protocol === 'http:' ? target.href : null;
    } catch {
      return null;
    }
  };
  const parser = new Parser(
    {
      onopentag(name, attributes) {
        const what = DROPPED[name];
        if (what !== undefined) {
          dropped.set(what, (dropped.get(what) ?? 0) + 1);
          skipping++;
          return;
        }
        if (skipping > 0) return;
        if (name === 'title') inTitle = true;
        else if (SECTIONS.has(name) && current().length > 0) sections.push([]);
        else if (/^h[1-6]$/.test(name) || name === 'p' || name === 'li' || name === 'blockquote') text = { tag: name, text: '' };
        else if (name === 'a' && typeof attributes['href'] === 'string' && text === null) {
          const href = absolute(attributes['href']);
          if (href !== null) link = { href, text: '' };
        } else if (name === 'img' && typeof attributes['src'] === 'string') {
          const src = absolute(attributes['src']);
          if (src !== null) push({ type: 'image', props: { src, alt: attributes['alt'] ?? '' } });
        }
      },
      ontext(chunk) {
        if (skipping > 0) return;
        if (inTitle) title += chunk;
        if (text) text.text += chunk;
        else if (link) link.text += chunk;
      },
      onclosetag(name) {
        if (DROPPED[name] !== undefined) {
          skipping = Math.max(0, skipping - 1);
          return;
        }
        if (skipping > 0) return;
        if (name === 'title') inTitle = false;
        const open = text;
        if (open && name === open.tag) {
          const words = open.text.replace(/\s+/g, ' ').trim();
          if (words !== '') push(/^h[1-6]$/.test(name) ? { type: 'heading', props: { text: words, level: Math.min(3, Number(name.slice(1))) } } : { type: 'text', props: { text: words } });
          text = null;
        }
        const anchor = link;
        if (anchor && name === 'a') {
          const words = anchor.text.replace(/\s+/g, ' ').trim();
          if (words !== '') push({ type: 'button', props: { text: words, href: anchor.href } });
          link = null;
        }
      },
    },
    { decodeEntities: true },
  );
  parser.write(html);
  parser.end();
  const body = sections.filter((s) => s.length > 0).map((children) => ({ type: 'section', children }));
  const notes = [...dropped.entries()].map(([what, n]) => `Left out ${n} ${what}${n === 1 ? '' : 's'} from ${base.host}: nothing from the source runs here.`);
  return { pages: [{ name: title.trim().slice(0, 120) || 'Home', path: '/', file: { format: 1, kind: 'web', body: body.length > 0 ? body : [{ type: 'section', children: [] }] } }], notes };
}

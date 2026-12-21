// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { createHash } from 'node:crypto';
import { Parser } from 'htmlparser2';
import type { Files } from './format.ts';
import type { BuiltFile } from './render/render.ts';

export interface StaticPage {
  id: string;
  name: string;
  path: string;
  title: string;
  description: string;
  canonical: string | null;
  base: string | null;
  noindex: boolean;
  nofollow: boolean;
  headings: number;
  missingAlt: number;
  broken: string[];
}

export function uploadedPages(files: Files): StaticPage[] | undefined {
  const raw = files['static.upload'];
  return raw ? (JSON.parse(raw) as { pages?: StaticPage[] }).pages : undefined;
}

function pageId(key: string, name: string): string {
  const hash = createHash('sha256').update(`${key}/${name}`).digest('hex');
  return `${hash.slice(0, 8)}-${hash.slice(8, 12)}-8${hash.slice(13, 16)}-a${hash.slice(17, 20)}-${hash.slice(20, 32)}`;
}

export function staticPages(files: Record<string, BuiltFile>, key: string): StaticPage[] {
  const pages: StaticPage[] = [];
  for (const name of Object.keys(files).sort()) {
    const file = files[name];
    if (!file?.contentType.startsWith('text/html')) continue;
    const path = '/' + name.split('/').map(encodeURIComponent).join('/').replace(/(^|\/)index\.html$/, '$1');
    const page: StaticPage = {
      id: pageId(key, name), name, path, title: '', description: '', canonical: null, base: null,
      noindex: name === '404.html', nofollow: false, headings: 0, missingAlt: 0, broken: [],
    };
    const ids = new Set<string>();
    const links = new Set<string>();
    let inTitle = false;
    let skipped = 0;
    new Parser({
      onopentag(tag, attrs) {
        if (tag === 'template' || tag === 'svg') skipped++;
        if (skipped) return;
        if (attrs['id']) ids.add(attrs['id']);
        const href = attrs['href']?.trim();
        if (tag === 'title' && !page.title) inTitle = true;
        if (tag === 'base' && href) page.base ??= href;
        if (tag === 'link' && href && attrs['rel']?.toLowerCase().split(/\s+/).includes('canonical')) page.canonical ??= href;
        if (tag === 'meta') {
          const key = attrs['name']?.trim().toLowerCase();
          const value = attrs['content']?.trim() ?? '';
          if (key === 'description' && !page.description) page.description = value;
          if (key === 'robots' || key === 'googlebot') {
            const tokens = value.toLowerCase().split(/[\s,]+/);
            page.noindex ||= tokens.includes('noindex') || tokens.includes('none');
            page.nofollow ||= tokens.includes('nofollow') || tokens.includes('none');
          }
        }
        if (tag === 'h1') page.headings++;
        if (tag === 'img' && attrs['src'] && attrs['alt'] === undefined) page.missingAlt++;
        if (tag === 'a' && href && href !== '#') links.add(href);
      },
      ontext(value) { if (inTitle) page.title += value; },
      onclosetag(tag) {
        if (tag === 'template' || tag === 'svg') skipped--;
        if (tag === 'title') inTitle = false;
      },
    }).end(Buffer.from(file.body, 'base64').toString('utf8'));
    page.title = page.title.trim();
    const address = new URL(path, 'https://site.invalid');
    const base = page.base ? URL.parse(page.base, address.href) ?? address : address;
    for (const link of links) {
      const url = URL.parse(link, base.href);
      if (!url || url.origin !== address.origin) continue;
      let target: string;
      try {
        target = decodeURIComponent(url.pathname);
        if (target === decodeURIComponent(path) && url.hash && !ids.has(decodeURIComponent(url.hash.slice(1)))) page.broken.push(link);
      } catch { continue; }
      const local = target.replace(/^\/+|\/+$/g, '');
      if (local && !Object.hasOwn(files, local) && !Object.hasOwn(files, local + '/index.html') && !['robots.txt', 'sitemap.xml'].includes(local)) page.broken.push(link);
    }
    pages.push(page);
  }
  return pages;
}

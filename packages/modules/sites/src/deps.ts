// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import type { Turnstile } from '@mados/tools';
import type { CodeRuntime } from '@mados/code-runtime';
import type * as z from 'zod';
import { uploadedPages } from './static-seo.ts';
import { readComponent } from './components.ts';
import { contentPath, fileKind, pageOf, siteOf, stylesOf, type Files } from './format.ts';
import type { Project, SitePage } from './schemas.ts';
import type { ProjectRow } from './store.ts';

export interface Deps {
  turnstile?: Turnstile;
  now: () => number;
  codeRuntime: CodeRuntime;
  previewKey: Buffer;
  sitesDomain: string;
  previewDomain: string;
  sitesScheme: 'https' | 'http';
  formBase: string;
}

export const nowIso = (deps: Deps) => new Date(deps.now()).toISOString();

export function siteUrl(deps: Deps, siteKey: string): string {
  return `${deps.sitesScheme}://${siteKey}.${deps.sitesDomain}/`;
}

export function componentsOf(files: Files): { name: string; path: string; editable: { name: string; type: string }[] }[] {
  const out: { name: string; path: string; editable: { name: string; type: string }[] }[] = [];
  for (const path of Object.keys(files).sort()) {
    if (fileKind(path) !== 'component') continue;
    const read = readComponent(path, files[path] ?? '');
    if (read.info) out.push({ name: read.info.name, path, editable: read.info.editable.map((e) => ({ name: e.name, type: e.type })) });
  }
  return out;
}

export function pagesOut(row: Pick<ProjectRow, 'type' | 'files'>): z.input<typeof SitePage>[] {
  const uploaded = uploadedPages(row.files);
  if (uploaded) return uploaded.map((p) => ({
    id: p.id, name: p.name, path: p.path, document: { format: 1, kind: 'web', body: [] },
    seo: { title: p.title || null, description: p.description || null, image: null, canonical: p.canonical, noindex: p.noindex, nofollow: p.nofollow },
    next: null, notFound: p.name === '404.html', translated: [],
  }));
  const site = siteOf(row.files);
  const languages = site.languages.others;
  return site.pages.map((entry, i) => {
    const page = pageOf(row.files, entry.id) ?? { format: 1 as const, kind: 'web' as const, body: [] };
    const next = site.pages[i + 1];
    return {
      id: entry.id,
      name: entry.name,
      path: entry.path,
      document: { format: page.format, kind: page.kind, body: page.body },
      seo: { title: page.seo?.title ?? null, description: page.seo?.description ?? null, image: page.seo?.image ?? null, canonical: page.seo?.canonical ?? null, noindex: page.seo?.noindex === true, nofollow: page.seo?.nofollow === true },
      next: row.type === 'funnel' && next ? next.id : null,
      notFound: site.notFound === entry.id,
      translated: languages.filter((language) => Object.hasOwn(row.files, contentPath(language, entry.id))),
    };
  });
}

export function projectOut(deps: Deps, row: ProjectRow): z.input<typeof Project> {
  const url = siteUrl(deps, row.site_key);
  const site = siteOf(row.files);
  const styles = stylesOf(row.files);
  const live = row.live === null || row.deleted_at !== null ? null : row.live;
  return {
    id: row.id,
    type: row.type,
    source: row.files['static.upload'] === undefined ? 'rendered' : 'static',
    name: row.name,
    status: row.published ? 'published' : 'draft',
    version: row.draft_version,
    styles: { tokens: styles.tokens, css: styles.css, fonts: styles.fonts },
    components: componentsOf(row.files),
    pages: pagesOut(row),
    languages: site.languages,
    domain: row.domain,
    live: live === null ? null : { version: live.version, url, publishedAt: live.publishedAt, publishedBy: { kind: live.publishedBy.kind, id: live.publishedBy.id }, sendLimit: live.grantId !== null },
    notes: site.notes,
    formId: row.form_id,
    deletedAt: row.deleted_at?.toISOString() ?? null,
    purgeAt: row.purge_at?.toISOString() ?? null,
    createdAt: row.created_at.toISOString(),
    updatedAt: row.updated_at.toISOString(),
  };
}

// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import * as z from 'zod';

export interface Problem {
  path: string;
  message: string;
}

export const MAX_FILES = 500;
export const MAX_PROJECT_BYTES = 20_000_000;

export const SITE_FILE = 'site.json';
export const STYLE_FILE = 'styles.json';

const UUID = '[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}';
const PAGE_FILE = new RegExp(`^pages/(${UUID})\\.json$`);
const CONTENT_FILE = new RegExp(`^content/([a-z]{2})/(${UUID})\\.json$`);
const COMPONENT_FILE = /^components\/([A-Z][A-Za-z0-9]{0,63})\.(jsx|tsx)$/;
const ASSET_FILE = /^assets\/(?:[A-Za-z0-9][A-Za-z0-9._-]{0,99}\/){0,8}[A-Za-z0-9][A-Za-z0-9._-]{0,99}$/;

export type FileKind = 'site' | 'style' | 'page' | 'component' | 'content' | 'asset';

export function fileKind(path: string): FileKind | null {
  if (path === SITE_FILE) return 'site';
  if (path === STYLE_FILE) return 'style';
  if (PAGE_FILE.test(path)) return 'page';
  if (COMPONENT_FILE.test(path)) return 'component';
  if (CONTENT_FILE.test(path)) return 'content';
  if (ASSET_FILE.test(path) && !path.split('/').some((part) => part === '..' || part === '.')) return 'asset';
  return null;
}

export const visibleFile = (path: string) => path !== SITE_FILE && path !== 'static.upload';

export interface SiteNode {
  type: string;
  props?: Record<string, unknown> | undefined;
  children?: SiteNode[] | undefined;
}

export const SiteNode: z.ZodType<SiteNode> = z.lazy(() => z.object({ type: z.string().min(1), props: z.record(z.string(), z.unknown()).optional(), children: z.array(SiteNode).optional() }));

export const Seo = z
  .object({
    title: z.string().max(300).nullable().optional(),
    description: z.string().max(1000).nullable().optional(),
    image: z.string().max(2000).nullable().optional(),
    canonical: z.string().max(2000).nullable().optional(),
    noindex: z.boolean().optional(),
    nofollow: z.boolean().optional(),
  })
  .strict();
export type Seo = z.infer<typeof Seo>;

export const SCRIPT_PURPOSES = ['necessary', 'preferences', 'analytics', 'marketing'] as const;

export const Script = z
  .object({
    name: z.string().max(120),
    placement: z.enum(['head', 'body']),
    code: z.string(),
    purpose: z.enum(SCRIPT_PURPOSES).nullable().optional(),
    tracking: z.boolean().optional(),
  })
  .strict();
export type Script = z.infer<typeof Script>;

export const Code = z.object({ css: z.string().optional(), scripts: z.array(Script).max(50).optional() }).strict();
export type Code = z.infer<typeof Code>;

export const PageFile = z
  .object({ format: z.literal(1), kind: z.literal('web'), seo: Seo.optional(), code: Code.optional(), schema: z.array(z.record(z.string(), z.unknown())).optional(), body: z.array(SiteNode) })
  .strict();
export type PageFile = z.infer<typeof PageFile>;

export const MANIFEST_FILE = 'pages.json';


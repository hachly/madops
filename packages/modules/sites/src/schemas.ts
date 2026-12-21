// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { Id } from '@mados/record-core';
import * as z from 'zod';
import { PROJECT_TYPES } from './format.ts';
import { BoundedInstant } from '@mados/shared/local-time';

export { Id };

export const Instant = BoundedInstant;
export const ProjectType = z.enum(PROJECT_TYPES);
export const LIST_TYPES = [...PROJECT_TYPES, 'chat-widget', 'qr-code'] as const;
export const PageInput = { cursor: z.string().optional(), limit: z.coerce.number().int().min(1).max(200).optional() };

export const PrincipalRef = z.object({ kind: z.string(), id: z.string() });

export interface DocumentNode {
  type: string;
  props?: Record<string, unknown> | undefined;
  children?: DocumentNode[] | undefined;
}
export const DocumentNode: z.ZodType<DocumentNode> = z.lazy(() => z.object({ type: z.string().min(1), props: z.record(z.string(), z.unknown()).optional(), children: z.array(DocumentNode).optional() }));
export const Document = z.object({ format: z.number().int(), kind: z.literal('web'), body: z.array(DocumentNode) });

export const SeoOut = z.object({ title: z.string().nullable(), description: z.string().nullable(), image: z.string().nullable(), canonical: z.string().nullable(), noindex: z.boolean(), nofollow: z.boolean() });

export const SitePage = z.object({
  id: Id,
  name: z.string(),
  path: z.string(),
  document: Document,
  seo: SeoOut,
  next: Id.nullable(),
  notFound: z.boolean(),
  translated: z.array(z.string()),
});

export const Project = z.object({
  id: Id,
  type: ProjectType,
  source: z.enum(['rendered', 'static']),
  name: z.string(),
  status: z.enum(['draft', 'published']),
  version: z.number().int().positive(),
  styles: z.object({ tokens: z.record(z.string(), z.string()), css: z.string(), fonts: z.array(z.object({ family: z.string(), url: z.string() })) }),
  components: z.array(z.object({ name: z.string(), path: z.string(), editable: z.array(z.object({ name: z.string(), type: z.string() })) })),
  pages: z.array(SitePage),
  languages: z.object({ default: z.string(), others: z.array(z.string()) }),
  domain: z.string().nullable(),
  live: z.object({ version: z.number().int().positive(), url: z.url(), publishedAt: Instant, publishedBy: PrincipalRef, sendLimit: z.boolean() }).nullable(),
  notes: z.array(z.string()),
  formId: Id.nullable(),
  deletedAt: Instant.nullable(),
  purgeAt: Instant.nullable(),
  createdAt: Instant,
  updatedAt: Instant,
});

export const ListItem = z.object({
  id: Id,
  type: z.enum(LIST_TYPES),
  source: z.enum(['rendered', 'static']),
  name: z.string(),
  status: z.enum(['draft', 'published', 'active', 'off']),
  domain: z.string().nullable(),
  url: z.string().nullable(),
  formId: Id.nullable(),
  updatedAt: Instant,
  deletedAt: Instant.nullable(),
});

export const FileIn = z.object({ path: z.string().min(1).max(300), content: z.string() });
export const FileOut = z.object({ path: z.string(), kind: z.enum(['style', 'component', 'page', 'content', 'asset']), content: z.string() });
export const FileListed = FileOut.omit({ content: true });

export const Version = z.object({ version: z.number().int(), at: Instant, by: PrincipalRef, onBehalfOf: z.string().nullable(), summary: z.string(), restoredFrom: z.number().int().nullable(), commit: z.string().nullable() });

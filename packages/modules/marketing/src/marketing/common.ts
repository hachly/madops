// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { Id } from '@mados/record-core';
import * as z from 'zod';
import { type Row } from '../objects.ts';
export const SOCIAL_TOKEN = 'marketing.social-token';

export const StoredMedia = z.object({
  fileId: Id.nullable(),
  url: z.string(),
  kind: z.enum(['image', 'video']),
  seconds: z.number().nullable(),
  bytes: z.number().nullable(),
  name: z.string(),
});
export type Media = z.infer<typeof StoredMedia>;

export const Options = z
  .record(z.string().regex(/^[A-Za-z][A-Za-z0-9_]{0,63}$/, 'An option by the network\'s own name, such as "privacyLevel".'), z.union([z.string().max(5_000), z.number(), z.boolean(), z.null()]))
  .refine((o) => Object.keys(o).length <= 30, 'At most 30 options.');
export type Options = Record<string, string | number | boolean | null>;

export interface PostContent {
  text: string;
  media: Media[];
  link: string | null;
  firstComment: string | null;
  versions: Record<string, { text?: string; media?: Media[]; firstComment?: string | null; options?: Options }>;
  valueNames?: Record<string, string>;
}

export function contentOf(row: Row): PostContent {
  const c = (row['content'] ?? {}) as Partial<PostContent>;
  return {
    text: typeof c.text === 'string' ? c.text : '',
    media: Array.isArray(c.media) ? c.media : [],
    link: typeof c.link === 'string' ? c.link : null,
    firstComment: typeof c.firstComment === 'string' ? c.firstComment : null,
    versions: typeof c.versions === 'object' ? c.versions : {},
    ...(typeof c.valueNames === 'object' && c.valueNames !== null ? { valueNames: c.valueNames } : {}),
  };
}

export function versionFor(content: PostContent, accountId: string, takesComment = true): { text: string; media: Media[]; firstComment: string | null; link: string | null; options?: Options } {
  const v = content.versions[accountId] ?? {};
  return {
    text: v.text ?? content.text,
    media: v.media ?? content.media,
    firstComment: v.firstComment === undefined ? (takesComment ? content.firstComment : null) : v.firstComment,
    link: content.link,
    ...(v.options === undefined || Object.keys(v.options).length === 0 ? {} : { options: v.options }),
  };
}

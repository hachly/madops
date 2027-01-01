// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

export type MediaKind = 'image' | 'video' | 'audio' | 'document' | 'other';

export interface Link {
  url: string;
  expiresAt: string;
}

export interface MediaFile {
  id: string;
  name: string;
  kind: MediaKind;
  contentType: string;
  size: number;
  width: number | null;
  height: number | null;
  folderId: string | null;
  version: number;
  uploadedBy: string;
  thumbnail: Link | null;
  publicUrl: string;
  createdAt: string;
  deletedAt: string | null;
  purgeAt: string | null;
}

export interface MediaFolder {
  id: string;
  name: string;
  parentId: string | null;
}

export interface MediaFileDetail extends MediaFile {
  link: Link;
  usedIn: { kind: string; id: string; name: string }[] | null;
  versions: { version: number; size: number; width: number | null; height: number | null; createdAt: string; current: boolean }[];
}

export type ImageOperation =
  | { op: 'crop'; x: number; y: number; width: number; height: number }
  | { op: 'resize'; width: number; height: number }
  | { op: 'rotate'; degrees: 90 | 180 | 270 }
  | { op: 'flip'; axis: 'horizontal' | 'vertical' }
  | { op: 'adjust'; brightness?: number; contrast?: number; saturation?: number }
  | { op: 'text'; text: string; x: number; y: number; size?: number; color?: string };

export const MEDIA_READS = ['media.files.list', 'media.files.search', 'media.files.get'] as const;

export const EDITABLE: ReadonlySet<string> = new Set(['image/png', 'image/jpeg', 'image/gif']);

export const MEDIA_KINDS: readonly MediaKind[] =['image', 'video', 'audio', 'document', 'other'];

export const SORTS = ['nameAsc', 'nameDesc', 'smallest', 'largest', 'newest', 'oldest'] as const;
export type SortKey = (typeof SORTS)[number];

const byName = new Intl.Collator(undefined, { numeric: true, sensitivity: 'base' });

export function sortFiles(files: readonly MediaFile[], sort: SortKey): MediaFile[] {
  const newest = (a: MediaFile, b: MediaFile) => b.createdAt.localeCompare(a.createdAt);
  const order: Record<SortKey, (a: MediaFile, b: MediaFile) => number> = {
    nameAsc: (a, b) => byName.compare(a.name, b.name) || newest(a, b),
    nameDesc: (a, b) => byName.compare(b.name, a.name) || newest(a, b),
    smallest: (a, b) => a.size - b.size || newest(a, b),
    largest: (a, b) => b.size - a.size || newest(a, b),
    newest,
    oldest: (a, b) => -newest(a, b),
  };
  return [...files].sort(order[sort]);
}

export function sortFolders(folders: readonly MediaFolder[], sort: SortKey): MediaFolder[] {
  return [...folders].sort((a, b) => (sort === 'nameDesc' ? byName.compare(b.name, a.name) : byName.compare(a.name, b.name)));
}

export function extensionOf(file: Pick<MediaFile, 'name' | 'contentType'>): string {
  const fromName = /\.([a-z0-9]{1,5})$/i.exec(file.name)?.[1];
  const fromType = file.contentType.split('/')[1]?.split(/[+;.-]/)[0];
  return (fromName ?? fromType ?? '').toUpperCase();
}

export function accepts(accept: string | undefined, file: { name: string; contentType: string }): boolean {
  if (!accept) return true;
  return accept.split(',').some((raw) => {
    const rule = raw.trim().toLowerCase();
    if (!rule) return false;
    if (rule.startsWith('.')) return file.name.toLowerCase().endsWith(rule);
    if (rule.endsWith('/*')) return file.contentType.toLowerCase().startsWith(rule.slice(0, -1));
    return file.contentType.toLowerCase() === rule;
  });
}

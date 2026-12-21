// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { createHash } from 'node:crypto';
import type { ClientBase, Pool } from 'pg';
import type { Place } from '@mados/record-core';
import { readClaims, signClaims } from '@mados/tools';
import type { FileLinks, FileStore } from './types.ts';
export const FILE_LINK_MAX_SECONDS = 15 * 60;

export const FILE_LINK_SECONDS = 11 * 60;
const FILE_LINK_STEP_SECONDS = 5 * 60;

export const FILE_PATH = '/files/';

export function postgresFileStore(reader: Pool): FileStore {
  return {
    async put(db: ClientBase, place: Place, key: string, content: Buffer) {
      await db.query('INSERT INTO record_file_blobs (sub_account_id, account_id, storage_key, content) VALUES ($1, $2, $3, $4)', [
        place.subAccountId,
        place.accountId,
        key,
        content,
      ]);
    },
    async get(place: Place, key: string) {
      const { rows } = await reader.query<{ content: Buffer }>(
        'SELECT content FROM record_file_blobs WHERE sub_account_id = $1 AND account_id = $2 AND storage_key = $3',
        [place.subAccountId, place.accountId, key],
      );
      return rows[0]?.content ?? null;
    },
    async size(place: Place, key: string) {
      const { rows } = await reader.query<{ size: number }>(
        'SELECT octet_length(content)::bigint::float8 AS size FROM record_file_blobs WHERE sub_account_id = $1 AND account_id = $2 AND storage_key = $3',
        [place.subAccountId, place.accountId, key],
      );
      return rows[0]?.size ?? null;
    },
    async slice(place: Place, key: string, from: number, to: number) {
      const { rows } = await reader.query<{ part: Buffer }>(
        'SELECT substring(content FROM $4::int FOR $5::int) AS part FROM record_file_blobs WHERE sub_account_id = $1 AND account_id = $2 AND storage_key = $3',
        [place.subAccountId, place.accountId, key, from + 1, Math.max(0, to - from)],
      );
      return rows[0]?.part ?? null;
    },
  };
}

interface Claims {
  a: string;
  s: string;
  f: string;
  e?: number;
  p?: 1;
}

interface PublicFile {
  digest: string;
  p: 1;
}

function publicDigest(place: Place, fileId: string): string {
  const hash = createHash('sha256');
  for (const id of [place.accountId, place.subAccountId, fileId]) {
    if (!/^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$/i.test(id)) throw new Error('Expected a file and place with UUIDs.');
    hash.update(Buffer.from(id.replaceAll('-', ''), 'hex'));
  }
  return hash.digest('hex');
}

export interface FileLinkOptions {
  origin: string;
  secret: Buffer;
  now?: () => number;
}

export function fileLinks(options: FileLinkOptions): FileLinks & { origin: string; verify(token: string): Claims | PublicFile | null } {
  const now = options.now ?? Date.now;
  return {
    origin: options.origin,
    issue(place, fileId) {
      const life = Math.min(FILE_LINK_SECONDS, FILE_LINK_MAX_SECONDS);
      const expires = Math.floor((Math.floor(now() / 1000) + life) / FILE_LINK_STEP_SECONDS) * FILE_LINK_STEP_SECONDS;
      const token = signClaims(options.secret, { a: place.accountId, s: place.subAccountId, f: fileId, e: expires } satisfies Claims);
      return { url: `${options.origin}${FILE_PATH}${token}`, expiresAt: new Date(expires * 1000).toISOString() };
    },
    publicUrl(place, fileId) {
      return `${options.origin}${FILE_PATH}p2.${signClaims(options.secret, publicDigest(place, fileId))}`;
    },
    previousPublicUrl(place, fileId) {
      return `${options.origin}${FILE_PATH}${signClaims(options.secret, { a: place.accountId, s: place.subAccountId, f: fileId, p: 1 } satisfies Claims)}`;
    },
    verify(token) {
      if (token.startsWith('p2.')) {
        const digest = readClaims(options.secret, token.slice(3))?.claims;
        return typeof digest === 'string' && /^[0-9a-f]{64}$/.test(digest) ? { digest, p: 1 } : null;
      }
      const claims = readClaims(options.secret, token)?.claims as Partial<Claims> | null | undefined;
      if (typeof claims !== 'object' || claims === null || typeof claims.a !== 'string' || typeof claims.s !== 'string' || typeof claims.f !== 'string') return null;
      const place = { a: claims.a, s: claims.s, f: claims.f };
      if (claims.p === 1) return { ...place, p: 1 };
      if (typeof claims.e !== 'number' || claims.e * 1000 <= now()) return null;
      return { ...place, e: claims.e };
    },
  };
}

const INLINE = /^(image\/(png|jpeg|gif|webp|avif|bmp)|application\/pdf|text\/plain|text\/csv|audio\/[a-z0-9.+-]+|video\/[a-z0-9.+-]+)$/;

export function mediaType(contentType: string): string {
  return (contentType.split(';')[0] ?? '').trim().toLowerCase();
}

export function isActiveType(contentType: string, name: string): boolean {
  return !INLINE.test(mediaType(contentType)) || /\.(html?|xhtml|svg|xml|js|mjs|wasm)$/i.test(name.trim());
}

export interface FileServerOptions {
  links: ReturnType<typeof fileLinks>;
  store: FileStore;
  reader: Pool;
}

export function fileServer(options: FileServerOptions): { fetch(request: Request): Promise<Response> } {
  const fileHost = new URL(options.links.origin).host;
  const missing = () => new Response('Not found.', { status: 404, headers: { 'cache-control': 'no-store', 'x-content-type-options': 'nosniff' } });
  return {
    async fetch(request) {
      if (request.method !== 'GET' && request.method !== 'HEAD') return new Response('Method not allowed.', { status: 405 });
      const url = new URL(request.url);
      if (url.host !== fileHost) return missing();
      const path = url.pathname;
      if (!path.startsWith(FILE_PATH)) return missing();
      const claims = options.links.verify(path.slice(FILE_PATH.length));
      if (!claims) return missing();
      type FileRow = { account_id: string; sub_account_id: string; name: string; content_type: string; storage_key: string };
      const result = 'digest' in claims
        ? await options.reader.query<FileRow>(
          `SELECT o.account_id, o.sub_account_id, o.name, o.content_type, o.storage_key FROM owned_files o
           WHERE records_public_file_digest(o.account_id, o.sub_account_id, o.id) = decode($1, 'hex') AND o.deleted_at IS NULL
             AND tenancy.sub_account_live(o.account_id, o.sub_account_id)`,
          [claims.digest],
        )
        : await options.reader.query<FileRow>(
          `SELECT f.account_id, f.sub_account_id, f.name, f.content_type, f.storage_key FROM record_files f
           JOIN records r ON r.sub_account_id = f.sub_account_id AND r.account_id = f.account_id AND r.id = f.record_id AND r.deleted_at IS NULL
           WHERE f.sub_account_id = $1 AND f.account_id = $2 AND f.id = $3 AND f.deleted_at IS NULL AND NOT $4::boolean AND tenancy.sub_account_live(f.account_id, f.sub_account_id)
           UNION ALL
           SELECT o.account_id, o.sub_account_id, o.name, o.content_type, o.storage_key FROM owned_files o
           WHERE o.sub_account_id = $1 AND o.account_id = $2 AND o.id = $3 AND o.deleted_at IS NULL AND tenancy.sub_account_live(o.account_id, o.sub_account_id)`,
          [claims.s, claims.a, claims.f, claims.p === 1],
        );
      const file = result.rows[0];
      if (!file) return missing();
      const place = { subAccountId: file.sub_account_id, accountId: file.account_id };
      const size = await options.store.size(place, file.storage_key);
      if (size === null) return missing();
      const active = isActiveType(file.content_type, file.name);
      const filename = encodeURIComponent(file.name);
      const headers: Record<string, string> = {
        'content-type': active ? 'application/octet-stream' : mediaType(file.content_type),
        'content-disposition': `${active ? 'attachment' : 'inline'}; filename*=UTF-8''${filename}`,
        'x-content-type-options': 'nosniff',
        'content-security-policy': "default-src 'none'; sandbox",
        'cache-control': 'private, no-store',
        'referrer-policy': 'no-referrer',
        'accept-ranges': 'bytes',
        ...(claims.p === 1 ? { 'access-control-allow-origin': '*' } : {}),
      };
      const range = request.method === 'GET' && !request.headers.has('if-range') ? byteRange(request.headers.get('range'), size) : null;
      if (range === 'unsatisfiable') {
        return new Response(null, { status: 416, headers: { ...headers, 'content-range': `bytes */${size}`, 'content-length': '0' } });
      }
      const [from, to] = range ?? [0, size];
      const body = request.method === 'HEAD' ? null : inParts(options.store, place, file.storage_key, from, to);
      if (range === null) return new Response(body, { status: 200, headers: { ...headers, 'content-length': String(size) } });
      return new Response(body, { status: 206, headers: { ...headers, 'content-range': `bytes ${from}-${to - 1}/${size}`, 'content-length': String(to - from) } });
    },
  };
}

const PART_BYTES = 4 * 1024 * 1024;

export function byteRange(header: string | null, size: number): [number, number] | 'unsatisfiable' | null {
  if (header === null) return null;
  const m = /^\s*bytes\s*=\s*(\d*)\s*-\s*(\d*)\s*$/i.exec(header);
  if (!m) return null;
  const [, first = '', last = ''] = m;
  if (first === '' && last === '') return null;
  if (first === '') {
    const suffix = Number(last);
    if (!Number.isSafeInteger(suffix)) return null;
    if (suffix === 0 || size === 0) return 'unsatisfiable';
    return [Math.max(0, size - suffix), size];
  }
  const from = Number(first);
  const end = last === '' ? null : Number(last);
  if (!Number.isSafeInteger(from) || (end !== null && (!Number.isSafeInteger(end) || end < from))) return null;
  if (from >= size) return 'unsatisfiable';
  return [from, end === null ? size : Math.min(end, size - 1) + 1];
}

function inParts(store: FileStore, place: Place, key: string, from: number, to: number): ReadableStream<Uint8Array> {
  let at = from;
  return new ReadableStream<Uint8Array>(
    {
      async pull(controller) {
        if (at >= to) {
          controller.close();
          return;
        }
        const end = Math.min(to, at + PART_BYTES);
        const part = await store.slice(place, key, at, end);
        if (part === null || part.length !== end - at) {
          controller.error(new Error('The file changed while it was being sent.'));
          return;
        }
        at = end;
        controller.enqueue(new Uint8Array(part.buffer, part.byteOffset, part.length));
        if (at >= to) controller.close();
      },
    },
    { highWaterMark: 1 },
  );
}

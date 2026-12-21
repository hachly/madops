// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { existsSync } from 'node:fs';
import { createRequire } from 'node:module';
import { fileURLToPath } from 'node:url';

export interface CatalogueDocument {
  name: string;
  title: string;
  description: string;
  examples: string;
  phrases: string[];
}

export interface Catalogue {
  scores(ids: Uint32Array, terms: string[], prefixes: string[], phrase: string, rarity: Float64Array): Float64Array;
  distances(ids: Uint32Array, query: Uint16Array): Uint32Array;
}

export interface AssetInfo {
  encoding: 'br' | 'gzip';
  length: number;
}

interface Assets {
  get(pathname: string, accept: string): EncodedAsset | null;
  describe(pathname: string, accept: string): AssetInfo | null;
}

export interface EncodedAsset {
  encoding: 'br' | 'gzip';
  data: Buffer<ArrayBuffer>;
}

type Span = { start: number; end: number };
type Members = { userIds: string[]; resourceIds: string[] };

export interface Schedule {
  calendarId: string;
  busy: (Span & Members & {
    bookingId: string | null;
    blockId: string | null;
    calendarId: string | null;
    seats: number;
    bufferBefore: number;
    bufferAfter: number;
  })[];
  teams: (Members & { id: number; hours: number[] })[];
  hours: Span[][];
  calendarHours: boolean;
  byHand: boolean;
  days: Span[];
  maxPerDay: number | null;
  earliest: number;
  latest: number;
  before: number;
  after: number;
  capacity: number;
  requested: number;
  step: number;
  duration: number;
  starts: readonly number[] | null;
}

type HttpHandler = (method: string, url: string, peer: string, headers: string, body: Buffer<ArrayBuffer> | null) => Promise<HttpResponse>;

export interface HttpResponse {
  status: number;
  headers: string[];
  data?: Buffer;
  file?: string;
  asset?: string;
  read?: (cancel: boolean) => Promise<Buffer | null>;
}

interface HttpListener {
  readonly port: number;
  close(done: () => void): void;
  closeAllConnections(): void;
}

interface Native {
  LanguageModel: new (bytes: Buffer, length: number, averages: number[]) => { detect(text: string): number | null };
  listenHttp(host: string, port: number, maxBytes: number, handler: HttpHandler, assets: Assets | null): HttpListener;
  csvBatches(data: Buffer, size: number, header?: boolean): Promise<number[] | null> | null;
  csvRecords(data: Buffer, plainFrom?: number, column?: number): string[] | null;
  readCsvRecords(data: Buffer, plainFrom?: number, column?: number): Promise<string[] | null>;
  encodeCsv(text: string, width: number): Promise<Buffer>;
  parseCsv(data: Buffer): string[][] | null;
  embeddingScores(query: number[], norm: number, embeddings: string[]): Promise<number[] | null>;
  matchMessages(terms: string[], messages: string[]): Promise<boolean[]>;
  matchRecords(terms: string[], records: string[]): Promise<boolean[]>;
  calendarSlots(schedule: Schedule): Promise<{ start: number; team: number; seatsLeft?: number }[]>;
  encodeJson(body: string, accept: string): Promise<EncodedAsset | null> | null;
  packAssets(directory: string): void;
  Assets: new (directory: string) => Assets;
  Catalogue: new (documents: CatalogueDocument[]) => Catalogue;
}

function load(): Native | null {
  const mode = process.env['MADOS_NATIVE'];
  if (mode === 'off') return null;
  const file = fileURLToPath(new URL('../native/dist/madops.node', import.meta.url));
  if (mode !== 'required' && !existsSync(file)) return null;
  let addon: Native & { NATIVE_API_VERSION?: number };
  try {
    addon = createRequire(import.meta.url)(file) as typeof addon;
  } catch (error) {
    if (mode !== 'required' && (error as NodeJS.ErrnoException).code === 'ERR_DLOPEN_FAILED') return null;
    throw error;
  }
  if (addon.NATIVE_API_VERSION === 1) return addon;
  if (mode === 'required') throw new Error('The native runtime is out of date. Run pnpm native:build and restart.');
  return null;
}

export const native = load();

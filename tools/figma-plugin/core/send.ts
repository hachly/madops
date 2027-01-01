// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: MIT

import { MadopsError, UnreachableError, change, newOperationId, type Place, type Transport } from './api.ts';
import { base64, contentTypeOf, fileName } from './files.ts';
import type { Format } from './messages.ts';

export type FileState =
  | { kind: 'waiting' }
  | { kind: 'sending'; part: number }
  | { kind: 'sent'; publicUrl: string }
  | { kind: 'failed'; reason: string }
  | { kind: 'not-sent' };

export interface BatchFile {
  readonly name: string;
  readonly bytes: Uint8Array;
  readonly operationId: string;
  approvalId?: string | undefined;
  state: FileState;
}

const STOPS_THE_REST = new Set(['unauthenticated', 'forbidden', 'not_found', 'quota_exceeded']);
const REPEATS_FOR_MS = 23 * 60 * 60 * 1000;

export class Batch {
  readonly files: readonly BatchFile[];
  readonly format: Format;
  readonly #transport: Transport;
  readonly #place: Place;
  readonly #changed: (index: number) => void;
  readonly #startedAt = Date.now();
  #running = false;
  #stopped = false;

  constructor(transport: Transport, place: Place, format: Format, files: { stem: string; bytes: Uint8Array }[], changed: (index: number) => void) {
    this.#transport = transport;
    this.#place = { ...place };
    this.#changed = changed;
    this.format = format;
    this.files = files.map((f) => ({ name: fileName(f.stem, format), bytes: f.bytes, operationId: newOperationId(), state: { kind: 'waiting' } }));
  }

  get running(): boolean {
    return this.#running;
  }

  get stopping(): boolean {
    return this.#running && this.#stopped;
  }

  stop(): void {
    this.#stopped = true;
  }

  async send(only?: readonly number[]): Promise<void> {
    if (this.#running) return;
    this.#running = true;
    this.#stopped = false;
    const queue = (only ?? this.files.map((_, i) => i)).filter((i) => this.files[i] && this.files[i].state.kind !== 'sent');
    for (const i of queue) this.#set(i, { kind: 'waiting' });
    for (const i of queue) {
      if (this.#stopped) this.#set(i, { kind: 'not-sent' });
      else await this.#sendOne(i);
    }
    this.#running = false;
  }

  #set(index: number, state: FileState): void {
    const file = this.files[index];
    if (!file) return;
    file.state = state;
    this.#changed(index);
  }

  async #sendOne(index: number): Promise<void> {
    const file = this.files[index];
    if (!file) return;
    if (Date.now() - this.#startedAt > REPEATS_FOR_MS) {
      this.#set(index, { kind: 'failed', reason: 'This was started a day ago. Check the media library, then send the frame again from the start.' });
      return;
    }
    this.#set(index, { kind: 'sending', part: 0 });
    try {
      const made = (await change(
        this.#transport,
        this.#place,
        'media.files.upload',
        { name: file.name, contentType: contentTypeOf(this.format), contentBase64: base64(file.bytes) },
        { operationId: file.operationId, approvalId: file.approvalId, onProgress: (part) => this.#set(index, { kind: 'sending', part }) },
      )) as { publicUrl: string };
      this.#set(index, { kind: 'sent', publicUrl: made.publicUrl });
    } catch (error) {
      if (error instanceof MadopsError && error.approvalId) file.approvalId = error.approvalId;
      if (error instanceof UnreachableError || (error instanceof MadopsError && STOPS_THE_REST.has(error.code))) this.#stopped = true;
      this.#set(index, { kind: 'failed', reason: (error as Error).message });
    }
  }
}

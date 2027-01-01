// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: MIT

export type Format = 'PNG' | 'JPG' | 'PDF';

export interface Output {
  format: Format;
  scale: number;
}

export interface Connection {
  address: string;
  apiKey: string;
  subAccountId: string;
  subAccountName: string;
  others: 'listed' | 'named' | 'none';
}

export interface Saved {
  connection: Connection | null;
  output: Output;
}

export interface Exported {
  name: string;
  bytes: Uint8Array;
  thumbnail: Uint8Array | null;
}

export const MAX_FRAMES = 50;
export const FORMATS: readonly Format[] = ['PNG', 'JPG', 'PDF'];
export const SCALES: readonly number[] = [1, 2, 3, 4];

export type ToFigma =
  | { type: 'ready' }
  | { type: 'connect'; connection: Connection }
  | { type: 'disconnect' }
  | { type: 'send'; run: number; output: Output }
  | { type: 'cancel' };

export type FromFigma =
  | { type: 'saved'; saved: Saved }
  | { type: 'not-saved' }
  | { type: 'selected'; run: number; count: number }
  | { type: 'exported'; run: number; frame: Exported }
  | { type: 'export-failed'; run: number; name: string; reason: string }
  | { type: 'export-done'; run: number };

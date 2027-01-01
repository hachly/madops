// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { createHmac, timingSafeEqual } from 'node:crypto';
import type { ProviderConnection } from '@mados/db';
import type { IngressQuota, IngressRequest, SignedIngress, VerifiedEvent } from './define-tool.ts';

export const SIGNED_TIMESTAMP_TOLERANCE_MS = 5 * 60 * 1000;

const DIGEST_BYTES = { sha1: 20, sha256: 32, sha512: 64 } as const;

export function signDelivery(secret: string, id: string, timestamp: number, body: string): Record<string, string> {
  const at = String(timestamp);
  const signature = createHmac('sha256', secret).update(`${id}.${at}.${body}`).digest('base64');
  return { 'webhook-id': id, 'webhook-timestamp': at, 'webhook-signature': `v1,${signature}` };
}

function decodeSignature(signature: string, encoding: 'hex' | 'base64', bytes: number): Buffer | null {
  const text = signature.trim();
  if (encoding === 'hex') {
    if (text.length !== bytes * 2 || !/^[0-9a-fA-F]+$/.test(text)) return null;
  } else {
    if (text.length !== Math.ceil(bytes / 3) * 4 || !/^[A-Za-z0-9+/]+={0,2}$/.test(text)) return null;
  }
  const decoded = Buffer.from(text, encoding);
  if (decoded.length !== bytes || decoded.toString(encoding) !== (encoding === 'hex' ? text.toLowerCase() : text)) return null;
  return decoded;
}

export function signatureMatches(
  text: string,
  signature: string,
  secrets: readonly string[],
  options: { algorithm?: 'sha256' | 'sha1' | 'sha512'; encoding?: 'hex' | 'base64' } = {},
): boolean {
  const algorithm = options.algorithm ?? 'sha256';
  const encoding = options.encoding ?? 'hex';
  const given = decodeSignature(signature, encoding, DIGEST_BYTES[algorithm]);
  if (given === null) return false;
  let found = false;
  for (const secret of secrets) {
    const expected = createHmac(algorithm, secret).update(text, 'utf8').digest();
    if (given.length === expected.length && timingSafeEqual(given, expected)) found = true;
  }
  return found;
}

export interface HmacIngressOptions<I, O> {
  find(provider: string, ref: string): Promise<ProviderConnection | null>;
  connection(input: I, request: IngressRequest): { provider: string; ref: string } | null;
  accepts(provider: string): boolean;
  signed(input: I, request: IngressRequest): string | null;
  signature(input: I, request: IngressRequest): string | null;
  eventId(signed: string, input: I): string | null;
  algorithm?: 'sha256' | 'sha1' | 'sha512';
  encoding?: 'hex' | 'base64';
  timestamp?(input: I, request: IngressRequest): string | number | null;
  now?(): number;
  replayed?(saved: O): O;
  quota?(input: I, signed: string): IngressQuota | null;
  afterRegionLoss?(input: I): 'keep' | 'refetch' | 'live';
}

function isRecent(timestamp: string | number | null, now: number): boolean {
  const text = typeof timestamp === 'number' ? String(timestamp) : timestamp?.trim();
  if (text === undefined || !/^\d{1,15}$/.test(text)) return false;
  return Math.abs(Number(text) * 1000 - now) <= SIGNED_TIMESTAMP_TOLERANCE_MS;
}

export function hmacIngress<I, O>(options: HmacIngressOptions<I, O>): SignedIngress<I, O> {
  const ingress: SignedIngress<I, O> = {
    async verify(input, request): Promise<VerifiedEvent | null> {
      const named = options.connection(input, request);
      const signed = options.signed(input, request);
      const signature = options.signature(input, request);
      if (named === null || signed === null || signature === null || signature === '') return null;
      if (!options.accepts(named.provider)) return null;
      if (options.timestamp && !isRecent(options.timestamp(input, request), options.now?.() ?? request.now ?? Number.NaN)) return null;
      const connection = await options.find(named.provider, named.ref);
      if (connection === null) return null;
      const matches = signatureMatches(signed, signature, connection.secrets, {
        ...(options.algorithm === undefined ? {} : { algorithm: options.algorithm }),
        ...(options.encoding === undefined ? {} : { encoding: options.encoding }),
      });
      if (!matches) return null;
      const eventId = options.eventId(signed, input);
      if (eventId === null || eventId === '') return null;
      return { connectionId: connection.id, accountId: connection.accountId, subAccountId: connection.subAccountId, eventId };
    },
  };
  if (options.replayed) ingress.replayed = (saved) => options.replayed?.(saved) ?? saved;
  if (options.afterRegionLoss) ingress.afterRegionLoss = (input) => options.afterRegionLoss?.(input) ?? 'keep';
  if (options.quota) {
    ingress.quota = (input, request) => {
      const signed = options.signed(input, request);
      return signed === null ? null : (options.quota?.(input, signed) ?? null);
    };
  }
  return ingress;
}


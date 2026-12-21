// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { BlockList, isIP } from 'node:net';

export interface ProxyTrust {
  trustedProxies?: readonly string[];
  peerAddress?: (request: Request) => string | undefined;
  forwardedHost?: boolean;
}

export interface RequestOrigin {
  host: string;
  clientAddress: string | null;
}

const LABEL = '[a-z0-9](?:[a-z0-9-]*[a-z0-9])?';
const HOST = new RegExp(`^${LABEL}(?:\\.${LABEL})*(?::[0-9]{1,5})?$`);

export function normalizeHost(value: string): string | null {
  const lower = value.trim().toLowerCase();
  const match = /^([^:]*)(:[^:]*)?$/.exec(lower);
  if (!match) return null;
  const name = (match[1] ?? '').replace(/\.$/, '');
  const host = `${name}${match[2] ?? ''}`;
  return HOST.test(host) ? host : null;
}

const matchers = new WeakMap<readonly string[], BlockList>();

function proxyMatcher(list: readonly string[]): BlockList {
  let blocks = matchers.get(list);
  if (blocks) return blocks;
  blocks = new BlockList();
  for (const entry of list) {
    const [address = '', prefix] = entry.split('/');
    const family = isIP(address);
    if (family === 0) throw new Error(`trusted proxy ${entry} is not an IP address or CIDR range`);
    const type = family === 4 ? 'ipv4' : 'ipv6';
    if (prefix === undefined) blocks.addAddress(address, type);
    else blocks.addSubnet(address, Number(prefix), type);
  }
  matchers.set(list, blocks);
  return blocks;
}

function plainAddress(value: string): { address: string; type: 'ipv4' | 'ipv6' } | null {
  const trimmed = value.trim();
  const mapped = /^::ffff:(\d+\.\d+\.\d+\.\d+)$/i.exec(trimmed);
  const address = mapped?.[1] ?? trimmed;
  const family = isIP(address);
  if (family === 0) return null;
  return { address, type: family === 4 ? 'ipv4' : 'ipv6' };
}

function isTrusted(blocks: BlockList, value: string): boolean {
  const plain = plainAddress(value);
  return plain !== null && blocks.check(plain.address, plain.type);
}

function lastValue(header: string | null): string | null {
  if (header === null) return null;
  const values = header.split(',').map((v) => v.trim()).filter(Boolean);
  return values.at(-1) ?? null;
}

function forwardedClient(header: string | null, blocks: BlockList): string | null {
  if (header === null) return null;
  const hops = header.split(',').map((v) => v.trim());
  for (let i = hops.length - 1; i >= 0; i--) {
    const hop = plainAddress(hops[i] ?? '');
    if (!hop) return null;
    if (!blocks.check(hop.address, hop.type)) return hop.address;
  }
  return null;
}

export function requestOrigin(request: Request, trust: ProxyTrust = {}): RequestOrigin | null {
  const peer = trust.peerAddress?.(request) ?? null;
  const urlHost = new URL(request.url).host;
  const blocks = proxyMatcher(trust.trustedProxies ?? []);
  if (peer !== null && isTrusted(blocks, peer)) {
    const host = normalizeHost((trust.forwardedHost === false ? null : lastValue(request.headers.get('x-forwarded-host'))) ?? urlHost);
    if (host === null) return null;
    const client = forwardedClient(request.headers.get('x-forwarded-for'), blocks);
    return { host, clientAddress: client ?? plainAddress(peer)?.address ?? peer };
  }
  const host = normalizeHost(urlHost);
  return host === null ? null : { host, clientAddress: peer };
}

// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { lookup as dnsLookup } from 'node:dns/promises';
import https from 'node:https';
import { Readable } from 'node:stream';
import { isPublicAddress } from '@mados/shared/network';
import ipaddr from 'ipaddr.js';

export interface Network {
  lookup(host: string): Promise<string[]>;
  send(address: string, request: Request): Promise<Response>;
}

export class Refused extends Error {
  override readonly name = 'Refused';
}

const bare = (host: string): string => host.replace(/^\[(.*)\]$/, '$1');

const CONNECTION_HEADERS = new Set(['host', 'connection', 'keep-alive', 'proxy-connection', 'proxy-authorization', 'transfer-encoding', 'te', 'trailer', 'upgrade', 'content-length', 'expect']);

export interface FetchRequest {
  url: string;
  method: string;
  headers: [string, string][];
  body: Uint8Array | null;
}

export interface FetchAnswer {
  status: number;
  statusText: string;
  headers: [string, string][];
  body: Uint8Array;
}

export interface Reach {
  network: Network;
  allowHosts: ReadonlySet<string>;
  blocked: readonly [ipaddr.IPv4 | ipaddr.IPv6, number][];
  maxResponseBytes: number;
  signal: AbortSignal;
}

function addressOf(url: URL): string {
  return `${url.protocol}//${url.host}${url.pathname}`;
}

export async function reachOut(reach: Reach, request: FetchRequest): Promise<FetchAnswer> {
  let url: URL;
  try {
    url = new URL(request.url);
  } catch {
    throw new Refused(`Refused ${request.url}: it is not a web address.`);
  }
  if (url.protocol !== 'https:') throw new Refused(`Refused ${addressOf(url)}: code steps reach the outside over https only.`);
  if (url.username || url.password) throw new Refused(`Refused ${url.host}: an address with a user name or password in it is not allowed.`);
  const host = url.hostname;
  if (!reach.allowHosts.has(host)) throw new Refused(`Refused ${host}: it is not one of the hosts this step lists.`);
  const name = bare(host);
  const addresses = ipaddr.isValid(name) ? [name] : await reach.network.lookup(name);
  const blocked = addresses.find((a) => !isPublicAddress(a, reach.blocked));
  if (addresses.length === 0) throw new Refused(`Refused ${host}: the name does not resolve.`);
  if (blocked !== undefined) throw new Refused(`Refused ${host}: it points at a private, loopback or link-local address, which code steps never reach.`);
  const address = addresses[0] as string;
  const response = await untilAborted(
    reach.network.send(
      address,
      new Request(url, {
        method: request.method,
        headers: request.headers.filter(([name]) => !CONNECTION_HEADERS.has(name.toLowerCase())),
        ...(request.body && request.method !== 'GET' && request.method !== 'HEAD' ? { body: request.body } : {}),
        redirect: 'manual',
        signal: reach.signal,
      }),
    ),
    reach.signal,
  );
  const location = response.headers.get('location');
  if (response.status >= 300 && response.status < 400 && location !== null) {
    await response.body?.cancel();
    let target = location;
    try {
      target = addressOf(new URL(location, url));
    } catch {
    }
    throw new Refused(`Refused the redirect from ${host} to ${target}: code steps do not follow redirects.`);
  }
  const body = await untilAborted(readCapped(response, reach.maxResponseBytes, host), reach.signal);
  const headers: [string, string][] = [];
  response.headers.forEach((value, key) => headers.push([key, value]));
  return { status: response.status, statusText: response.statusText, headers, body };
}

function untilAborted<T>(work: Promise<T>, signal: AbortSignal): Promise<T> {
  const reason = () => (signal.reason instanceof Error ? signal.reason : new DOMException('The operation was aborted.', 'AbortError'));
  if (signal.aborted) return Promise.reject(reason());
  return new Promise<T>((resolve, reject) => {
    const abort = () => reject(reason());
    signal.addEventListener('abort', abort, { once: true });
    work.then(
      (value) => {
        signal.removeEventListener('abort', abort);
        resolve(value);
      },
      (error: unknown) => {
        signal.removeEventListener('abort', abort);
        reject(error instanceof Error ? error : new Error(String(error)));
      },
    );
  });
}

async function readCapped(response: Response, max: number, host: string): Promise<Uint8Array> {
  if (!response.body) return new Uint8Array();
  const parts: Uint8Array[] = [];
  let size = 0;
  for await (const part of response.body as AsyncIterable<Uint8Array>) {
    size += part.length;
    if (size > max) {
      await response.body.cancel().catch(() => undefined);
      throw new Refused(`Refused the answer from ${host}: it is over the ${Math.round(max / 1024 / 1024)} MB a code step may read.`);
    }
    parts.push(part);
  }
  return Buffer.concat(parts);
}

export const internetNetwork: Network = {
  async lookup(host) {
    const found = await dnsLookup(host, { all: true, verbatim: true });
    return found.map((a) => a.address);
  },
  send(address, request) {
    const url = new URL(request.url);
    const family = ipaddr.parse(address).kind() === 'ipv6' ? 6 : 4;
    return new Promise<Response>((resolve, reject) => {
      const headers: Record<string, string> = {};
      request.headers.forEach((value, key) => {
        if (!CONNECTION_HEADERS.has(key.toLowerCase())) headers[key] = value;
      });
      headers['host'] = url.host;
      const outgoing = https.request(
        {
          host: url.hostname.replace(/^\[(.*)\]$/, '$1'),
          servername: ipaddr.isValid(bare(url.hostname)) ? '' : url.hostname,
          port: url.port || 443,
          path: `${url.pathname}${url.search}`,
          method: request.method,
          headers,
          signal: request.signal,
          lookup: (_name, options, done) => {
            if ((options as { all?: boolean }).all) (done as (e: null, a: { address: string; family: number }[]) => void)(null, [{ address, family }]);
            else done(null, address, family);
          },
        },
        (incoming) => {
          const answer: [string, string][] = [];
          for (let i = 0; i + 1 < incoming.rawHeaders.length; i += 2) answer.push([incoming.rawHeaders[i] as string, incoming.rawHeaders[i + 1] as string]);
          const status = incoming.statusCode ?? 502;
          const empty = [101, 103, 204, 205, 304].includes(status);
          resolve(new Response(empty ? null : (Readable.toWeb(incoming) as ReadableStream<Uint8Array>), { status, statusText: incoming.statusMessage ?? '', headers: answer }));
        },
      );
      outgoing.on('error', reject);
      if (request.body) {
        request
          .arrayBuffer()
          .then((bytes) => outgoing.end(Buffer.from(bytes)))
          .catch(reject);
      } else outgoing.end();
    });
  },
};

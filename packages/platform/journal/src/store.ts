// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

export interface JournalStore {
  readonly name: string;
  putOnce(name: string, body: string): Promise<void>;
  list(prefix: string, from?: string): Promise<string[]>;
  get(name: string): Promise<string | null>;
}

export type TokenSource = () => Promise<string>;

export function gcsJournalStore(options: { bucket: string; token: TokenSource; fetch?: typeof fetch; timeoutMs?: number; name?: string }): JournalStore {
  const send = options.fetch ?? fetch;
  const timeoutMs = options.timeoutMs ?? 5_000;
  const bucket = encodeURIComponent(options.bucket);
  const call = async (url: string, init: RequestInit = {}) =>
    send(url, { ...init, headers: { authorization: `Bearer ${await options.token()}`, ...(init.headers as Record<string, string> | undefined) }, signal: AbortSignal.timeout(timeoutMs) });
  const upload = async (name: string, body: string) => {
    const url = `https://storage.googleapis.com/upload/storage/v1/b/${bucket}/o?uploadType=media&name=${encodeURIComponent(name)}&ifGenerationMatch=0`;
    const answer = await call(url, { method: 'POST', headers: { 'content-type': 'application/json' }, body });
    if (answer.ok || answer.status === 412) return;
    throw new Error(`${options.bucket} answered ${answer.status} storing ${name}: ${(await answer.text()).slice(0, 200)}`);
  };
  return {
    name: options.name ?? options.bucket,
    putOnce: (name, body) => upload(name, body),
    async list(prefix, from) {
      const names: string[] = [];
      let page: string | undefined;
      do {
        const url = `https://storage.googleapis.com/storage/v1/b/${bucket}/o?prefix=${encodeURIComponent(prefix)}&fields=items(name),nextPageToken${from ? `&startOffset=${encodeURIComponent(from)}` : ''}${page ? `&pageToken=${encodeURIComponent(page)}` : ''}`;
        const answer = await call(url);
        if (!answer.ok) throw new Error(`${options.bucket} answered ${answer.status} listing ${prefix}`);
        const listed = (await answer.json()) as { items?: { name: string }[]; nextPageToken?: string };
        for (const item of listed.items ?? []) names.push(item.name);
        page = listed.nextPageToken;
      } while (page);
      return names.sort();
    },
    async get(name) {
      const answer = await call(`https://storage.googleapis.com/storage/v1/b/${bucket}/o/${encodeURIComponent(name)}?alt=media`);
      if (answer.status === 404) return null;
      if (!answer.ok) throw new Error(`${options.bucket} answered ${answer.status} reading ${name}`);
      return answer.text();
    },
  };
}

export function memoryJournalStore(name = 'memory'): JournalStore & { objects: Map<string, string> } {
  const objects = new Map<string, string>();
  return {
    name,
    objects,
    putOnce(key, body) {
      if (!objects.has(key)) objects.set(key, body);
      return Promise.resolve();
    },
    list(prefix) {
      return Promise.resolve([...objects.keys()].filter((k) => k.startsWith(prefix)).sort());
    },
    get(key) {
      return Promise.resolve(objects.get(key) ?? null);
    },
  };
}

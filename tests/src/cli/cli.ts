// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { runCli, type CliCall, type CliManifest } from 'madops';
import { worktreePort } from './serve.ts';

async function main(): Promise<number> {
  const args = process.argv.slice(2);
  const take = (flag: string): string | undefined => {
    const at = args.indexOf(flag);
    if (at === -1) return undefined;
    const value = args[at + 1];
    args.splice(at, 2);
    return value;
  };
  const as = take('--as');
  const subAccount = take('--in');
  if (!as) {
    console.error('Usage: pnpm e2e:cli --as <User> [--in <Sub-account>] <command words> [flags]');
    return 2;
  }
  const fakes = `http://127.0.0.1:${worktreePort('PORT_FAKES', 40082)}`;
  const api = `http://127.0.0.1:${worktreePort('PORT_API', 40080)}`;
  let manifest: CliManifest;
  let session: { token: string; host: string; subAccountId: string | null };
  try {
    manifest = (await (await fetch(`${fakes}/manifest`)).json()) as CliManifest;
    const query = new URLSearchParams({ as, surface: 'cli', ...(subAccount ? { subAccount } : {}) });
    const reply = (await (await fetch(`${fakes}/token?${query.toString()}`)).json()) as typeof session | { error: string };
    if ('error' in reply) {
      console.error(reply.error);
      return 2;
    }
    session = reply;
  } catch {
    console.error(`Nothing answers on ${fakes}. Start it with pnpm e2e:up.`);
    return 3;
  }
  if (session.subAccountId && !args.includes('--sub-account')) args.push('--sub-account', session.subAccountId);

  const call: CliCall = async (tool, input, options) => {
    const command = manifest.commands.find((entry) => entry.tool === tool);
    const changes = command?.changes ?? true;
    const headers: Record<string, string> = { authorization: `Bearer ${session.token}`, 'x-forwarded-host': session.host };
    if (options.subAccountId) headers['Sub-Account-Id'] = options.subAccountId;
    if (changes) headers['Operation-Id'] = options.operationId ?? crypto.randomUUID();
    if (options.approvalId) headers['Approval-Id'] = options.approvalId;
    let url = `${api}/${tool.split('.').join('/')}`;
    let body: string | undefined;
    if (changes) {
      headers['content-type'] = 'application/json';
      body = JSON.stringify(input ?? {});
    } else {
      const query = new URLSearchParams();
      for (const [key, value] of Object.entries((input ?? {}) as Record<string, unknown>)) {
        for (const item of Array.isArray(value) ? value : [value]) query.append(key, typeof item === 'string' ? item : JSON.stringify(item));
      }
      if (query.size) url += `?${query.toString()}`;
    }
    const response = await fetch(url, { method: changes ? 'POST' : 'GET', headers, ...(body === undefined ? {} : { body }) });
    const payload = (await response.json()) as { data?: unknown; operation?: { id: string; replayed: boolean; note?: string } | null; error?: unknown };
    if (!response.ok || payload.error) throw Object.assign(new Error('refused'), { error: payload.error });
    return { data: payload.data, operation: payload.operation ?? null };
  };
  return runCli(args, { manifest, call, io: { stdout: (text) => console.log(text), stderr: (text) => console.error(text) } });
}

process.exitCode = await main();

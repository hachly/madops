// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: MIT

import { createHash, randomUUID } from "node:crypto";
import { callTool, MadopsError, type Connection } from "./api.ts";

export interface Store {
  getItem(key: string): Promise<string | undefined>;
  setItem(key: string, value: string): Promise<void>;
  removeItem(key: string): Promise<void>;
}

const KEEP_MS = 23 * 60 * 60 * 1000;

function idKept(raw: string | undefined, now: number): { id: string; at: number } | undefined {
  if (!raw) return undefined;
  try {
    const kept = JSON.parse(raw) as { id: string; at: number };
    return now - kept.at < KEEP_MS ? kept : undefined;
  } catch {
    return undefined;
  }
}

export async function submit<T>(
  store: Store,
  connection: Connection,
  subAccountId: string,
  tool: string,
  input: object,
  options: { timeoutMs?: number; now?: number } = {},
): Promise<T> {
  const content = JSON.stringify([connection.address, connection.apiKey, subAccountId, tool, input]);
  const key = `operation.${createHash("sha256").update(content).digest("hex")}`;
  const now = options.now ?? Date.now();
  const operation = idKept(await store.getItem(key), now) ?? { id: `raycast.${randomUUID()}`, at: now };
  await store.setItem(key, JSON.stringify(operation));
  try {
    const answer = await callTool<T>(connection, tool, input, {
      subAccountId,
      operationId: operation.id,
      timeoutMs: options.timeoutMs,
    });
    await store.removeItem(key);
    return answer;
  } catch (error) {
    if (error instanceof MadopsError && error.code === "invalid_input") await store.removeItem(key);
    throw error;
  }
}

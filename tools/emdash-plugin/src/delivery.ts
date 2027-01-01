// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: MIT

import type { StorageCollection } from "emdash";
import type { PluginContext } from "emdash/plugin";

import type { Entry } from "./entry.ts";
import { digest } from "./limits.ts";

export interface Kept extends Entry {
  key: string;
  status: "waiting" | "sent" | "stopped";
  createdAt: number;
  nextAt: number;
  attempts: number;
  problem: string;
}

interface Target {
  address: string;
  secret: string;
}

type Outcome = { sent: true } | { sent: false; problem: string; unreachable?: boolean; newKey?: boolean };

const MINUTE = 60_000;
const DAY = 24 * 60 * MINUTE;
const ANSWER_WITHIN = 8_000;
const SEND_WITHIN = 15_000;
const RETRY_AFTER = [1, 2, 5, 10, 20].map((minutes) => minutes * MINUTE);
const RETRY_EVERY = 30 * MINUTE;
const RETRY_FOR = 21 * DAY;
const SENT_KEPT_FOR = 7 * DAY;
const SAME_ENTRY_WITHIN = 10 * MINUTE;

const NOT_SET_UP = "The madOps address and secret aren't saved yet.";
const UNREADABLE = "This website can't read the signing secret any more. Enter it again and save.";

export const entries = (ctx: PluginContext) => ctx.storage["entries"] as StorageCollection<Kept>;

export function webhookAddress(text: string): string | null {
  const trimmed = text.trim();
  if (trimmed.length > 500 || !URL.canParse(trimmed)) return null;
  const url = new URL(trimmed);
  if (url.protocol !== "https:" || url.username !== "" || url.password !== "") return null;
  if (!/\/hooks\/workflows\/[^/]+$/.test(url.pathname)) return null;
  return url.origin + url.pathname;
}

async function target(ctx: PluginContext): Promise<Target | string> {
  const address = await ctx.settings.get<string>("address");
  if (!address) return NOT_SET_UP;
  try {
    const secret = await ctx.settings.get<string>("secret");
    return secret ? { address, secret } : NOT_SET_UP;
  } catch {
    return UNREADABLE;
  }
}

async function sign(secret: string, body: string): Promise<string> {
  const text = new TextEncoder();
  const key = await crypto.subtle.importKey("raw", text.encode(secret), { name: "HMAC", hash: "SHA-256" }, false, ["sign"]);
  const signature = await crypto.subtle.sign("HMAC", key, text.encode(body));
  return Array.from(new Uint8Array(signature), (byte) => byte.toString(16).padStart(2, "0")).join("");
}

function bodyOf(kept: Kept): string {
  const [firstName = "", ...rest] = kept.name.split(" ");
  return JSON.stringify({
    name: kept.name,
    firstName,
    lastName: rest.join(" "),
    email: kept.email,
    phone: kept.phone,
    message: kept.message,
    page: kept.page,
    sentAt: new Date(kept.createdAt).toISOString(),
  });
}

function outcomeOf(status: number, answer: unknown): Outcome {
  if (status === 200) {
    const data = (answer as { data?: { accepted?: unknown } } | null)?.data;
    if (data?.accepted === true) return { sent: true };
    if (data?.accepted === false) return { sent: false, newKey: true, problem: "madOps didn't take it. Publish the Workflow, with its trigger set to require a signed request." };
  }
  if (status === 401) return { sent: false, problem: "madOps refused the signing secret." };
  if (status === 404) return { sent: false, problem: "madOps doesn't know this address. Copy it again from the Workflow's trigger." };
  if (status === 429) return { sent: false, unreachable: true, problem: "madOps is taking too many requests right now." };
  if (status >= 500) return { sent: false, unreachable: true, problem: `madOps had a problem (${status}).` };
  return { sent: false, problem: `The address didn't answer as madOps does (${status}).` };
}

async function send(ctx: PluginContext, to: Target, kept: Kept): Promise<Outcome> {
  if (!ctx.http) return { sent: false, unreachable: true, problem: "EmDash gave this plugin no network access." };
  const body = bodyOf(kept);
  const request = ctx.http
    .fetch(to.address, {
      method: "POST",
      redirect: "manual",
      headers: { "Content-Type": "application/json", "X-Mados-Signature": await sign(to.secret, body), "Idempotency-Key": kept.key },
      body,
    })
    .then(async (response) => outcomeOf(response.status, await response.json().catch(() => null)))
    .catch((): Outcome => ({ sent: false, unreachable: true, problem: "The madOps address couldn't be reached." }));
  let timer: ReturnType<typeof setTimeout> | undefined;
  const late = new Promise<Outcome>((resolve) => {
    timer = setTimeout(() => resolve({ sent: false, unreachable: true, problem: "madOps took too long to answer." }), ANSWER_WITHIN);
  });
  const outcome = await Promise.race([request, late]);
  clearTimeout(timer);
  return outcome;
}

async function settle(ctx: PluginContext, id: string, kept: Kept, outcome: Outcome): Promise<void> {
  if (outcome.sent) {
    await entries(ctx).updateIf(id, {
      where: { key: kept.key },
      set: { status: "sent", problem: "" },
    });
    return;
  }
  const now = Date.now();
  const over = now - kept.createdAt > RETRY_FOR;
  await entries(ctx).updateIf(id, {
    where: { key: kept.key, status: "waiting" },
    set: {
      status: over ? "stopped" : "waiting",
      problem: outcome.problem,
      nextAt: now + (RETRY_AFTER[kept.attempts - 1] ?? RETRY_EVERY),
      ...(outcome.newKey ? { key: crypto.randomUUID() } : {}),
    },
  });
  ctx.log.warn(`An entry wasn't sent: ${outcome.problem}`);
}

export async function keepAndSend(ctx: PluginContext, id: string, entry: Entry): Promise<Outcome> {
  const now = Date.now();
  const kept: Kept = { ...entry, key: crypto.randomUUID(), status: "waiting", createdAt: now, nextAt: now + 2 * MINUTE, attempts: 1, problem: "" };
  if (!(await entries(ctx).compareAndSet(id, null, kept)).applied) return { sent: true };
  try {
    const to = await target(ctx);
    const outcome: Outcome = typeof to === "string" ? { sent: false, problem: to } : await send(ctx, to, kept);
    await settle(ctx, id, kept, outcome);
    if (!outcome.sent) await keepRetrying(ctx);
    return outcome;
  } catch {
    ctx.log.error("An entry is kept, but its first attempt broke off.");
    return { sent: false, problem: "The attempt broke off." };
  }
}

export async function idOf(ctx: PluginContext, entry: Entry, now: number): Promise<{ id: string; repeated: boolean }> {
  const hash = await digest(JSON.stringify([entry.name, entry.email, entry.phone, entry.message, entry.page]));
  const window = Math.floor(now / SAME_ENTRY_WITHIN);
  const id = `${hash}-${window}`;
  const before = await entries(ctx).getMany([id, `${hash}-${window - 1}`]);
  return { id, repeated: [...before.values()].some((kept) => now - kept.createdAt < SAME_ENTRY_WITHIN) };
}

export async function sendWaiting(ctx: PluginContext, most: number, all = false): Promise<{ sent: number; problem: string }> {
  const started = Date.now();
  const result = { sent: 0, problem: "" };
  const due = await entries(ctx).query({
    where: all ? { status: { in: ["waiting", "stopped"] } } : { status: "waiting", nextAt: { lte: started } },
    orderBy: { nextAt: "asc" },
    limit: most,
  });
  if (due.items.length === 0) return result;
  const to = await target(ctx);
  if (typeof to === "string") return { sent: 0, problem: to };
  for (const { id, data } of due.items) {
    const now = Date.now();
    if (now - started > SEND_WITHIN) break;
    const claimed = await entries(ctx).updateIf(id, {
      where: { status: data.status, attempts: data.attempts },
      set: { status: "waiting", nextAt: now + 2 * MINUTE },
      delta: { attempts: { inc: 1 } },
    });
    if (!claimed.applied) continue;
    const outcome = await send(ctx, to, claimed.data);
    await settle(ctx, id, claimed.data, outcome);
    if (outcome.sent) result.sent++;
    else {
      result.problem = outcome.problem;
      if (outcome.unreachable) break;
    }
  }
  return result;
}

export async function forgetSent(ctx: PluginContext, now: number): Promise<void> {
  for (let page = 0; page < 5; page++) {
    const old = await entries(ctx).query({ where: { status: "sent", createdAt: { lt: now - SENT_KEPT_FOR } }, limit: 50 });
    if (old.items.length === 0) return;
    await entries(ctx).deleteMany(old.items.map((item) => item.id));
  }
}

export async function keepRetrying(ctx: PluginContext): Promise<void> {
  await ctx.cron?.schedule("retry", { schedule: "* * * * *" });
}

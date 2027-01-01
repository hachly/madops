// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: MIT

import type { StorageCollection } from "emdash";
import type { PluginContext } from "emdash/plugin";

interface Count {
  n: number;
  until: number;
}

const HOUR = 60 * 60_000;
const VISITOR_WINDOW = 10 * 60_000;
const PER_VISITOR = 5;
const PER_SITE = 200;

const counts = (ctx: PluginContext) => ctx.storage["limits"] as StorageCollection<Count>;

export async function digest(text: string): Promise<string> {
  const hash = await crypto.subtle.digest("SHA-256", new TextEncoder().encode(text));
  return Array.from(new Uint8Array(hash), (byte) => byte.toString(16).padStart(2, "0")).join("");
}

function network(ip: string): string {
  if (!ip.includes(":") || ip.includes(".")) return ip;
  const [head = "", tail] = ip.toLowerCase().split("::");
  const left = head === "" ? [] : head.split(":");
  const right = tail === undefined || tail === "" ? [] : tail.split(":");
  const groups = tail === undefined ? left : [...left, ...Array<string>(Math.max(0, 8 - left.length - right.length)).fill("0"), ...right];
  return groups.slice(0, 4).map((group) => group.replace(/^0+(?=.)/, "")).join(":");
}

async function take(ctx: PluginContext, id: string, most: number, until: number): Promise<boolean> {
  const one = { where: { n: { lt: most } }, delta: { n: { inc: 1 } } };
  if ((await counts(ctx).updateIf(id, one)).applied) return true;
  if ((await counts(ctx).compareAndSet(id, null, { n: 1, until })).applied) return true;
  return (await counts(ctx).updateIf(id, one)).applied;
}

export async function withinLimits(ctx: PluginContext, ip: string | null, now: number): Promise<boolean> {
  const hour = Math.floor(now / HOUR);
  const site = `site-${hour}`;
  if (((await counts(ctx).get(site))?.n ?? 0) >= PER_SITE) return false;
  if (ip !== null) {
    const window = Math.floor(now / VISITOR_WINDOW);
    const visitor = `visitor-${await digest(`${window} ${network(ip)}`)}`;
    if (!(await take(ctx, visitor, PER_VISITOR, (window + 1) * VISITOR_WINDOW))) return false;
  }
  return take(ctx, site, PER_SITE, (hour + 1) * HOUR);
}

export async function forgetOldLimits(ctx: PluginContext, now: number): Promise<void> {
  for (let page = 0; page < 5; page++) {
    const old = await counts(ctx).query({ where: { until: { lt: now } }, limit: 50 });
    if (old.items.length === 0) return;
    await counts(ctx).deleteMany(old.items.map((item) => item.id));
  }
}

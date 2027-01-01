// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: MIT

import { pluginResponse, pluginRoute, type PluginContext, type SandboxedPlugin } from "emdash/plugin";

import { answerAdmin, ownPath } from "./admin.ts";
import { entries, forgetSent, idOf, keepAndSend, keepRetrying, sendWaiting } from "./delivery.ts";
import { checkEntry } from "./entry.ts";
import { forgetOldLimits, withinLimits } from "./limits.ts";

const LARGEST_ENTRY = 64 * 1024;
const SENT_PER_RUN = 6;

async function startSchedule(ctx: PluginContext): Promise<void> {
  await keepRetrying(ctx);
  await ctx.cron?.schedule("tidy", { schedule: "17 * * * *" });
}

function answer(json: boolean, status: number, words: string, field?: string) {
  return json
    ? pluginResponse({
        status,
        headers: { "content-type": "application/json; charset=utf-8" },
        body: { kind: "text", value: JSON.stringify({ ok: status === 200, message: words, ...(field ? { field } : {}) }) },
      })
    : pluginResponse({ status, headers: { "content-type": "text/plain; charset=utf-8" }, body: { kind: "text", value: words } });
}

async function thankYou(ctx: PluginContext, json: boolean) {
  const page = json ? null : ownPath((await ctx.settings.get<string>("thanks")) ?? "");
  if (page) return pluginResponse({ status: 303, headers: { location: page } });
  return answer(json, 200, "Thank you. Your message was sent.");
}

const plugin: SandboxedPlugin = {
  hooks: {
    "plugin:install": async (_event, ctx) => startSchedule(ctx),
    "plugin:activate": async (_event, ctx) => startSchedule(ctx),
    "plugin:uninstall": async (event, ctx) => {
      await ctx.cron?.cancel("retry");
      await ctx.cron?.cancel("tidy");
      if (!event.deleteData) return;
      for (const collection of [entries(ctx), ctx.storage["limits"]]) {
        for (;;) {
          const { items } = (await collection?.query({ limit: 50 })) ?? { items: [] };
          if (items.length === 0) break;
          await collection?.deleteMany(items.map((item) => item.id));
        }
      }
    },
    cron: async (event, ctx) => {
      if (event.name === "retry") await sendWaiting(ctx, SENT_PER_RUN);
      if (event.name === "tidy") {
        await forgetSent(ctx, Date.now());
        await forgetOldLimits(ctx, Date.now());
      }
    },
  },
  routes: {
    submit: pluginRoute({
      public: true,
      methods: ["POST"],
      request: { body: "form-data", maxBytes: LARGEST_ENTRY, headers: ["accept", "referer"] },
      response: "raw",
      handler: async (routeCtx, ctx) => {
        const json = (routeCtx.request.headers["accept"] ?? "").includes("application/json");
        const fields = new Map<string, string>();
        for (const part of routeCtx.input.entries) {
          if (part.kind === "text" && !fields.has(part.name)) fields.set(part.name, part.value);
        }
        const checked = checkEntry(fields, routeCtx.request.headers["referer"] ?? "");
        if (checked.kind === "refused") return answer(json, 400, checked.reason, checked.field);
        if (checked.kind === "spam") return thankYou(ctx, json);

        const now = Date.now();
        const { id, repeated } = await idOf(ctx, checked.entry, now);
        if (repeated) return thankYou(ctx, json);
        const { ip } = (routeCtx.requestMeta ?? {}) as { ip?: string | null };
        if (!(await withinLimits(ctx, ip ?? null, now))) return answer(json, 429, "Too many messages were sent. Please try again later.");
        await keepAndSend(ctx, id, checked.entry);
        return thankYou(ctx, json);
      },
    }),
    admin: {
      handler: async (routeCtx, ctx) => answerAdmin(ctx, routeCtx.input, routeCtx.user?.email ?? ""),
    },
  },
};

export default plugin;

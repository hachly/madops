// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: MIT

import type { Block, BlockResponse } from "@emdash-cms/blocks";
import type { PluginContext } from "emdash/plugin";

import { entries, keepAndSend, keepRetrying, sendWaiting, webhookAddress, type Kept } from "./delivery.ts";
import { TRAP } from "./entry.ts";

const FORM_PATH = "/_emdash/api/plugins/madops/submit";
const SHOWN = 10;

const STATUS: Record<Kept["status"], string> = { sent: "Sent", waiting: "Waiting", stopped: "Stopped" };

const exampleForm = `<form method="post" action="${FORM_PATH}">
  <label>Name <input name="name" autocomplete="name" /></label>
  <label>Email <input name="email" type="email" autocomplete="email" required /></label>
  <label>Phone <input name="phone" type="tel" autocomplete="tel" /></label>
  <label>Message <textarea name="message" maxlength="5000"></textarea></label>
  <div style="position:absolute;left:-9999px" aria-hidden="true">
    <input name="${TRAP}" tabindex="-1" autocomplete="off" />
  </div>
  <button type="submit">Send</button>
</form>`;

const WORKFLOW = [
  "Add the trigger \u201cInbound webhook\u201d. Under \u201cContact from the request\u201d, enter email for the email address and phone for the phone number.",
  "Under \u201cFields to keep\u201d, add firstName, lastName, message and page.",
  "Turn on \u201cAdd a Contact when none matches\u201d and \u201cRequire a signed request\u201d.",
  "Add \u201cIf / else\u201d: when the Contact's first name is empty, \u201cUpdate contact field\u201d sets it to {{trigger.firstName}} and the last name to {{trigger.lastName}}.",
  "Add \u201cAdd note\u201d with {{trigger.message}}.",
  "In the Workflow's settings, turn on \u201cAllow re-entry\u201d, so a second message from the same person counts too.",
  "Save. Open the trigger again, choose \u201cMake a new address\u201d, and copy the address and the secret. Then publish.",
];

interface Typed {
  address?: string;
  thanks?: string;
}

async function page(ctx: PluginContext, userEmail: string, typed: Typed = {}): Promise<BlockResponse> {
  const address = await ctx.settings.get<string>("address");
  const thanks = await ctx.settings.get<string>("thanks");
  const hasSecret = await ctx.settings.get<string>("secret").then((secret) => !!secret, () => false);
  const recent = await entries(ctx).query({ orderBy: { createdAt: "desc" }, limit: SHOWN });
  const unsent = await entries(ctx).count({ status: { in: ["waiting", "stopped"] } });

  const blocks: Block[] = [{ type: "header", text: "madOps" }];
  const connected = !!address && hasSecret;
  if (!connected) blocks.push({ type: "banner", title: "Connect madOps", description: "Make the Workflow below in madOps, then paste its address and signing secret here." });
  if (unsent > 0) {
    blocks.push({
      type: "banner",
      variant: "alert",
      title: unsent === 1 ? "1 entry isn't in madOps yet" : `${unsent} entries aren't in madOps yet`,
      description: "Kept here and sent again automatically. The table below says why.",
    });
    blocks.push({ type: "actions", elements: [{ type: "button", action_id: "send_now", label: "Send them now", style: "primary" }] });
  }
  blocks.push({
    type: "accordion",
    label: "The Workflow to make in madOps",
    default_open: !connected,
    blocks: WORKFLOW.map((text, step) => ({ type: "section", text: `${step + 1}. ${text}` })),
  });
  blocks.push(
    {
      type: "form",
      block_id: "connection",
      fields: [
        { type: "text_input", action_id: "address", label: "Webhook address", placeholder: "https://\u2026/hooks/workflows/\u2026", initial_value: typed.address ?? address ?? "" },
        { type: "secret_input", action_id: "secret", label: "Signing secret", has_value: hasSecret },
        { type: "text_input", action_id: "thanks", label: "Thank-you page on this website (optional)", placeholder: "/thank-you", initial_value: typed.thanks ?? thanks ?? "" },
      ],
      submit: { label: "Save", action_id: "save" },
    },
    { type: "divider" },
    { type: "header", text: "Send a test" },
    { type: "context", text: "madOps treats the test like any entry: it adds the Contact and starts the Workflow." },
    {
      type: "form",
      block_id: "test",
      fields: [{ type: "text_input", action_id: "email", label: "Email address for the test", initial_value: userEmail }],
      submit: { label: "Send a test", action_id: "test" },
    },
    { type: "divider" },
    { type: "header", text: "Latest entries" },
    {
      type: "table",
      page_action_id: "entries",
      empty_text: "No entries yet",
      columns: [
        { key: "at", label: "Received", format: "relative_time" },
        { key: "status", label: "Status", format: "badge" },
        { key: "name", label: "Name" },
        { key: "contact", label: "Email or phone" },
        { key: "note", label: "Note" },
      ],
      rows: recent.items.map(({ data }) => ({
        at: new Date(data.createdAt).toISOString(),
        name: data.name || "\u2013",
        contact: data.email || data.phone,
        status: STATUS[data.status],
        note: data.problem || data.page,
      })),
    },
    { type: "divider" },
    { type: "header", text: "Put the form on your website" },
    { type: "context", text: `Any form that posts these fields to ${FORM_PATH} works. Keep the hidden field: it catches bots.` },
    { type: "code", language: "tsx", code: exampleForm },
  );
  return { blocks };
}

type Toast = NonNullable<BlockResponse["toast"]>;

const textOf = (values: unknown, name: string): string => {
  const value = typeof values === "object" && values !== null ? (values as Record<string, unknown>)[name] : undefined;
  return typeof value === "string" ? value.trim() : "";
};

async function save(ctx: PluginContext, values: unknown): Promise<{ toast: Toast; typed?: Typed }> {
  const typed = { address: textOf(values, "address"), thanks: textOf(values, "thanks") };
  const secret = textOf(values, "secret");
  const address = webhookAddress(typed.address);
  if (address === null) {
    return { typed, toast: { type: "error", message: "Paste the whole address from madOps. It starts with https:// and contains /hooks/workflows/." } };
  }
  const thanks = typed.thanks === "" ? "" : ownPath(typed.thanks);
  if (thanks === null) {
    return { typed, toast: { type: "error", message: "Enter the thank-you page as a path on this website, such as /thank-you." } };
  }
  if (secret !== "") {
    try {
      await ctx.settings.set("secret", secret);
    } catch {
      return { typed, toast: { type: "error", message: "EmDash couldn't store the secret. Set EMDASH_ENCRYPTION_KEY on this website's server, then save again." } };
    }
  }
  await ctx.settings.set("address", address);
  await ctx.settings.set("thanks", thanks);
  await keepRetrying(ctx);
  const { sent, problem } = await sendWaiting(ctx, 3, true);
  if (problem !== "") return { toast: { type: "error", message: `Saved. ${problem}` } };
  return { toast: { type: "success", message: sent > 0 ? "Saved. Waiting entries are on their way." : "Saved. Send a test to check it." } };
}

export function ownPath(path: string): string | null {
  const here = "https://this.website.invalid";
  if (path.length > 500 || !path.startsWith("/") || !URL.canParse(path, here)) return null;
  const url = new URL(path, here);
  return url.origin === here && !url.pathname.startsWith("//") ? url.pathname + url.search + url.hash : null;
}

async function sendTest(ctx: PluginContext, values: unknown): Promise<Toast> {
  const email = textOf(values, "email");
  if (!/^[^\s@]+@[^\s@]+$/.test(email) || email.length > 254) return { type: "error", message: "Enter an email address for the test." };
  const outcome = await keepAndSend(ctx, `test-${crypto.randomUUID()}`, {
    name: "EmDash Test",
    email,
    phone: "",
    message: "This is a test from the madOps plugin for EmDash.",
    page: ctx.site.url,
  });
  return outcome.sent ? { type: "success", message: "madOps took the test. Check that the Contact is there." } : { type: "error", message: outcome.problem };
}

async function sendNow(ctx: PluginContext): Promise<Toast> {
  const { sent, problem } = await sendWaiting(ctx, 5, true);
  if (problem !== "") return { type: "error", message: problem };
  return { type: "success", message: sent === 1 ? "Sent 1 entry." : `Sent ${sent} entries.` };
}

export async function answerAdmin(ctx: PluginContext, input: unknown, userEmail: string): Promise<BlockResponse> {
  const { type, action_id: action, values } = (typeof input === "object" && input !== null ? input : {}) as Record<string, unknown>;
  if (type === "form_submit" && action === "save") {
    const { toast, typed } = await save(ctx, values);
    return { ...(await page(ctx, userEmail, typed)), toast };
  }
  if (type === "form_submit" && action === "test") {
    const toast = await sendTest(ctx, values);
    return { ...(await page(ctx, userEmail)), toast };
  }
  if (type === "block_action" && action === "send_now") {
    const toast = await sendNow(ctx);
    return { ...(await page(ctx, userEmail)), toast };
  }
  return page(ctx, userEmail);
}

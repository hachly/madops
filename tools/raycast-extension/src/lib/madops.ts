// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: MIT

import { callTool, MadopsError, type Connection } from "./api.ts";
import { submit, type Store } from "./submit.ts";

export interface SubAccount {
  id: string;
  label: string;
}

export interface Contact {
  id: string;
  firstName?: string | null;
  lastName?: string | null;
  email?: string | null;
  phone?: string | null;
  companyName?: string | null;
  city?: string | null;
  type?: "lead" | "customer";
  dnd?: string[];
  tags: { id: string; name: string }[];
  createdAt: string;
  lastActivityAt?: string | null;
}

export interface Opportunity {
  id: string;
  name: string;
  pipelineId: string;
  stageId: string;
  status: "open" | "won" | "lost" | "abandoned";
  value?: { amountMicros: number; currency: string };
  contactId: string | null;
  expectedCloseDate?: string | null;
  daysSinceStageChange: number;
}

export interface OpportunityRow extends Opportunity {
  stage?: string;
  pipeline?: string;
  contact?: Contact;
}

export interface NewContact {
  firstName?: string;
  lastName?: string;
  email?: string;
  phone?: string;
  companyName?: string;
}

export type Priority = "low" | "normal" | "high" | "urgent";

export interface NewTask {
  title: string;
  description?: string;
  dueAt?: string;
  priority: Priority;
  recordIds: string[];
  assigneeIds: string[];
}

export type RecordPath = "contacts" | "opportunities" | "tasks";

export const recordUrl = (connection: Connection, subAccountId: string, path: RecordPath, id: string): string =>
  `${connection.address}/s/${subAccountId}/${path}/${id}`;

export const contactName = (contact: Contact): string =>
  [contact.firstName, contact.lastName].filter(Boolean).join(" ") || contact.email || contact.phone || "No name";

export function contactLabel(contact: Contact): string {
  const name = contactName(contact);
  const beside = [contact.email, contact.phone, contact.companyName].find((value) => value && value !== name);
  return beside ? `${name} (${beside})` : name;
}

export function money(value: { amountMicros: number; currency: string }): string {
  const amount = value.amountMicros / 1_000_000;
  try {
    return new Intl.NumberFormat("en-US", {
      style: "currency",
      currency: value.currency,
      trailingZeroDisplay: "stripIfInteger",
    }).format(amount);
  } catch {
    return `${amount} ${value.currency}`;
  }
}

export function contactFromSearch(text: string): NewContact {
  const given = text.trim();
  if (given === "") return {};
  if (given.includes("@")) return { email: given };
  if (/^[+\d][\d\s().-]{4,}$/.test(given)) return { phone: given };
  const [firstName, ...rest] = given.split(/\s+/);
  return { firstName, lastName: rest.join(" ") };
}

const notAllowed = (error: unknown): boolean =>
  error instanceof MadopsError && (error.problem === "right" || error.code === "not_found");

const unnamed = (id: string): SubAccount => ({ id, label: `Sub-account ending in ${id.slice(-4)}` });

export function labelled(places: { id: string; name: string }[]): SubAccount[] {
  const times = new Map<string, number>();
  for (const { name } of places) times.set(name, (times.get(name) ?? 0) + 1);
  return places.map(({ id, name }) => ({
    id,
    label: (times.get(name) ?? 0) > 1 ? `${name} (ID ends in ${id.slice(-4)})` : name,
  }));
}

export interface Reading {
  connection: Connection;
  subAccountId?: string;
  signal?: AbortSignal;
}

const read = <T>({ connection, ...options }: Reading, tool: string, input: object): Promise<T> =>
  callTool<T>(connection, tool, input, options);

async function everyPage<Key extends string, T>(at: Reading, tool: string, key: Key): Promise<T[]> {
  const all: T[] = [];
  let cursor: string | null = null;
  do {
    const page: Record<Key, T[]> & { cursor: string | null } = await read(at, tool, { limit: 200, cursor });
    all.push(...page[key]);
    cursor = page.cursor;
  } while (cursor);
  return all;
}

async function namedOne(connection: Connection, id: string): Promise<{ id: string; name: string }> {
  try {
    const { name } = await callTool<{ name: string }>(connection, "clients.get", { id }, { subAccountId: id });
    return { id, name };
  } catch (error) {
    if (notAllowed(error)) return { id, name: unnamed(id).label };
    throw error;
  }
}

export async function subAccounts(connection: Connection, given: string[]): Promise<SubAccount[]> {
  const fromPreferences = async (message: string) => {
    if (given.length === 0) throw new MadopsError("sub-account", message);
    return labelled(await Promise.all(given.map((id) => namedOne(connection, id))));
  };
  let session: { subAccountId: string | null };
  try {
    session = await callTool(connection, "session.get", {});
  } catch (error) {
    if (!(error instanceof MadopsError) || error.code !== "not_found") throw error;
    return fromPreferences(
      "This API key works in some Sub-accounts only. Put their IDs in the preferences, with commas between them.",
    );
  }
  if (session.subAccountId) return labelled([await namedOne(connection, session.subAccountId)]);
  let found: { id: string; name: string }[];
  try {
    found = await everyPage({ connection }, "clients.list", "clients");
  } catch (error) {
    if (!notAllowed(error)) throw error;
    return fromPreferences(
      "This API key may not list Sub-accounts. Make one with the View right for Sub-accounts, or put the Sub-account ID in the preferences.",
    );
  }
  if (found.length === 0) throw new MadopsError("sub-account", "This API key reaches no Sub-account.");
  return labelled(found);
}

export async function contactsByIds(at: Reading, ids: string[]): Promise<Contact[]> {
  if (ids.length === 0) return [];
  return (await read<{ contacts: Contact[] }>(at, "contacts.list", { ids, count: false })).contacts;
}

export async function findContacts(at: Reading, text: string): Promise<Contact[]> {
  const q = text.trim();
  if (q === "") {
    const sort = ["lastActivityAt", "createdAt"].map((field) => ({ field, direction: "desc" }));
    return (await read<{ contacts: Contact[] }>(at, "contacts.list", { sort, limit: 20, count: false })).contacts;
  }
  const { hits } = await read<{ hits: { id: string }[] }>(at, "search.query", { q, kinds: ["contact"] });
  return contactsByIds(
    at,
    hits.map((hit) => hit.id),
  );
}

export async function findOpportunities(
  at: Reading,
  text: string,
): Promise<{ opportunities: OpportunityRow[]; count: number }> {
  const q = text.trim();
  const [found, { pipelines }] = await Promise.all([
    read<{ opportunities: Opportunity[]; count: number }>(at, "opportunities.list", {
      ...(q ? { filter: { field: "name", op: "contains", value: q } } : {}),
      sort: [{ field: "createdAt", direction: "desc" }],
      limit: 50,
      count: true,
    }),
    read<{ pipelines: { id: string; name: string; stages: { id: string; name: string }[] }[] }>(
      at,
      "pipelines.list",
      {},
    ),
  ]);
  const ids = [...new Set(found.opportunities.flatMap((one) => (one.contactId ? [one.contactId] : [])))];
  const contacts = await contactsByIds(at, ids).catch((error: unknown) => {
    if (notAllowed(error)) return [];
    throw error;
  });
  return {
    count: found.count,
    opportunities: found.opportunities.map((one) => {
      const pipeline = pipelines.find((p) => p.id === one.pipelineId);
      return {
        ...one,
        pipeline: pipeline?.name,
        stage: pipeline?.stages.find((s) => s.id === one.stageId)?.name,
        contact: contacts.find((c) => c.id === one.contactId),
      };
    }),
  };
}

export const staff = (at: Reading): Promise<{ id: string; name: string; email: string }[]> =>
  everyPage(at, "users.list", "users");

export interface Writing {
  store: Store;
  connection: Connection;
  subAccountId: string;
}

export const createContact = ({ store, connection, subAccountId }: Writing, contact: NewContact) =>
  submit<{ result: "created" | "updated"; contact: Contact; skipped: { field: string }[] }>(
    store,
    connection,
    subAccountId,
    "contacts.upsert",
    { ...contact, blanksOnly: true },
  );

export const addNote = ({ store, connection, subAccountId }: Writing, recordId: string, body: string) =>
  submit<{ id: string }>(store, connection, subAccountId, "records.notes.create", { recordIds: [recordId], body });

export const createTask = ({ store, connection, subAccountId }: Writing, task: NewTask) =>
  submit<{ id: string }>(store, connection, subAccountId, "tasks.create", task);

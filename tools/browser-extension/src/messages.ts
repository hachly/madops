// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: MIT

import type { Problem } from './api.ts';
import type { Profile } from './sites/site.ts';

export const RIGHTS = [
  'contacts.list',
  'contacts.get',
  'contacts.update',
  'contacts.upsert',
  'records.notes.create',
  'records.tags.add',
  'records.timeline.list',
  'tasks.create',
  'tags.list',
  'users.list',
  'opportunities.list',
  'pipelines.list',
  'calendars.bookings.list',
  'activity-log.undo',
  'custom-fields.list',
  'opportunities.create',
] as const;
export type Right = (typeof RIGHTS)[number];

export interface Client {
  id: string;
  name: string;
}

export interface Place {
  brand: string;
  accent: string | null;
  subAccountId: string;
  clients: Client[];
  reach: 'one' | 'all' | 'some';
  country: string | null;
  may: Right[];
  assignee: { id: string; name: string } | null;
}

export interface Found {
  id: string;
  name: string;
  firstName: string;
  lastName: string;
  emails: string[];
  phones: string[];
  handles: { channel: string; value: string }[];
  company: string;
  city: string;
  filled: string[];
  tags: string[];
  ownerId: string | null;
  url: string;
}

export interface Sought {
  email: string;
  phone: string;
  handle?: { channel: string; value: string } | undefined;
}

interface At {
  at: string;
}

export interface Picked {
  tab: { id?: number; url?: string };
  link: string | null;
  at: number;
}
export const PICKED = 'picked';

export interface Glance {
  owner: string | null;
  opportunities: { name: string; stage: string }[];
  note: string | null;
  booking: { title: string; start: string } | null;
}

export type Gap = 'email' | 'phone' | 'firstName' | 'lastName' | 'profile';

export interface Shape {
  jobTitle: { key: string; name: string } | null;
  website: { key: string; name: string } | null;
  links: { key: string; name: string }[];
  pipelines: { id: string; name: string; stages: { id: string; name: string }[] }[];
}

export interface More {
  company: string;
  jobTitle: string;
  website: string;
  city: string;
}

export interface Draft {
  id: string;
  at: string;
  page: string;
  selected: string;
  firstName: string;
  lastName: string;
  email: string;
  phone: string;
  otherEmails: string[];
  otherPhones: string[];
  read: boolean;
  business: boolean;
  unsure: boolean;
  profile: Profile | null;
  maybe: string | null;
  note: string | null;
  task: { title: string; day: string } | null;
  existing: Found | null;
  adds: Partial<Record<Gap, string>>;
  tags: string[] | null;
  guess: More;
  more: More | null;
  fields: Record<string, string>;
  lines: string[];
  opportunity: { pipelineId: string; stageId: string; name: string } | null;
  saving: boolean;
  approvals: { [part: string]: string };
}

export interface Skipped {
  part: string;
  why: 'held' | 'filled' | 'unclear';
}

export interface Saved {
  contact: Found;
  outcome: 'created' | 'updated' | 'untouched';
  skipped: Skipped[];
  note: 'saved' | Problem | null;
  task: 'saved' | Problem | null;
  tags: 'saved' | Problem | null;
  opportunity: 'saved' | Problem | null;
  entries: string[];
}

export interface Requests {
  place: { ask: object; answer: Place | null };
  refresh: { ask: object; answer: Place };
  connect: {
    ask: { key: string; subAccountId?: string; name?: string };
    answer: Place | { choose: Client[] } | { need: 'client' | 'name' };
  };
  move: { ask: { client: Client }; answer: Place };
  clients: { ask: object; answer: Client[] };
  people: { ask: At; answer: { id: string; name: string }[] };
  assign: { ask: { assignee: Place['assignee'] }; answer: null };
  find: { ask: At & Sought & { name: { firstName: string; lastName: string; business: boolean } | null }; answer: { found: Found[]; alike: Found[] } };
  findEach: { ask: At & { people: { email: string; phone: string }[] }; answer: (Found | null)[] };
  glance: { ask: At & { contact: Found }; answer: Glance };
  tags: { ask: At; answer: string[] };
  shape: { ask: At; answer: Shape };
  save: { ask: { draft: Draft }; answer: Saved };
  undo: { ask: At & { contactId: string; entries: string[] }; answer: 'all' | 'some' };
  disconnect: { ask: object; answer: null };
}

export function nameIn({ clients, brand }: Place, id: string): string {
  return clients.find((client) => client.id === id)?.name ?? brand;
}

export type Answer<T> = { ok: true; value: T } | { ok: false; problem: Problem };

export async function ask<K extends keyof Requests>(kind: K, details: Requests[K]['ask']): Promise<Answer<Requests[K]['answer']>> {
  return (await chrome.runtime.sendMessage({ ...details, kind })) as Answer<Requests[K]['answer']>;
}

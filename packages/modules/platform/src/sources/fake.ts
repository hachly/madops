// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import {
  SOURCES,
  SOURCE_KINDS,
  SourceRefusal,
  SourceUnavailable,
  type ImportSource,
  type ImportSources,
  type SourceAppointment,
  type SourceCalendar,
  type SourceCall,
  type SourceCompany,
  type SourceContact,
  type SourceCredential,
  type SourceCustomValue,
  type SourceField,
  type SourceKind,
  type SourceMessage,
  type SourceName,
  type SourceNote,
  type SourceObject,
  type SourceOpportunity,
  type SourcePipeline,
  type SourceRecording,
  type SourceTask,
  type SourceUser,
} from './port.ts';

export interface FakeBusiness {
  id: string;
  name: string;
  currency: string | null;
  users: SourceUser[];
  fields: SourceField[];
  pipelines: SourcePipeline[];
  calendars: SourceCalendar[];
  customValues: SourceCustomValue[];
  companies: SourceCompany[];
  contacts: SourceContact[];
  opportunities: SourceOpportunity[];
  appointments: SourceAppointment[];
  notes: SourceNote[];
  tasks: SourceTask[];
  messages: SourceMessage[];
  calls: SourceCall[];
  recordings: SourceRecording[];
}

export type FakeBusinessInput = Pick<FakeBusiness, 'id' | 'name'> & Partial<Omit<FakeBusiness, 'id' | 'name'>>;

export interface FakeImportSources {
  readonly sources: ImportSources;
  pageSize: number;
  readonly requests: { source: SourceName; what: 'connect' | 'setup' | SourceKind; cursor: string | null }[];
  addBusiness(source: SourceName, business: FakeBusinessInput, access: { token: string }): FakeBusiness;
  business(source: SourceName, id: string): FakeBusiness | undefined;
  revoke(source: SourceName, token: string): void;
  unavailableNext(source: SourceName, times?: number, retryAfterMs?: number): void;
}

const WITHOUT: Readonly<Partial<Record<SourceName, readonly SourceKind[]>>> = { hubspot: ['appointment', 'message', 'call', 'recording'] };
const kindsOf = (source: SourceName): SourceKind[] => SOURCE_KINDS.filter((kind) => !(WITHOUT[source] ?? []).includes(kind));

const LISTS: Readonly<Record<SourceKind, keyof FakeBusiness>> = {
  company: 'companies',
  contact: 'contacts',
  opportunity: 'opportunities',
  appointment: 'appointments',
  note: 'notes',
  task: 'tasks',
  message: 'messages',
  call: 'calls',
  recording: 'recordings',
};

export function fakeImportSources(): FakeImportSources {
  const businesses = new Map<string, FakeBusiness>();
  const keys = new Map<string, string>();
  const revoked = new Set<string>();
  const failing = new Map<SourceName, { times: number; retryAfterMs: number }>();
  const requests: FakeImportSources['requests'] = [];
  const at = (source: SourceName, id: string) => `${source}:${id}`;

  function ask(source: SourceName, what: 'connect' | 'setup' | SourceKind, cursor: string | null): void {
    requests.push({ source, what, cursor });
    const fail = failing.get(source);
    if (fail && fail.times > 0) {
      fail.times -= 1;
      throw new SourceUnavailable('The source is busy; try again shortly.', fail.retryAfterMs);
    }
  }

  function read(source: SourceName, credential: SourceCredential): FakeBusiness {
    const id = keys.get(at(source, credential.token));
    if (id === undefined || revoked.has(at(source, credential.token))) throw new SourceRefusal('The source does not accept this key.');
    const business = businesses.get(at(source, id));
    if (!business) throw new SourceRefusal('This key does not reach that business.');
    return business;
  }

  function sourceOf(name: SourceName): ImportSource {
    return {
      name,
      connect(credential) {
        try {
          ask(name, 'connect', null);
        } catch (error) {
          return Promise.reject(error instanceof Error ? error : new Error(String(error)));
        }
        try {
          const b = read(name, credential);
          return Promise.resolve({ ok: true as const, business: { id: b.id, name: b.name } });
        } catch (error) {
          return Promise.resolve({ ok: false as const, reason: error instanceof Error ? error.message : 'The source refused.' });
        }
      },
      setup(credential) {
        try {
          ask(name, 'setup', null);
          const b = read(name, credential);
          const totals: Partial<Record<SourceKind, number>> = {};
          for (const kind of kindsOf(name)) totals[kind] = (b[LISTS[kind]] as unknown[]).length;
          return Promise.resolve({
            business: { id: b.id, name: b.name },
            currency: b.currency,
            users: structuredClone(b.users),
            fields: structuredClone(b.fields),
            pipelines: structuredClone(b.pipelines),
            calendars: structuredClone(b.calendars),
            customValues: structuredClone(b.customValues),
            kinds: kindsOf(name),
            totals,
          });
        } catch (error) {
          return Promise.reject(error instanceof Error ? error : new Error(String(error)));
        }
      },
      page(credential, kind, cursor) {
        try {
          ask(name, kind, cursor);
          const b = read(name, credential);
          if (!kindsOf(name).includes(kind)) return Promise.resolve({ items: [], next: null });
          const all = b[LISTS[kind]] as SourceObject[];
          const from = cursor === null ? 0 : Number(cursor);
          if (!Number.isInteger(from) || from < 0) throw new Error(`the fake source was given a cursor it never made: ${cursor}`);
          const size = Math.max(1, api.pageSize);
          const items = structuredClone(all.slice(from, from + size));
          return Promise.resolve({ items, next: from + size < all.length ? String(from + size) : null });
        } catch (error) {
          return Promise.reject(error instanceof Error ? error : new Error(String(error)));
        }
      },
    };
  }

  const sources = Object.fromEntries(SOURCES.map((name) => [name, sourceOf(name)])) as Record<SourceName, ImportSource>;
  const api: FakeImportSources = {
    sources,
    pageSize: 50,
    requests,
    addBusiness(source, input, access) {
      const business: FakeBusiness = {
        currency: null,
        users: [],
        fields: [],
        pipelines: [],
        calendars: [],
        customValues: [],
        companies: [],
        contacts: [],
        opportunities: [],
        appointments: [],
        notes: [],
        tasks: [],
        messages: [],
        calls: [],
        recordings: [],
        ...input,
      };
      businesses.set(at(source, business.id), business);
      keys.set(at(source, access.token), business.id);
      return business;
    },
    business: (source, id) => businesses.get(at(source, id)),
    revoke(source, token) {
      revoked.add(at(source, token));
    },
    unavailableNext(source, times = 1, retryAfterMs = 60_000) {
      failing.set(source, { times, retryAfterMs });
    },
  };
  return api;
}

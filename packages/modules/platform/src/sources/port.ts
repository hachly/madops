// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

export const SOURCES = ['gohighlevel', 'hubspot'] as const;
export type SourceName = (typeof SOURCES)[number];

export interface SourceCredential {
  token: string;
  businessId?: string;
}

export interface SourceBusiness {
  id: string;
  name: string;
}

export type ConnectAnswer = { ok: true; business: SourceBusiness } | { ok: false; reason: string };

export const SOURCE_KINDS = ['company', 'contact', 'opportunity', 'appointment', 'note', 'task', 'message', 'call', 'recording'] as const;
export type SourceKind = (typeof SOURCE_KINDS)[number];

export interface SourceUser {
  id: string;
  name: string;
  email: string | null;
}

export const SOURCE_FIELD_TYPES = ['text', 'long-text', 'number', 'money', 'date', 'datetime', 'checkbox', 'single-choice', 'multiple-choice', 'phone', 'email', 'link'] as const;
export type SourceFieldType = (typeof SOURCE_FIELD_TYPES)[number];

export interface SourceField {
  id: string;
  object: 'contact' | 'company' | 'opportunity';
  name: string;
  type: SourceFieldType | null;
  options: string[];
}

export interface SourceStage {
  id: string;
  name: string;
  probability: number | null;
}

export interface SourcePipeline {
  id: string;
  name: string;
  stages: SourceStage[];
}

export interface SourceCalendar {
  id: string;
  name: string;
  timeZone: string | null;
  durationMinutes: number | null;
}

export interface SourceCustomValue {
  id: string;
  name: string;
  value: string;
}

export interface SourceSetup {
  business: SourceBusiness;
  currency: string | null;
  users: SourceUser[];
  fields: SourceField[];
  pipelines: SourcePipeline[];
  calendars: SourceCalendar[];
  customValues: SourceCustomValue[];
  lostReasons?: { id: string; name: string }[];
  kinds: SourceKind[];
  totals: Partial<Record<SourceKind, number>>;
  unread?: { kind: SourceKind; permission: string }[];
}

export interface SourceAddress {
  line1: string | null;
  city: string | null;
  region: string | null;
  postalCode: string | null;
  country: string | null;
}

export const DND_CHANNELS = ['sms', 'email', 'email:marketing', 'call', 'whatsapp', 'facebook'] as const;
export type DndChannel = (typeof DND_CHANNELS)[number];

export interface SourceContact {
  kind: 'contact';
  id: string;
  firstName: string | null;
  lastName: string | null;
  email: string | null;
  phone: string | null;
  emails?: { value: string }[];
  phones?: { value: string; label: string | null }[];
  type?: string | null;
  companyName: string | null;
  companyIds: string[];
  tags: string[];
  fields: Record<string, unknown>;
  ownerId: string | null;
  source: string | null;
  address: SourceAddress | null;
  dateOfBirth: string | null;
  timeZone: string | null;
  dnd: { all: boolean; channels: DndChannel[] };
  createdAt: string | null;
}

export interface SourceCompany {
  kind: 'company';
  id: string;
  name: string;
  domain: string | null;
  phone: string | null;
  email: string | null;
  address: SourceAddress | null;
  fields: Record<string, unknown>;
  ownerId: string | null;
}

export interface SourceOpportunity {
  kind: 'opportunity';
  id: string;
  name: string;
  pipelineId: string;
  stageId: string;
  status: 'open' | 'won' | 'lost' | 'abandoned';
  value: number | null;
  currency: string | null;
  contactId: string | null;
  companyId: string | null;
  ownerId: string | null;
  closeDate: string | null;
  closedAt?: string | null;
  lostReason?: string | null;
  probability?: number | null;
  source?: string | null;
  fields: Record<string, unknown>;
  createdAt: string | null;
}

export interface SourceAppointment {
  kind: 'appointment';
  id: string;
  calendarId: string;
  contactId: string | null;
  ownerId?: string | null;
  title: string | null;
  startsAt: string;
  endsAt: string | null;
  status: 'booked' | 'confirmed' | 'showed' | 'no-show' | 'cancelled';
}

export interface SourceRef {
  kind: 'contact' | 'company' | 'opportunity';
  id: string;
}

export interface SourceNote {
  kind: 'note';
  id: string;
  body: string;
  about: SourceRef[];
  ownerId: string | null;
  at: string | null;
}

export interface SourceTask {
  kind: 'task';
  id: string;
  title: string;
  body: string | null;
  dueAt: string | null;
  done: boolean;
  ownerId: string | null;
  about: SourceRef[];
}

export interface SourceMessage {
  kind: 'message';
  id: string;
  contactId: string | null;
  channel: 'sms' | 'email' | 'whatsapp' | 'facebook' | 'instagram' | 'live-chat';
  direction: 'inbound' | 'outbound';
  lost: 'unsent' | 'failed' | 'unread' | 'internal' | null;
  from: string | null;
  to: string[];
  subject?: string | null;
  html?: string | null;
  body: string;
  at: string | null;
}

export interface SourceCall {
  kind: 'call';
  id: string;
  contactId: string | null;
  lost?: 'unfinished';
  direction: 'inbound' | 'outbound';
  from: string | null;
  to: string | null;
  voicemail: boolean;
  result: string;
  seconds: number | null;
  ownerId: string | null;
  at: string | null;
}

export interface SourceRecording {
  kind: 'recording';
  id: string;
  contentType: string | null;
  contentBase64: string | null;
}

export type SourceObject = (SourceCompany | SourceContact | SourceOpportunity | SourceAppointment | SourceNote | SourceTask | SourceMessage | SourceCall | SourceRecording) & { left?: string[] };

export interface SourcePage {
  items: SourceObject[];
  next: string | null;
}

export interface ImportSource {
  readonly name: SourceName;
  connect(credential: SourceCredential): Promise<ConnectAnswer>;
  setup(credential: SourceCredential): Promise<SourceSetup>;
  page(credential: SourceCredential, kind: SourceKind, cursor: string | null): Promise<SourcePage>;
}

export class SourceUnavailable extends Error {
  readonly retryAfterMs: number;
  constructor(message: string, retryAfterMs = 60_000) {
    super(message);
    this.name = 'SourceUnavailable';
    this.retryAfterMs = retryAfterMs;
  }
}

export class SourceRefusal extends Error {
  constructor(message: string) {
    super(message);
    this.name = 'SourceRefusal';
  }
}

export type ImportSources = Readonly<Record<SourceName, ImportSource>>;

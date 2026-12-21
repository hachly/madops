// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { Lookup } from './phone.ts';
import { Tag } from './records.ts';
import { PostalAddress, TimeZone } from './shared-stage3.ts';
import { Filter, Id, Sort, contract, jsonParam, listParam, z } from './shared.ts';

export const ContactValue = z.object({ value: z.string(), label: z.string().nullable(), primary: z.boolean() });

export const PhoneValue = ContactValue.extend({ lookup: Lookup.nullable().optional() });

export const ContactType = z.enum(['lead', 'customer']);

export const Contact = z.object({
  id: Id,
  version: z.number().int(),
  firstName: z.string().nullable(),
  lastName: z.string().nullable(),
  email: z.string().nullable(),
  phone: z.string().nullable(),
  emails: z.array(ContactValue),
  phones: z.array(PhoneValue),
  type: ContactType,
  city: z.string().nullable(),
  companyName: z.string().nullable(),
  dateOfBirth: z.string().nullable(),
  address: PostalAddress.nullable(),
  timeZone: TimeZone.nullable(),
  source: z.string().nullable(),
  photoFileId: Id.nullable(),
  ownerId: Id.nullable(),
  followerIds: z.array(Id),
  tags: z.array(Tag),
  fields: z.record(z.string(), z.unknown()),
  createdAt: z.iso.datetime(),
  deletedAt: z.iso.datetime().nullable(),
  lastActivityAt: z.iso.datetime().nullable().optional(),
  engagementScore: z.number().int().optional(),
});

const NewValues = {
  firstName: z.string().trim().min(1).optional(),
  lastName: z.string().trim().optional(),
  email: z.string().optional(),
  phone: z.string().optional(),
  type: ContactType.optional(),
  city: z.string().optional(),
  companyName: z.string().optional(),
  dateOfBirth: z.string().optional(),
  address: PostalAddress.optional(),
  timeZone: TimeZone.optional(),
  source: z.string().trim().min(1).optional(),
  fields: z.record(z.string(), z.unknown()).optional(),
};

export const ContactCreate = contract({
  name: 'contacts.create',
  input: z.object({ ...NewValues, tags: z.array(z.string()).optional(), ownerId: Id.optional() }),
  output: Contact,
  errors: {
    forbidden: 'no create in Contacts',
    invalid_input:
      'fields[].path "firstName", "lastName", "email" or "phone": none of a first name, a last name, an email or a phone is given (the message names them), a value is not valid, or duplicates are not allowed and a Contact holds it (the message names that Contact and its id only when the caller may see it); "fields.<key>": unknown, a wrong type, or a required field left empty',
  },
});

export const ContactGet = contract({
  name: 'contacts.get',
  input: z.object({ id: Id }),
  output: Contact,
  errors: { not_found: 'missing, in another Sub-account, out of reach, hidden by "assigned to me only", or in the trash' },
});

export const ContactUpdate = contract({
  name: 'contacts.update',
  input: z.object({
    id: Id,
    version: z.number().int().optional(),
    firstName: z.string().trim().min(1).optional(),
    lastName: z.string().nullable().optional(),
    email: z.string().optional(),
    phone: z.string().optional(),
    emails: z.array(z.object({ value: z.string(), label: z.string().nullable().optional(), primary: z.boolean().optional() })).optional(),
    phones: z.array(z.object({ value: z.string(), label: z.string().nullable().optional(), primary: z.boolean().optional() })).optional(),
    type: ContactType.optional(),
    city: z.string().nullable().optional(),
    companyName: z.string().nullable().optional(),
    dateOfBirth: z.string().nullable().optional(),
    address: PostalAddress.nullable().optional(),
    timeZone: TimeZone.nullable().optional(),
    source: z.string().trim().min(1).nullable().optional(),
    photoFileId: Id.nullable().optional(),
    fields: z.record(z.string(), z.unknown()).optional(),
  }),
  output: Contact,
  errors: {
    forbidden: 'no edit in Contacts',
    invalid_input:
      'fields[].path "version": a conflict, the message quotes the newer values; "email", "phone", "emails.<n>.value", "phones.<n>.value": not valid, already on this Contact, or held by another Contact when duplicates are not allowed (the message names it when visible); "type": not lead or customer (the message lists both); "fields.<key>": unknown (including hidden), read-only (calculated), or the wrong type or option (the message names the field and its type or lists the options)',
  },
});

export const VisitorUpsertOutput = z.object({ contact: z.object({ id: Id }) });

export const ContactUpsert = contract({
  name: 'contacts.upsert',
  input: z.object({ ...NewValues, tags: z.array(z.string()).optional(), updatesMatched: z.boolean().optional() }),
  output: z.object({
    result: z.enum(['created', 'updated']),
    contact: Contact,
    skipped: z.array(z.object({ field: z.string(), heldBy: Id })),
  }),
  errors: {
    invalid_input: 'fields[].path "firstName", "lastName", "email" or "phone": none of a first name, a last name, an email or a phone is given',
    forbidden: 'no create or edit in Contacts, or an App without the scope (the message names it)',
  },
});

export const ContactDelete = contract({
  name: 'contacts.delete',
  input: z.object({ id: Id }),
  output: Contact,
  errors: {
    forbidden: 'no delete in Contacts',
    invalid_input: 'fields[].path "id": already in the trash',
    approval_required: 'a Connected assistant over 100 deletes in 30 days for the same User',
  },
});

export const ContactRestore = contract({
  name: 'contacts.restore',
  input: z.object({ id: Id }),
  output: Contact,
  errors: {
    forbidden: 'no delete in Contacts',
    not_found: 'not in this Sub-account\'s trash',
    invalid_input: 'fields[].path "id": duplicates are not allowed and a live Contact holds the email or phone (the message names it)',
  },
});

export const ContactErase = contract({
  name: 'contacts.erase',
  input: z.object({ id: Id }),
  output: z.object({ id: Id, erasedAt: z.iso.datetime() }),
  errors: { forbidden: 'no delete in Contacts' },
});

export const ErasureKept = z.object({ module: z.string(), what: z.string(), why: z.string(), ids: z.array(Id), count: z.number().int() });

export const ErasureGet = contract({
  name: 'contacts.erasures.get',
  input: z.object({ id: Id }),
  output: z.object({ id: Id, erasedAt: z.iso.datetime(), completedAt: z.iso.datetime().nullable(), kept: z.array(ErasureKept) }),
  errors: { not_found: 'no erasure of that Contact in this Sub-account' },
});

export const ContactExportData = contract({
  name: 'contacts.export-data',
  input: z.object({ id: Id }),
  output: z.object({ fileId: Id }),
  errors: { forbidden: 'no export in Contacts, or a Role that hides any Contact field (the message says the export would be incomplete)' },
});

export const Layout = z.object({ folders: z.array(z.object({ id: Id, hidden: z.boolean() })) });

export const LayoutSet = contract({
  name: 'contacts.layout.set',
  input: z.object({ folders: z.array(z.object({ id: Id, hidden: z.boolean().default(false) })), fieldKeys: z.array(z.string()).optional() }),
  output: Layout,
  errors: { invalid_input: 'fields[].path "folders.<n>.id": no such folder (the message gives the id); "fieldKeys.<n>": an unknown field, including one the Role hides' },
});

export const LayoutGet = contract({
  name: 'contacts.layout.get',
  input: z.object({}),
  output: Layout,
  errors: {},
});

export const ContactList = contract({
  name: 'contacts.list',
  input: z.object({
    filter: jsonParam(Filter).optional(),
    sort: listParam(jsonParam(Sort)).optional(),
    columns: listParam(z.string()).optional(),
    smartListId: Id.optional(),
    trash: z.boolean().optional(),
    cursor: z.string().optional(),
    limit: z.coerce.number().int().min(1).max(500).optional(),
    count: z.boolean().optional(),
  }),
  output: z.object({
    contacts: z.array(Contact),
    count: z.number().int(),
    cursor: z.string().nullable(),
    broken: z.array(z.object({ field: z.string(), reason: z.string() })),
  }),
  errors: {
    invalid_input:
      'fields[].path under "filter" or "sort": an unknown field, including a hidden one; an operator the field\'s type does not allow (the message names the field and lists its operators); "contains" without a value; "cursor": not from this list',
  },
});

export const SearchQuery = contract({
  name: 'search.query',
  input: z.object({ q: z.string(), kinds: listParam(z.string()).optional() }),
  output: z.object({ hits: z.array(z.object({ kind: z.string(), id: Id, name: z.string(), snippet: z.string().nullable() })) }),
  errors: { invalid_input: 'fields[].path "q": empty (the message says a query is needed)' },
});

export const ImportMapping = z.record(
  z.string(),
  z.union([z.string(), z.object({ newField: z.object({ name: z.string(), type: z.string() }) }), z.null()]),
);

export const ImportJob = z.object({
  id: Id,
  status: z.enum(['queued', 'running', 'finished']),
  mode: z.enum(['add', 'update', 'add-update']),
  rows: z.number().int(),
  added: z.number().int(),
  updated: z.number().int(),
  rejected: z.number().int(),
  rejectedFileId: Id.nullable(),
  results: z.array(z.object({ row: z.number().int(), outcome: z.enum(['added', 'updated', 'rejected']), contactId: Id.nullable(), reason: z.string().nullable() })).optional(),
});

export const ImportStart = contract({
  name: 'contacts.import.start',
  input: z.object({
    fileName: z.string(),
    contentBase64: z.string(),
    mapping: ImportMapping,
    tags: z.array(z.string()).default([]),
    mode: z.enum(['add', 'update', 'add-update']).default('add'),
  }),
  output: ImportJob.extend({ warnings: z.array(z.string()).optional() }),
  errors: {
    forbidden: 'no create in Contacts, or no edit for update modes',
    invalid_input: 'fields[].path "contentBase64": not a CSV, or no rows (the message says which); "mapping.<column>": an unknown field (a column mapped to a hidden one is skipped with a warning instead)',
  },
});

export const ImportGet = contract({ name: 'contacts.import.get', input: z.object({ id: Id, results: z.boolean().optional() }), output: ImportJob, errors: {} });

export const ExportStart = contract({
  name: 'contacts.export.start',
  input: z.object({ selection: z.union([z.object({ ids: z.array(Id) }), z.object({ filter: Filter })]), columns: z.array(z.string()).min(1) }),
  output: z.object({ id: Id, status: z.enum(['queued', 'running', 'finished']), count: z.number().int(), fileId: Id.nullable() }),
  errors: { forbidden: 'no export in Contacts', approval_required: 'a Connected assistant: every bulk export' },
});

export const ExportGet = contract({ name: 'contacts.export.get', input: z.object({ id: Id }), output: ExportStart.output, errors: {} });

export const SettingsUpdate = contract({
  name: 'contacts.settings.update',
  input: z.object({ duplicates: z.enum(['allowed', 'not-allowed']).optional(), matchFirst: z.enum(['email', 'phone']).optional() }),
  output: z.object({ duplicates: z.enum(['allowed', 'not-allowed']), matchFirst: z.enum(['email', 'phone']) }),
  errors: { forbidden: 'no manage settings in Contacts' },
});

export const DuplicatePair = z.object({
  id: Id,
  contactIds: z.tuple([Id, Id]),
  shared: z.array(z.object({ field: z.string(), value: z.string() })),
  score: z.number(),
});

export const DuplicatesList = contract({
  name: 'contacts.duplicates.list',
  input: z.object({}),
  output: z.object({ pairs: z.array(DuplicatePair), groups: z.array(z.object({ field: z.string(), value: z.string(), contactIds: z.array(Id) })) }),
  errors: {},
});

export const DuplicatesDismiss = contract({ name: 'contacts.duplicates.dismiss', input: z.object({ id: Id }), output: DuplicatePair, errors: { not_found: 'no such pair' } });

export const MergePreview = contract({
  name: 'contacts.merge.preview',
  input: z.object({
    keepId: Id,
    mergeId: Id,
    pick: z.record(z.string(), z.enum(['keep', 'merge'])).default({}),
  }),
  output: z.object({
    id: Id,
    keepId: Id,
    mergeId: Id,
    values: z.record(z.string(), z.unknown()),
    moves: z.object({ notes: z.number().int(), tags: z.number().int(), links: z.number().int(), files: z.number().int(), tasks: z.number().int() }),
    blockers: z.array(z.string()),
  }),
  errors: { forbidden: 'no delete in Contacts', invalid_input: 'fields[].path "mergeId": the same Contact as keepId (the message says two different Contacts are needed)', not_found: 'either Contact is missing or hidden' },
});

export const MergeApply = contract({
  name: 'contacts.merge.apply',
  input: z.object({
    previewId: Id.optional(),
    keepId: Id.optional(),
    mergeId: Id.optional(),
    pick: z.record(z.string(), z.enum(['keep', 'merge'])).optional(),
  }),
  output: Contact,
  errors: {
    forbidden: 'no delete in Contacts',
    invalid_input: 'fields[].path "previewId": a conflict, either Contact changed since the preview; "keepId"/"mergeId": no preview and not both Contacts named, the same Contact twice, or (mergeId) what blocks the merge',
    not_found: 'the preview, or a Contact it names, is missing or hidden',
  },
});

export const MergeMany = contract({
  name: 'contacts.merge.many',
  input: z.object({ keepId: Id, mergeIds: z.array(Id).min(1).max(100), pick: z.record(z.string(), Id).optional() }),
  output: z.object({ contact: Contact, mergedIds: z.array(Id) }),
  errors: {
    forbidden: 'no delete in Contacts',
    invalid_input: 'fields[].path "mergeIds": keepId among them, or one of them cannot be merged (the message names it and nothing is merged); "pick.<field>": no such field, or a Contact outside the group',
    not_found: 'keepId, or a Contact in mergeIds, is missing or hidden',
  },
});

export const DndSet = contract({
  name: 'contacts.dnd.set',
  input: z.object({ id: Id, channels: z.union([z.literal('all'), z.array(z.enum(['sms', 'email', 'calls', 'whatsapp', 'social']))]), on: z.boolean() }),
  output: z.object({ id: Id, dnd: z.array(z.string()), optOuts: z.array(z.object({ channel: z.string(), reason: z.string() })) }),
  errors: { forbidden: 'no edit in Contacts' },
});

export const ScoreEvent = z.enum(['email-opened', 'email-clicked', 'form-submitted', 'appointment-booked', 'page-visited', 'payment-received', 'message-received']);

export const ScoreRule = z.object({
  id: Id,
  event: ScoreEvent,
  points: z.number().int().min(-1000).max(1000),
  formId: Id.optional(),
  calendarId: Id.optional(),
  templateId: Id.optional(),
  path: z.string().optional(),
  channel: z.enum(['sms', 'email', 'whatsapp', 'facebook', 'instagram', 'telegram', 'tiktok', 'live-chat']).optional(),
  cap: z.object({ points: z.number().int().min(1), days: z.number().int().min(1).nullable() }).nullable(),
});

export const ScoreRulesGet = contract({ name: 'contacts.engagement-score.rules.get', input: z.object({}), output: z.object({ rules: z.array(ScoreRule) }), errors: { forbidden: 'no view in Contacts' } });

export const ScoreRulesSet = contract({
  name: 'contacts.engagement-score.rules.set',
  input: z.object({ rules: z.array(ScoreRule.partial({ id: true, cap: true })).max(50) }),
  output: z.object({ rules: z.array(ScoreRule) }),
  errors: {
    forbidden: 'no manage settings in Contacts',
    invalid_input: 'fields[].path "rules.<n>.id": no such rule, or named twice; "rules.<n>.<option>": an option its event does not take; "rules.<n>.points": 0',
  },
});

export const ScoreModify = contract({
  name: 'contacts.engagement-score.modify',
  input: z.object({ id: Id, action: z.enum(['add', 'subtract', 'set']), points: z.number().int() }),
  output: z.object({ id: Id, engagementScore: z.number().int(), previousScore: z.number().int() }),
  errors: { forbidden: 'no edit in Contacts, or the Role hides the score', not_found: 'the Contact is missing, hidden, in the trash or erased', invalid_input: 'fields[].path "points": negative points to add or subtract' },
});

export const CONTACTS_CONTRACTS = [
  ContactCreate, ContactGet, ContactUpdate, ContactUpsert, ContactDelete, ContactRestore, ContactErase, ErasureGet, ContactExportData,
  LayoutSet, LayoutGet, ContactList, SearchQuery, ImportStart, ImportGet, ExportStart, ExportGet, SettingsUpdate,
  DuplicatesList, DuplicatesDismiss, MergePreview, MergeApply, MergeMany, DndSet, ScoreRulesGet, ScoreRulesSet, ScoreModify,
];

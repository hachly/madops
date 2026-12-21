// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { ActivityEntry, Filter, Id, PrincipalRef, RecordKind, Sort, contract, jsonParam, listParam, z } from './shared.ts';
import { Purpose } from './shared-stage3.ts';

export const OwnerSet = contract({
  name: 'records.owner.set',
  input: z.object({ recordId: Id, ownerId: Id.nullable() }),
  output: z.object({ recordId: Id, ownerId: Id.nullable() }),
  errors: {
    forbidden: 'the caller may not edit the Record',
    invalid_input: 'fields[].path "ownerId": the User cannot work in the Record\'s Sub-account; the message names them',
    not_found: 'the Record is missing or the caller may not see it',
  },
});

const Followers = z.object({ recordId: Id, followerIds: z.array(Id) });
export const FollowersAdd = contract({
  name: 'records.followers.add',
  input: z.object({ recordId: Id, userIds: z.array(Id).min(1) }),
  output: Followers,
  errors: {
    forbidden: 'the caller may not edit the Record',
    invalid_input: 'fields[].path "userIds.<n>": that User cannot work in the Sub-account; the message names them',
  },
});
export const FollowersRemove = contract({ ...FollowersAdd, name: 'records.followers.remove' });

export const SmartList = z.object({
  id: Id,
  name: z.string(),
  kind: RecordKind,
  ownerId: Id,
  filter: Filter.nullable(),
  columns: z.array(z.string()),
  sort: z.array(Sort),
  sharedWith: z.object({ userIds: z.array(Id), subAccount: z.boolean() }),
  deletedAt: z.iso.datetime().nullable(),
});

export const SmartListSave = contract({
  name: 'records.smart-lists.save',
  input: z.object({
    id: Id.optional(),
    name: z.string().trim().min(1),
    kind: RecordKind.default('contact'),
    filter: Filter.nullable().default(null),
    columns: z.array(z.string()).default([]),
    sort: z.array(Sort).default([]),
  }),
  output: SmartList,
  errors: {
    invalid_input: 'fields[].path "name": the caller already has a smart list of that name (the message names it); or a path under "filter", "columns" or "sort": an unknown field, including one the Role hides',
    forbidden: 'changing a smart list the caller did not create, unless an Admin',
  },
});

export const SmartListShare = contract({
  name: 'records.smart-lists.share',
  input: z.object({ id: Id, userIds: z.array(Id).default([]), wholeSubAccount: z.boolean().default(false) }),
  output: SmartList,
  errors: {
    invalid_input: 'fields[].path "userIds.<n>": that User cannot work in the Sub-account; the message names them',
    forbidden: 'sharing a smart list the caller did not create, unless an Admin',
  },
});

export const SmartListDelete = contract({
  name: 'records.smart-lists.delete',
  input: z.object({ id: Id }),
  output: SmartList,
  errors: { forbidden: 'deleting a smart list the caller did not create, unless an Admin', not_found: 'already deleted, or not shared with the caller' },
});

export const SmartListList = contract({
  name: 'records.smart-lists.list',
  input: z.object({ kind: RecordKind.optional() }),
  output: z.object({ smartLists: z.array(SmartList) }),
  errors: {},
});

export const SmartListGet = contract({
  name: 'records.smart-lists.get',
  input: z.object({ id: Id }),
  output: SmartList,
  errors: { not_found: 'missing, deleted, or private to someone else' },
});

export const Tag = z.object({ id: Id, name: z.string(), color: z.string().nullable(), category: z.string().nullable() });

export const TagsAdd = contract({
  name: 'records.tags.add',
  input: z.object({ recordId: Id, tags: z.array(z.string()).min(1) }),
  output: z.object({ recordId: Id, tags: z.array(Tag) }),
  errors: {
    forbidden: 'the caller may not edit the Record',
    invalid_input: 'fields[].path "tags.<n>": a tag needs a name (empty or only spaces); or, as for every write, the call would change nothing',
  },
});
export const TagsRemove = contract({ ...TagsAdd, name: 'records.tags.remove' });

export const TagCreate = contract({
  name: 'tags.create',
  input: z.object({ name: z.string().trim().min(1), color: z.string().optional(), category: z.string().optional() }),
  output: Tag,
  errors: { forbidden: 'no manage settings in the module', invalid_input: 'fields[].path "name": the tag exists; the message names it' },
});

export const TagUpdate = contract({
  name: 'tags.update',
  input: z.object({
    id: Id,
    name: z.string().trim().min(1).optional(),
    color: z.string().nullable().optional(),
    category: z.string().nullable().optional(),
  }),
  output: Tag,
  errors: { forbidden: 'no manage settings in the module', invalid_input: 'fields[].path "name": another tag has that name; the message names it' },
});

export const TagDelete = contract({
  name: 'tags.delete',
  input: z.object({ id: Id }),
  output: z.object({ id: Id, removedFrom: z.number().int() }),
  errors: {
    forbidden: 'no manage settings in the module',
    approval_required: 'a Connected assistant deleting a tag on more than 20 Records; approval.id names the request',
  },
});

export const TagList = contract({
  name: 'tags.list',
  input: z.object({}),
  output: z.object({ tags: z.array(Tag.extend({ usage: z.record(z.string(), z.number().int()) })) }),
  errors: {},
});

export const FieldType = z.enum([
  'text',
  'long-text',
  'number',
  'money',
  'date',
  'checkbox',
  'single-choice',
  'multiple-choice',
  'phone',
  'email',
  'link',
  'file',
  'calculated',
]);

export const Formula = z.object({ op: z.enum(['sum', 'difference', 'days-between']), fieldIds: z.array(Id).min(2) });

export const FieldCondition = z.object({ fieldId: Id, op: z.enum(['is', 'not_empty', 'more_than']), value: z.unknown().optional() });

export const CustomField = z.object({
  id: Id,
  key: z.string(),
  kind: RecordKind,
  name: z.string(),
  type: FieldType,
  folderId: Id,
  required: z.boolean(),
  options: z.array(z.string()),
  formula: Formula.nullable(),
  condition: FieldCondition.nullable(),
});

export const FieldFolder = z.object({ id: Id, kind: RecordKind, name: z.string(), position: z.number().int(), isDefault: z.boolean() });

export const CustomFieldCreate = contract({
  name: 'custom-fields.create',
  input: z.object({
    kind: RecordKind.default('contact'),
    name: z.string().trim().min(1),
    type: FieldType,
    folderId: Id.optional(),
    required: z.boolean().default(false),
    options: z.array(z.string()).optional(),
    formula: Formula.optional(),
    condition: FieldCondition.optional(),
  }),
  output: CustomField,
  errors: {
    forbidden: 'no manage settings in the module',
    invalid_input:
      'fields[].path "options": a choice field without options; "formula": a calculated field whose inputs loop back to it (the message names the fields in the loop)',
  },
});

export const CustomFieldUpdate = contract({
  name: 'custom-fields.update',
  input: z.object({
    id: Id,
    name: z.string().trim().min(1).optional(),
    type: FieldType.optional(),
    folderId: Id.optional(),
    required: z.boolean().optional(),
    options: z.array(z.string()).optional(),
    formula: Formula.optional(),
    condition: FieldCondition.nullable().optional(),
  }),
  output: CustomField,
  errors: {
    forbidden: 'no manage settings in the module',
    invalid_input:
      'fields[].path "type": the field holds values; "formula": a loop of calculated fields (names both); "condition": a circle of conditions (names both fields)',
  },
});

export const CustomFieldUsage = contract({
  name: 'custom-fields.usage',
  input: z.object({ ids: listParam(Id) }),
  output: z.object({
    fields: z.array(z.object({ id: Id, values: z.number().int(), usedBy: z.array(z.object({ kind: z.string(), id: Id, name: z.string() })) })),
  }),
  errors: {},
});

export const CustomFieldDelete = contract({
  name: 'custom-fields.delete',
  input: z.object({ ids: z.array(Id).min(1) }),
  output: z.object({ deleted: z.array(Id) }),
  errors: {
    forbidden: 'no manage settings in the module',
    invalid_input: 'fields[].path "ids.<n>": a calculated field uses this field; the message names it',
    approval_required: 'a Connected assistant deleting a field that holds values on more than 20 Records',
  },
});

export const CustomFieldList = contract({
  name: 'custom-fields.list',
  input: z.object({ kind: RecordKind.default('contact') }),
  output: z.object({ fields: z.array(CustomField), folders: z.array(FieldFolder) }),
  errors: {},
});

export const FolderCreate = contract({
  name: 'custom-field-folders.create',
  input: z.object({ kind: RecordKind.default('contact'), name: z.string().trim().min(1), position: z.number().int().optional() }),
  output: FieldFolder,
  errors: { forbidden: 'no manage settings in the module' },
});
export const FolderUpdate = contract({
  name: 'custom-field-folders.update',
  input: z.object({ id: Id, name: z.string().trim().min(1).optional(), position: z.number().int().optional() }),
  output: FieldFolder,
  errors: { forbidden: 'no manage settings in the module' },
});
export const FolderDelete = contract({
  name: 'custom-field-folders.delete',
  input: z.object({ id: Id }),
  output: z.object({ id: Id, movedFieldIds: z.array(Id) }),
  errors: { forbidden: 'no manage settings in the module', invalid_input: 'fields[].path "id": the default folder cannot be deleted' },
});

export const FILE_SIZE_LIMIT_BYTES = 25 * 1024 * 1024;
export const FILE_LINK_MAX_SECONDS = 15 * 60;

export const RecordFile = z.object({
  id: Id,
  recordId: Id,
  name: z.string(),
  contentType: z.string(),
  size: z.number().int(),
  folderId: Id.nullable(),
  fieldId: Id.nullable(),
  deletedAt: z.iso.datetime().nullable(),
});

export const FileUpload = contract({
  name: 'records.files.upload',
  input: z.object({
    recordId: Id,
    name: z.string().min(1),
    contentType: z.string().min(1),
    contentBase64: z.string(),
    folderId: Id.optional(),
    fieldId: Id.optional(),
  }),
  output: RecordFile,
  errors: { forbidden: 'the caller may not edit the Record', invalid_input: 'fields[].path "contentBase64": above FILE_SIZE_LIMIT_BYTES; the message gives the limit (as "25 MB")' },
});

export const FileLink = contract({
  name: 'records.files.link',
  input: z.object({ fileId: Id }),
  output: z.object({ url: z.url(), expiresAt: z.iso.datetime() }),
  errors: { not_found: 'the file is missing, deleted, or on a Record the caller may not see' },
});

export const FileDelete = contract({
  name: 'records.files.delete',
  input: z.object({ fileId: Id }),
  output: RecordFile,
  errors: { forbidden: 'the caller may not edit the Record' },
});

export const FileFolder = z.object({ id: Id, recordId: Id, name: z.string(), parentId: Id.nullable() });

export const FileList = contract({
  name: 'records.files.list',
  input: z.object({ recordId: Id }),
  output: z.object({ files: z.array(RecordFile), folders: z.array(FileFolder) }),
  errors: {},
});

export const FileFolderCreate = contract({
  name: 'records.files.folders.create',
  input: z.object({ recordId: Id, name: z.string().trim().min(1), parentId: Id.optional() }),
  output: FileFolder,
  errors: { forbidden: 'the caller may not edit the Record', invalid_input: 'fields[].path "name": a folder of that name is already in the same place; the message names it' },
});
export const FileFolderUpdate = contract({
  name: 'records.files.folders.update',
  input: z.object({ id: Id, name: z.string().trim().min(1).optional(), parentId: Id.nullable().optional() }),
  output: FileFolder,
  errors: { forbidden: 'the caller may not edit the Record' },
});
export const FileFolderDelete = contract({
  name: 'records.files.folders.delete',
  input: z.object({ id: Id }),
  output: z.object({ id: Id, movedFileIds: z.array(Id) }),
  errors: { forbidden: 'the caller may not edit the Record' },
});
export const FileMove = contract({
  name: 'records.files.move',
  input: z.object({ fileId: Id, folderId: Id.nullable() }),
  output: RecordFile,
  errors: { forbidden: 'the caller may not edit the Record' },
});

export const Note = z.object({
  id: Id,
  recordIds: z.array(Id),
  body: z.string(),
  attachments: z.array(z.object({ fileId: Id, name: z.string() })),
  mentionIds: z.array(Id),
  unnotified: z.array(z.object({ userId: Id, reason: z.string() })),
  version: z.number().int(),
  createdBy: PrincipalRef,
  deletedAt: z.iso.datetime().nullable(),
});

const Attachment = z.object({ name: z.string().min(1), contentType: z.string().min(1), contentBase64: z.string() });

export const NoteCreate = contract({
  name: 'records.notes.create',
  input: z.object({ recordIds: z.array(Id).min(1), body: z.string().default(''), attachments: z.array(Attachment).default([]), mentionIds: z.array(Id).default([]) }),
  output: Note,
  errors: {
    forbidden: 'the caller may not edit one of the Records',
    invalid_input: 'fields[].path "body": no text and no attachment; "attachments.<n>": above FILE_SIZE_LIMIT_BYTES (the message gives the limit)',
  },
});

export const NoteUpdate = contract({
  name: 'records.notes.update',
  input: z.object({ id: Id, body: z.string(), version: z.number().int() }),
  output: Note,
  errors: {
    forbidden: 'the caller may not edit the Record',
    invalid_input: 'fields[].path "version": a conflict, someone saved a newer version; the message quotes the newer text',
  },
});

export const NoteDelete = contract({ name: 'records.notes.delete', input: z.object({ id: Id }), output: Note, errors: { forbidden: 'the caller may not edit the Record' } });

export const TIMELINE_TYPES = ['message', 'call', 'note', 'task', 'appointment', 'payment', 'document', 'field-change', 'review', 'review-request', 'link-click', 'page-view', 'opportunity', 'tag', 'form'] as const;

export const TimelineList = contract({
  name: 'records.timeline.list',
  input: z.object({ recordId: Id, types: listParam(z.string()).optional(), cursor: z.string().optional(), limit: z.coerce.number().int().optional() }),
  output: z.object({
    entries: z.array(
      z.object({
        id: z.string(),
        type: z.enum(TIMELINE_TYPES),
        at: z.iso.datetime(),
        refId: Id.nullable(),
        field: z.string().nullable(),
        summary: z.string(),
      }),
    ),
    cursor: z.string().nullable(),
  }),
  errors: { invalid_input: 'fields[].path "types.<n>": an unknown entry type; the message lists TIMELINE_TYPES' },
});

export const LinkLabel = z.object({
  id: Id,
  name: z.string(),
  otherName: z.string(),
  fromKind: RecordKind,
  toKind: RecordKind,
  fromMany: z.boolean(),
  toMany: z.boolean(),
  automatic: z.boolean(),
});

export const LinkLabelCreate = contract({
  name: 'records.link-labels.create',
  input: z.object({
    name: z.string().trim().min(1),
    otherName: z.string().trim().min(1).optional(),
    fromKind: RecordKind,
    toKind: RecordKind,
    fromMany: z.boolean().default(true),
    toMany: z.boolean().default(true),
  }),
  output: LinkLabel,
  errors: { forbidden: 'no manage settings in the module', invalid_input: 'fields[].path "name": a label of that name exists' },
});
export const LinkLabelUpdate = contract({
  name: 'records.link-labels.update',
  input: z.object({ id: Id, name: z.string().trim().min(1).optional(), otherName: z.string().trim().min(1).optional(), fromMany: z.boolean().optional(), toMany: z.boolean().optional(), automatic: z.boolean().optional() }),
  output: LinkLabel,
  errors: { forbidden: 'no manage settings in the module' },
});
export const LinkLabelDelete = contract({
  name: 'records.link-labels.delete',
  input: z.object({ id: Id }),
  output: LinkLabel,
  errors: { forbidden: 'no manage settings in the module' },
});
export const LinkLabelList = contract({ name: 'records.link-labels.list', input: z.object({}), output: z.object({ labels: z.array(LinkLabel) }), errors: {} });
export const LinkLabelGet = contract({ name: 'records.link-labels.get', input: z.object({ id: Id }), output: LinkLabel, errors: { not_found: 'missing or in another Sub-account' } });

export const Link = z.object({ id: Id, fromId: Id, toId: Id, labelId: Id });

export const LinkAdd = contract({
  name: 'records.links.add',
  input: z.object({ fromId: Id, toId: Id, labelId: Id }),
  output: Link,
  errors: {
    forbidden: 'the caller may not edit the Record',
    not_found: 'either Record is missing, in another Sub-account, or hidden from the caller',
    invalid_input:
      'fields[].path "labelId": the Records are of the wrong kinds for the label (the message names the label and the kinds it joins), or a one-link side already has a link (the message names the Record)',
  },
});
export const LinkRemove = contract({ name: 'records.links.remove', input: z.object({ id: Id }), output: Link, errors: { forbidden: 'the caller may not edit the Record' } });
export const LinkList = contract({
  name: 'records.links.list',
  input: z.object({ recordId: Id }),
  output: z.object({
    links: z.array(z.object({ id: Id, labelId: Id.nullable(), label: z.string().nullable(), other: z.object({ id: Id, kind: RecordKind, name: z.string() }) })),
  }),
  errors: {},
});

export const ConversationLinkAdd = contract({
  name: 'records.conversation-links.add',
  input: z.object({ conversationId: Id, messageIds: z.array(Id).optional(), recordId: Id }),
  output: z.object({ id: Id, conversationId: Id, messageIds: z.array(Id).nullable(), recordId: Id }),
  errors: { forbidden: 'the caller may not edit the Record', not_found: 'the conversation or Record is missing or hidden' },
});
export const ConversationLinkRemove = contract({ ...ConversationLinkAdd, name: 'records.conversation-links.remove', input: z.object({ id: Id }) });

export const Selection = z.union([z.object({ ids: z.array(Id) }), z.object({ filter: Filter }), z.object({ smartListId: Id })]);

export const BulkAction = z.discriminatedUnion('type', [
  z.object({ type: z.literal('tags.add'), tags: z.array(z.string()).min(1) }),
  z.object({ type: z.literal('tags.remove'), tags: z.array(z.string()).min(1) }),
  z.object({ type: z.literal('update'), field: z.string(), value: z.unknown() }),
  z.object({ type: z.literal('delete') }),
  z.object({ type: z.literal('enrol'), workflowId: Id }),
  z.object({
    type: z.literal('send'),
    channel: z.enum(['sms', 'email']),
    body: z.string(),
    subject: z.string().optional(),
    channelAccountId: Id.optional(),
    from: z.string().optional(),
    fromName: z.string().trim().min(1).max(200).optional(),
    emailTemplateId: Id.optional(),
    emailTemplateVersion: z.number().int().positive().optional(),
    purpose: Purpose.optional(),
  }),
]);

export const BulkPreview = contract({
  name: 'records.bulk.preview',
  input: z.object({ kind: RecordKind.default('contact'), selection: jsonParam(Selection), action: jsonParam(BulkAction) }),
  output: z.object({ count: z.number().int() }),
  errors: { invalid_input: 'fields[].path "selection": nothing is selected (the message says no Records are selected)' },
});

export const BulkJob = z.object({
  id: Id,
  kind: RecordKind,
  action: z.object({ type: z.string() }).loose(),
  status: z.enum(['scheduled', 'queued', 'running', 'waiting', 'finished', 'cancelled']),
  total: z.number().int(),
  done: z.number().int(),
  skipped: z.number().int(),
  failed: z.number().int(),
  notStarted: z.number().int(),
  progress: z.number(),
  createdBy: PrincipalRef,
  startAt: z.iso.datetime().nullable().optional(),
  waitingFor: z.object({ kind: z.enum(['schedule', 'batch', 'wallet', 'cap', 'approval']), detail: z.string() }).nullable().optional(),
  replied: z.number().int().optional(),
  source: z.object({ module: z.string(), id: Id }).nullable().optional(),
});

export const BulkResult = z.object({
  recordId: Id,
  outcome: z.enum(['done', 'skipped', 'failed', 'not-started', 'conflict']),
  reason: z.string().nullable(),
});

export const BulkStart = contract({
  name: 'records.bulk.start',
  input: z.object({
    kind: RecordKind.default('contact'),
    selection: Selection,
    action: BulkAction,
    batch: z.object({ size: z.number().int().min(1), everyMinutes: z.number().int().min(1) }).optional(),
    startAt: z.iso.datetime().optional(),
    source: z.object({ module: z.string().regex(/^[a-z-]+$/), id: Id }).optional(),
  }),
  output: BulkJob,
  errors: {
    forbidden: 'the caller lacks the action\'s right on the kind',
    invalid_input: 'fields[].path "selection": nothing selected; "action.value": a value that fails the field\'s type; "action.field": an unknown field, including one the Role hides; "action.workflowId": the workflow is not published; "action.subject": an email send with no subject; "batch.size": a batch of fewer than 1; "startAt": a time already past',
    approval_required:
      'a Connected assistant removing tags from, clearing a field on, deleting or sending to more than 20 Records, or enrolling Records in a workflow that sends; approval.id names the request, which fixes the selection',
  },
});

export const BulkGet = contract({
  name: 'records.bulk.get',
  input: z.object({ id: Id, results: z.boolean().optional() }),
  output: BulkJob.extend({ results: z.array(BulkResult).optional() }),
  errors: { not_found: 'missing, or another User\'s job and the caller is not an Admin' },
});

export const BulkList = contract({ name: 'records.bulk.list', input: z.object({}), output: z.object({ jobs: z.array(BulkJob) }), errors: {} });

export const BulkCancel = contract({
  name: 'records.bulk.cancel',
  input: z.object({ id: Id }),
  output: BulkJob,
  errors: { not_found: 'as for records.bulk.get', invalid_input: 'fields[].path "id": the job has already finished' },
});

export const AnyRecord = z.object({ kind: RecordKind, id: Id, name: z.string(), fields: z.record(z.string(), z.unknown()) });

export const RecordsSearch = contract({
  name: 'records.search',
  input: z.object({ kind: RecordKind, equals: jsonParam(z.record(z.string(), z.unknown())), limit: z.coerce.number().int().min(1).max(100).optional() }),
  output: z.object({ records: z.array(AnyRecord), count: z.number().int() }),
  errors: { invalid_input: 'fields[].path "equals.<field>": an unknown field, including one the Role hides; "equals": empty' },
});

export const RecordsCreate = contract({
  name: 'records.create',
  input: z.object({ kind: RecordKind, fields: z.record(z.string(), z.unknown()) }),
  output: AnyRecord,
  errors: { forbidden: "no create in the kind's module", invalid_input: "fields[].path \"fields.<field>\": as the kind's own create tool refuses it" },
});

export const RecordsUpdate = contract({
  name: 'records.update',
  input: z.object({ kind: RecordKind, id: Id, fields: z.record(z.string(), z.unknown()) }),
  output: AnyRecord,
  errors: { forbidden: "no edit in the kind's module", invalid_input: "fields[].path \"fields.<field>\": as the kind's own update tool refuses it (unknown, read-only or the wrong type)" },
});

export const RecordsDelete = contract({
  name: 'records.delete',
  input: z.object({ kind: RecordKind, id: Id }),
  output: AnyRecord,
  errors: { forbidden: "no delete in the kind's module", approval_required: 'an internal agent deleting many Records across calls' },
});

export const ActivityList = contract({
  name: 'activity-log.list',
  input: z.object({ recordId: Id.optional(), cursor: z.string().optional(), limit: z.coerce.number().int().optional() }),
  output: z.object({ entries: z.array(ActivityEntry), cursor: z.string().nullable() }),
  errors: {},
});

export const ActivityUndo = contract({
  name: 'activity-log.undo',
  input: z.object({ entryId: Id }),
  output: z.object({
    entryId: Id,
    undoOf: Id,
    conflicts: z.array(z.object({ recordId: Id, reason: z.string() })),
  }),
  errors: {
    invalid_input:
      'fields[].path "entryId": the entry cannot be undone (a send, an export or an erasure; the message says which cannot be undone), or every Record it changed was edited since (a conflict; the message quotes the newer value)',
    forbidden: 'the caller may not make the change the undo makes',
  },
});

export const Approval = z.object({ id: Id, status: z.enum(['waiting', 'approved', 'rejected', 'used', 'expired']), tool: z.string(), count: z.number().int().nullable() });
export const ApprovalGet = contract({ name: 'approvals.get', input: z.object({ id: Id }), output: Approval, errors: {} });
export const ApprovalDecide = contract({
  name: 'approvals.decide',
  input: z.object({ id: Id, decision: z.enum(['approve', 'reject']) }),
  output: Approval,
  errors: { forbidden: 'the principal that asked, or any agent, deciding' },
});

export const NotificationList = contract({
  name: 'notifications.list',
  input: z.object({}),
  output: z.object({ notifications: z.array(z.object({ id: Id, ids: z.array(Id), count: z.number().int(), kind: z.string(), recordId: Id.nullable(), at: z.iso.datetime() })) }),
  errors: {},
});

export const TaskCreate = contract({
  name: 'tasks.create',
  input: z.object({ title: z.string().min(1), recordIds: z.array(Id).default([]), assigneeIds: z.array(Id).default([]), dueAt: z.iso.datetime().optional() }),
  output: z.object({ id: Id, title: z.string(), recordIds: z.array(Id), assigneeIds: z.array(Id), dueAt: z.iso.datetime().nullable() }),
  errors: { forbidden: 'no create in Tasks', invalid_input: 'fields[].path "assigneeIds.<n>": that User cannot work in the Sub-account; the message names them' },
});

export const TaskList = contract({
  name: 'tasks.list',
  input: z.object({ assigneeId: Id.optional() }),
  output: z.object({ tasks: z.array(TaskCreate.output) }),
  errors: {},
});

export const WorkflowEnrol = contract({
  name: 'workflows.enrol',
  input: z.object({ workflowId: Id, recordIds: z.array(Id).min(1) }),
  output: z.object({ enrolled: z.array(Id), skipped: z.array(z.object({ recordId: Id, reason: z.string() })) }),
  errors: { invalid_input: 'fields[].path "workflowId": not published' },
});

export const RECORDS_CONTRACTS = [
  OwnerSet, FollowersAdd, FollowersRemove, SmartListSave, SmartListShare, SmartListDelete, SmartListList, SmartListGet,
  TagsAdd, TagsRemove, TagCreate, TagUpdate, TagDelete, TagList, CustomFieldCreate, CustomFieldUpdate, CustomFieldUsage,
  CustomFieldDelete, CustomFieldList, FolderCreate, FolderUpdate, FolderDelete, FileUpload, FileLink, FileDelete, FileList,
  FileFolderCreate, FileFolderUpdate, FileFolderDelete, FileMove, NoteCreate, NoteUpdate, NoteDelete, TimelineList,
  LinkLabelCreate, LinkLabelUpdate, LinkLabelDelete, LinkLabelList, LinkLabelGet, LinkAdd, LinkRemove, LinkList,
  ConversationLinkAdd, ConversationLinkRemove, BulkPreview, BulkStart, BulkGet, BulkList, BulkCancel, ActivityList,
  ActivityUndo, ApprovalGet, ApprovalDecide, NotificationList, TaskCreate, TaskList, WorkflowEnrol,
  RecordsSearch, RecordsCreate, RecordsUpdate, RecordsDelete,
];


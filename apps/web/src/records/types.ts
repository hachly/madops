// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import type { ComponentType } from 'react';
import type { MessageKey } from '../i18n/translator.ts';

export type Operator = 'is' | 'is_not' | 'contains' | 'starts_with' | 'empty' | 'not_empty' | 'more_than' | 'less_than' | 'between' | 'before' | 'after' | 'in_last_days';

export interface Condition {
  field: string;
  op: Operator;
  value?: unknown;
}
export type Filter = Condition | { all: Filter[] } | { any: Filter[] };

export interface Sort {
  field: string;
  direction: 'asc' | 'desc';
}

export interface TagRef {
  id: string;
  name: string;
  color: string | null;
  category: string | null;
}

export interface RecordRow {
  id: string;
  version: number;
  ownerId: string | null;
  followerIds: string[];
  tags: TagRef[];
  fields: Record<string, unknown>;
  createdAt: string;
  deletedAt: string | null;
  [standard: string]: unknown;
}

export type FieldType =
  | 'text'
  | 'long-text'
  | 'number'
  | 'money'
  | 'date'
  | 'checkbox'
  | 'single-choice'
  | 'multiple-choice'
  | 'phone'
  | 'email'
  | 'link'
  | 'file'
  | 'calculated'
  | 'datetime'
  | 'users'
  | 'rich-text';

export type OptionImages = Record<string, { fileId: string; url: string }>;

export interface CustomField {
  id: string;
  key: string;
  kind: string;
  name: string;
  type: FieldType;
  folderId: string;
  required: boolean;
  options: string[];
  optionImages?: OptionImages;
  formula: { op: string; fieldIds: string[] } | null;
  condition: { fieldId: string; op: 'is' | 'not_empty' | 'more_than'; value?: unknown } | null;
}

export interface FieldFolder {
  id: string;
  kind: string;
  name: string;
  position: number;
  isDefault: boolean;
}

export interface ActivityEntry {
  id: string;
  at: string;
  action: string;
  actionClass: 'reversible' | 'compensatable' | 'irreversible';
  principal: { kind: string; id: string };
  undoOf: string | null;
  lines: { recordKind: string; recordId: string }[];
}

export interface RecordFile {
  id: string;
  recordId: string;
  name: string;
  contentType: string;
  size: number;
  folderId: string | null;
  fieldId: string | null;
  deletedAt: string | null;
}

export interface FileFolder {
  id: string;
  recordId: string;
  name: string;
  parentId: string | null;
}

export interface RecordLink {
  id: string;
  labelId: string | null;
  label: string | null;
  other: { id: string; kind: string; name: string };
}

export interface BulkJob {
  id: string;
  kind: string;
  status: 'queued' | 'running' | 'waiting' | 'finished' | 'cancelled';
  total: number;
  done: number;
  skipped: number;
  failed: number;
  notStarted: number;
  progress: number;
}

export type BulkAction =
  | { type: 'tags.add'; tags: string[] }
  | { type: 'tags.remove'; tags: string[] }
  | { type: 'update'; field: string; value: unknown }
  | { type: 'delete' }
  | { type: 'send'; channel: 'sms' | 'email'; body: string; subject?: string }
  | { type: 'enrol'; workflowId: string }
  | { type: 'review-request' };

export type Selection = { ids: string[] } | { filter: Filter };
export type SelectionWithExclusions = { matching: Filter; excluded: string[] };
export type ListSelection = Selection | SelectionWithExclusions;

export type StandardFieldType =
  | 'text'
  | 'long-text'
  | 'email'
  | 'phone'
  | 'date'
  | 'datetime'
  | 'money'
  | 'number'
  | 'boolean'
  | 'choice'
  | 'owner'
  | 'assignees'
  | 'followers'
  | 'tags'
  | 'created';

export type ChoiceLabel = MessageKey | { text: string };

export interface StandardField {
  key: string;
  label: MessageKey;
  type: StandardFieldType;
  options?: { value: string; label: ChoiceLabel }[];
  editable: boolean;
  defaultColumn: boolean;
  sortable: boolean;
  filter?: false;
  column?: false;
  bulk?: true;
  asked?: true;
}

export type RecordModule = 'contacts' | 'companies' | 'opportunities' | 'tasks' | 'objects';
export type RecordRoute =
  | '/s/$subAccountId/contacts/$recordId'
  | '/s/$subAccountId/companies/$recordId'
  | '/s/$subAccountId/opportunities/$recordId'
  | '/s/$subAccountId/tasks/$recordId'
  | '/s/$subAccountId/tasks/projects/$recordId'
  | '/s/$subAccountId/objects/$recordId';

export interface RecordKindConfig {
  kind: string;
  module: RecordModule;
  route: RecordRoute;
  words: { one: MessageKey; many: MessageKey; empty: MessageKey; details: MessageKey };
  tools: {
    list: string;
    get: string;
    update: string;
    delete: string;
    layout?: { get: string; set: string };
    create?: string;
    export?: { start: string; get: string; linked?: string };
    duplicates?: { list: string; dismiss: string; preview: string; apply: string; many?: string };
  };
  scope?: Record<string, string>;
  defaultColumns?: string[];
  names?: { one: string; many: string };
  rowsKey: string;
  standardFields: StandardField[];
  searchFields: string[];
  identifiedBy?: string[];
  name: (row: RecordRow) => string;
  headerFields: string[];
  hasOwner?: false;
  timelineTold?: readonly string[];
  sharedTools?: string;
  relatedShownElsewhere?: readonly string[];
  bulkExtra?: ComponentType<{ field: string; value: unknown; onChange: (sent: unknown) => void }>;
}

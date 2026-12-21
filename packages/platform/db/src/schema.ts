// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { sql } from 'drizzle-orm';
import { bigint, boolean, date, integer, numeric, pgTable, primaryKey, smallint, text, timestamp, uuid } from 'drizzle-orm/pg-core';

const createdAt = () => timestamp('created_at', { withTimezone: true }).notNull().defaultNow();

export const accounts = pgTable('accounts', {
  id: uuid('id').primaryKey(),
  name: text('name').notNull(),
  kind: text('kind', { enum: ['agency', 'single-business'] }).notNull(),
  operatingBusinessId: uuid('operating_business_id'),
  currency: text('currency'),
  operatorTrialDays: integer('operator_trial_days'),
  createdAt: createdAt(),
  closedAt: timestamp('closed_at', { withTimezone: true }),
  purgedAt: timestamp('purged_at', { withTimezone: true }),
  suspendedAt: timestamp('suspended_at', { withTimezone: true }),
  suspendedFor: text('suspended_for', { enum: ['unpaid', 'ended'] }),
});

export const brands = pgTable(
  'brands',
  {
    accountId: uuid('account_id').notNull(),
    id: uuid('id').notNull(),
    name: text('name').notNull(),
    isDefault: boolean('is_default').notNull().default(false),
    createdAt: createdAt(),
  },
  (t) => [primaryKey({ columns: [t.accountId, t.id] })],
);

export const subAccounts = pgTable(
  'sub_accounts',
  {
    id: uuid('id').notNull(),
    accountId: uuid('account_id').notNull(),
    brandId: uuid('brand_id').notNull(),
    name: text('name').notNull(),
    createdAt: createdAt(),
    pausedAt: timestamp('paused_at', { withTimezone: true }),
    deletedAt: timestamp('deleted_at', { withTimezone: true }),
    purgedAt: timestamp('purged_at', { withTimezone: true }),
  },
  (t) => [primaryKey({ columns: [t.id, t.accountId] })],
);

export const users = pgTable(
  'users',
  {
    accountId: uuid('account_id').notNull(),
    id: uuid('id').notNull(),
    email: text('email').notNull(),
    name: text('name').notNull(),
    reach: text('reach', { enum: ['all', 'chosen', 'none'] }).notNull().default('none'),
    permissionVersion: bigint('permission_version', { mode: 'number' }).notNull().default(1),
    deactivatedAt: timestamp('deactivated_at', { withTimezone: true }),
    createdAt: createdAt(),
    sessionsEndedAt: timestamp('sessions_ended_at', { withTimezone: true }),
    signedInAt: timestamp('signed_in_at', { withTimezone: true }),
    movedAwayAt: timestamp('moved_away_at', { withTimezone: true }),
    firstName: text('first_name').notNull().default(''),
    lastName: text('last_name').notNull().default(''),
    nameVersion: bigint('name_version', { mode: 'number' }).notNull().default(1),
  },
  (t) => [primaryKey({ columns: [t.accountId, t.id] })],
);

export const userReach = pgTable(
  'user_reach',
  {
    subAccountId: uuid('sub_account_id').notNull(),
    accountId: uuid('account_id').notNull(),
    userId: uuid('user_id').notNull(),
    createdAt: createdAt(),
  },
  (t) => [primaryKey({ columns: [t.subAccountId, t.accountId, t.userId] })],
);

export const records = pgTable(
  'records',
  {
    subAccountId: uuid('sub_account_id').notNull(),
    accountId: uuid('account_id').notNull(),
    kind: text('kind').notNull(),
    id: uuid('id').notNull(),
    createdAt: createdAt(),
    deletedAt: timestamp('deleted_at', { withTimezone: true }),
    version: bigint('version', { mode: 'number' }).notNull().default(1),
  },
  (t) => [primaryKey({ columns: [t.subAccountId, t.accountId, t.id] })],
);

export const CUSTOM_FIELD_INDEX_TYPES = ['text', 'number', 'date', 'boolean'] as const;

export const customFields = pgTable(
  'custom_fields',
  {
    subAccountId: uuid('sub_account_id').notNull(),
    accountId: uuid('account_id').notNull(),
    id: uuid('id').notNull(),
    kind: text('kind').notNull(),
    indexType: text('index_type', { enum: CUSTOM_FIELD_INDEX_TYPES }).notNull(),
    createdAt: createdAt(),
  },
  (t) => [primaryKey({ columns: [t.subAccountId, t.accountId, t.id] })],
);

export const customFieldIndex = pgTable(
  'custom_field_index',
  {
    subAccountId: uuid('sub_account_id').notNull(),
    accountId: uuid('account_id').notNull(),
    fieldId: uuid('field_id').notNull(),
    recordId: uuid('record_id').notNull(),
    position: smallint('position').notNull().default(0),
    kind: text('kind').notNull(),
    indexType: text('index_type', { enum: CUSTOM_FIELD_INDEX_TYPES }).notNull(),
    valueText: text('value_text'),
    valueNumber: numeric('value_number'),
    valueDate: date('value_date'),
    valueBoolean: boolean('value_boolean'),
    valueFolded: text('value_folded').generatedAlwaysAs(sql`lower(value_text)`),
  },
  (t) => [primaryKey({ columns: [t.subAccountId, t.accountId, t.fieldId, t.recordId, t.position] })],
);

export const recordCounts = pgTable(
  'record_counts',
  {
    subAccountId: uuid('sub_account_id').notNull(),
    accountId: uuid('account_id').notNull(),
    kind: text('kind').notNull(),
    id: uuid('id').notNull().defaultRandom(),
    live: bigint('live', { mode: 'number' }).notNull(),
  },
  (t) => [primaryKey({ columns: [t.subAccountId, t.accountId, t.kind, t.id] })],
);

export const schema = {
  accounts,
  brands,
  subAccounts,
  users,
  userReach,
  records,
  customFields,
  customFieldIndex,
  recordCounts,
};

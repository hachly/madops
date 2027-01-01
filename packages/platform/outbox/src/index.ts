// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

export { ActionError, WORK_REFERENCE, appendAction, transactionTenant, type AppendOptions } from './actions.ts';
export { applyOnce, OUTBOX_RETENTION_MS, pruneOutbox, pruneReceipts, RECEIPT_RETENTION_MS, RETENTION_KEYS, recordReceipt } from './receipts.ts';
export { SnapshotRelay, type PollResult, type Publish, type RelayOptions } from './relay.ts';
export type { Principal, TenantContext } from './shared-shapes.ts';
export { inTransaction, OutcomeUnknownError } from './transaction.ts';
export type {
  ActionClass,
  ActionInput,
  BusinessEvent,
  BusinessEventInput,
  ChangeLine,
  ChangeNotice,
  Json,
  JsonObject,
  NeededRight,
  OutboxEvent,
  RecordedAction,
} from './types.ts';
export { UNDO_ACTION, undoAction, unchangedSince, type RecordRef, type UndoResult, type UndoTarget, type VersionConflict } from './undo.ts';
export { uuidv7 } from './uuidv7.ts';


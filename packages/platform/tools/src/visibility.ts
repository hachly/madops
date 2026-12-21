// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

export interface RecordVisibility {
  viewerId: string | null;
  onlyAssigned: boolean;
  hiddenFields: readonly string[];
  modulesOff?: readonly string[];
  recordIds?: readonly string[];
  subAccounts?: readonly string[];
}

export interface RecordAssignment {
  id?: string;
  ownerIds: readonly string[];
  followerIds: readonly string[];
}

export const SEES_EVERYTHING: RecordVisibility = Object.freeze({ viewerId: null, onlyAssigned: false, hiddenFields: Object.freeze([]) });

export const SEES_NOTHING: RecordVisibility = Object.freeze({ viewerId: null, onlyAssigned: true, hiddenFields: Object.freeze([]) });

export function isRecordVisible(visibility: RecordVisibility, record: RecordAssignment): boolean {
  if (record.id !== undefined && visibility.recordIds?.includes(record.id) === true) return true;
  if (!visibility.onlyAssigned) return true;
  const viewer = visibility.viewerId;
  if (viewer === null) return false;
  return record.ownerIds.includes(viewer) || record.followerIds.includes(viewer);
}

// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

export interface Branch {
  id: string;
  name?: string;
  next?: string | null;
  condition?: unknown;
  percent?: number;
  values?: string[];
  [key: string]: unknown;
}

export interface Step {
  id: string;
  kind: string;
  name?: string;
  disabled?: boolean;
  next?: string | null;
  branches?: Branch[];
  [key: string]: unknown;
}

export interface Trigger {
  id: string;
  kind: string;
  options: Record<string, unknown>;
  filter: unknown;
  start: string | null;
  name?: string;
}

export interface WorkflowSettings {
  reentry?: boolean;
  endOnReply?: boolean;
  endOnBooking?: boolean;
  endOnPayment?: boolean;
  endOnTeam?: boolean;
  timeZone?: string;
  [key: string]: unknown;
}

export interface Definition {
  format: number;
  triggers: Trigger[];
  steps: Step[];
  settings: WorkflowSettings;
}

export const STATUS_TONE = { draft: 'neutral', published: 'success', paused: 'warning', unpublished: 'neutral' } as const;

export type WorkflowStatus = 'draft' | 'published' | 'paused' | 'unpublished';

export interface VersionSummary {
  number: number;
  publishedAt: string;
  publishedBy: { kind: string; id: string };
  onBehalfOf: string | null;
  kind: 'publish' | 'rollback' | 'ab-test-end' | 'shared-push' | 'undo';
  copiedFrom: number | null;
}

export interface Workflow {
  id: string;
  name: string;
  type: string;
  folderId: string | null;
  folderPath: string[];
  status: WorkflowStatus;
  liveVersion: number | null;
  hasDraftChanges: boolean;
  publishedType?: string | null;
  revision: number;
  draft: Definition;
  lastPublished: VersionSummary | null;
  counts: { active: number; finished: number };
  createdAt: string;
  deletedAt: string | null;
  notes: WorkflowNotes;
  failureNotify?: boolean;
}

export const STICKY_COLOURS = ['yellow', 'blue', 'green', 'orange', 'teal', 'pink'] as const;
export type StickyColour = (typeof STICKY_COLOURS)[number];

export interface StickyNote {
  id: string;
  text: string;
  nearStepId: string | null;
  color?: StickyColour;
}

export interface WorkflowNotes {
  workflow: string | null;
  steps: Record<string, string>;
  sticky: StickyNote[];
}

export interface TriggerKind {
  kind: string;
  module: string;
  description: string;
  facts: { name: string; type: string; note?: string; of?: string }[];
  options: { name: string; type: string; required: boolean }[];
  noRecord: boolean;
}

export type Outcome = 'started' | 'done' | 'skipped' | 'waiting' | 'branched' | 'stopped' | 'failed' | 'switched-off' | 'ended' | 'paused' | 'resumed' | 'appointment' | 'date' | 'new-version';

export interface LogEntry {
  stepId: string | null;
  at: string;
  outcome: Outcome;
  branch: string | null;
  reason: string | null;
  input: unknown;
  output: unknown;
  messageId: string | null;
  printed?: string[];
  version?: number;
}

export interface Inside {
  moved: number;
  stepGone: number;
  midStep: number;
}

export interface TestStepResult {
  stepId: string;
  outcome: Outcome | 'not-run';
  branch: string | null;
  reason: string | null;
  reads: unknown;
  changes: { tool: string; input: unknown }[];
  sends: { channel: string; to: string; body: string }[];
  output: unknown;
}

export interface TestRun {
  id: string;
  workflowId: string;
  recordId: string;
  real: boolean;
  status: 'running' | 'finished' | 'waiting';
  steps: TestStepResult[];
}

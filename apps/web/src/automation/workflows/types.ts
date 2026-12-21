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
  timeZone?: string;
  continueOnCancel?: boolean;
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

export interface WorkflowSummary {
  id: string;
  name: string;
  type: string;
  status: WorkflowStatus;
  folderId: string | null;
  folderPath: string[];
  liveVersion: number | null;
  lastPublished: VersionSummary | null;
  counts: { active: number; finished: number };
  deletedAt: string | null;
  triggers: { id: string; kind: string }[];
}

export interface Folder {
  id: string;
  name: string;
  parentId: string | null;
  path: string[];
}

export interface Problem {
  stepId: string | null;
  triggerId: string | null;
  path: string;
  message: string;
}

export interface TriggerKind {
  kind: string;
  module: string;
  description: string;
  facts: { name: string; type: string }[];
  options: { name: string; type: string; required: boolean }[];
  noRecord: boolean;
}

export type Outcome = 'started' | 'done' | 'skipped' | 'waiting' | 'branched' | 'stopped' | 'failed' | 'switched-off' | 'ended' | 'paused' | 'resumed';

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
}

export interface Enrollment {
  id: string;
  workflowId: string;
  workflowName: string;
  version: number;
  record: { kind: string; id: string };
  status: 'active' | 'finished' | 'ended';
  currentStepId: string | null;
  waitingOn: { kind: string; until: string | null; reason: string; requestId: string | null } | null;
  startedBy: { kind: string };
  startedAt: string;
  endedAt: string | null;
  endReason: string | null;
  test: boolean;
}

export interface EnrollmentDetail extends Enrollment {
  log: LogEntry[];
}

export interface TestStepResult {
  stepId: string;
  outcome: Outcome;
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

export interface ItemResult {
  id: string;
  ok: boolean;
  error: { code: string; message: string } | null;
}

// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import type { } from '@mados/shared';
import type { Money } from '../money/common.tsx';
import type { Hearing } from './agents/catalogue.ts';
import type { Level, ListedModel, TextLevel } from './models.ts';

export type AgentStatus = 'draft' | 'live' | 'unpublished';
export type FlowStepKind = 'ask' | 'say' | 'branch' | 'book' | 'handoff' | 'end';

export interface FlowStep {
  id: string;
  kind: FlowStepKind;
  text?: string;
  saveTo?: string;
  next?: string | null;
  branches?: { when: string; next: string }[];
}

export interface Goal {
  kind: 'booking' | 'email' | 'phone' | 'field';
  field?: string;
  then: 'end' | 'continue';
  workflowId?: string | null;
}

export interface TextAction {
  key: string;
  name: string;
  message: string;
}

export interface OpenWindow {
  opens: string;
  closes: string;
}

export type Weekday = 'mon' | 'tue' | 'wed' | 'thu' | 'fri' | 'sat' | 'sun';

export interface WorkingHours {
  timeZone: string;
  weekly: { day: Weekday; windows: OpenWindow[] }[];
  exceptions: { date: string; windows: OpenWindow[] }[];
}

export interface FollowUps {
  after: { amount: number; unit: 'minutes' | 'hours' | 'days' }[];
  max: number;
  purpose: string;
}

export const USUAL_SILENCE = { seconds: 12, prompt: 'Are you still there?' };

export interface VoiceSettings {
  on: boolean;
  voiceId: string;
  languages: string[];
  otherLanguages?: string[];
  interruptions: 'allow' | 'finish-sentence';
  silence: { seconds: number; prompt: string } | null;
  silenceOff?: boolean;
  recording: boolean;
  transcripts: boolean;
  aiNotice: string | null;
  recordingNotice: string | null;
  maxMinutes: number | null;
  engine?: string;
  flow?: 'booking';
  hearing?: Hearing;
  brain?: string;
  thinking?: Level | null;
  elevenVoiceId?: string;
  talker?: string;
  talkerVoiceId?: string;
  testDirection?: 'inbound' | 'outbound';
  callOpening?: string;
  voicemail?: string | null;
  callsAnyTime?: boolean;
}

export interface AfterCall {
  fields: { key: string; hint: string | null }[];
  workflowId: string | null;
}

export interface AgentNeed {
  kind: 'calendar' | 'workflow' | 'knowledge-base' | 'user';
  name: string;
  detail: string;
}

export interface LiveAgent {
  id: string;
  name: string;
  status: AgentStatus;
  liveVersion: number | null;
  latestVersion: number | null;
  draftChanged: boolean;
  greeting: string | null;
  instructions: { prompt: string | null; flow: { start: string; steps: FlowStep[]; off?: boolean } | null; goals: Goal[] };
  model: string;
  thinking?: TextLevel | null;
  ownKeyId: string | null;
  knowledgeBaseIds: string[];
  tools: string[];
  calendarIds: string[];
  workflowIds: string[];
  textActions: TextAction[];
  settableFields: string[];
  settableTags: string[];
  afterCall?: AfterCall | null;
  transfer?: { userId: string } | { number: string } | null;
  visibleFields: string[];
  choices: { name: string; options: string[] }[];
  handoff: { on?: boolean; userId: string | null; agentIds: string[]; ticket?: { assigneeId: string | null } | null };
  workingHours: WorkingHours | null;
  outsideHours: 'reply' | 'silent';
  backAfterMinutes?: number;
  mode: 'auto' | 'suggest';
  followUps: FollowUps | null;
  voice: VoiceSettings | null;
  channelAccountIds: string[];
  needs: AgentNeed[];
  sharedItemId: string | null;
  createdAt: string;
  deletedAt: string | null;
}

export interface ToolCallShown {
  tool: string;
  input: unknown;
  outcome: 'done' | 'refused' | 'would-run';
  result: unknown;
  error: { code: string; message: string } | null;
}

export interface KnowledgeUsed {
  knowledgeBaseId: string;
  sourceId: string;
  title: string;
  text: string;
}

export interface LogEntry {
  id: string;
  agentId: string;
  kind: 'conversation' | 'call';
  test: boolean;
  contactId: string | null;
  conversationId: string | null;
  callId: string | null;
  version: number | null;
  language: string | null;
  startedAt: string;
  endedAt: string | null;
  transcript: { at: string; from: 'contact' | 'agent' | 'user'; text: string }[];
  recording: { fileId: string | null; seconds: number } | null;
  heard?: { from: 'contact' | 'agent'; text: string }[];
  summary: string | null;
  toolCalls: ToolCallShown[];
  knowledge: KnowledgeUsed[];
  goals: { kind: string; at: string }[];
  handoffs: { to: string; at: string }[];
  cost: Money;
  timeline?: TimelineLine[];
  ran?: Partial<Pick<VoiceSettings, 'engine' | 'hearing' | 'brain' | 'thinking' | 'voiceId' | 'elevenVoiceId' | 'talker' | 'talkerVoiceId'>> & { pricePerMinute: Money | null };
}

export interface TimelineLine {
  at: string;
  kind: 'turn' | 'tool' | 'error' | 'warning';
  latencyMs?: number;
  tool?: string;
  ms?: number;
  outcome?: string | null;
  error?: string;
  warning?: string;
  link?: string;
}

export interface KnowledgeGap {
  question: string;
  askedAt: string;
  count: number;
  addTo: { knowledgeBaseId: string; name: string }[];
}

export type SourceKind = 'document' | 'text' | 'qa' | 'site' | 'table' | 'products' | 'records';
export type Refresh = 'daily' | 'weekly' | 'monthly' | 'never';

export interface KnowledgeSource {
  id: string;
  kind: SourceKind;
  name: string;
  question: string | null;
  answer: string | null;
  fileName: string | null;
  contentType: string | null;
  site: { url: string; pageLimit: number; refresh: Refresh; lastCrawledAt: string | null; lastError: string | null; pages: number } | null;
  status: 'processing' | 'ready' | 'failed';
  statusDetail: string | null;
  tableId: string | null;
  updatedAt: string;
}

export interface KnowledgeBase {
  id: string;
  name: string;
  sources: KnowledgeSource[];
  usedBy: { id: string; name: string; status: string }[];
  createdAt: string;
  deletedAt: string | null;
}

export interface SitePage {
  id: string;
  sourceId: string;
  url: string;
  title: string;
  text: string;
  excluded: boolean;
  edited: boolean;
  fetchedAt: string;
}

export type SendLimit = 'inherit' | 'on' | 'off';
export type GrantStatus = 'active' | 'expired' | 'revoked' | 'ended';

export interface Schedule {
  rule: string;
  timeZone: string;
  startsOn: string;
  startsAt?: string;
}

export type Trigger = { kind: 'tag-added'; tag: string } | { kind: 'webhook' };

export interface RoutineGrant {
  id: string;
  tools: string[];
  spendingCap: Money | null;
  spent: Money;
  expiresAt: string | null;
  sendLimit: SendLimit;
  approvals: 'at-once' | 'ask';
  status: GrantStatus;
}

export interface RoutineRun {
  id: string;
  routineId: string;
  startedAt: string;
  endedAt: string | null;
  status: 'running' | 'done' | 'refused' | 'stopped' | 'failed' | 'waiting';
  cause: { kind: 'schedule' | 'manual' | 'event' | 'webhook'; detail: string; recordId: string | null; input: unknown };
  reason: string | null;
  summary: string;
  toolCalls: { tool: string; ok: boolean; reason?: string | null; cost: Money | null; approvalId: string | null }[];
  cost: Money | null;
}

export interface Routine {
  id: string;
  name: string;
  task: string;
  schedule: Schedule | null;
  triggers: Trigger[];
  webhook: { id: string; url: string; secret: string } | null;
  grant: RoutineGrant;
  sponsorId: string;
  status: 'active' | 'paused';
  pausedReason: string | null;
  nextRunAt: string | null;
  spent: Money | null;
  runs?: RoutineRun[];
}

export interface OwnKey {
  provider: string;
  last4: string;
  connectedBy: string;
  connectedAt: string;
  wordingVersion: string;
  status: 'working' | 'failing';
  models: ListedModel[];
  textModel: string;
  recommendedModel: string;
  thinking: TextLevel | null;
}

export interface Project {
  id: string;
  name: string;
  instructions: string;
  fileIds: string[];
  ownerId: string;
  sharedWith: string[];
  subAccountId: string;
}

export interface MemoryItem {
  id: string;
  text: string;
  recordIds: string[];
  routineId: string | null;
  createdAt: string;
}

export interface Skill {
  id: string;
  name: string;
  instructions: string;
  fileIds: string[];
  scope: 'mine' | 'sub-account' | 'account';
  ownerId: string | null;
}

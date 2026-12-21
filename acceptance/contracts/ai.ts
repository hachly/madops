// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { MediaFile } from './media.ts';
import { BusinessHours, CostEstimate, Instant, LocalDate, Locale, Money, PageInput, PhoneNumber, Purpose, Recurrence, page } from './shared-stage3.ts';
import { Id, PrincipalRef, contract, jsonParam, z } from './shared.ts';

export const LIVE_AGENT_TOOLS = [
  'conversations.send',
  'knowledge-bases.search',
  'calendars.slots.list',
  'calendars.bookings.create',
  'calendars.bookings.list',
  'calendars.bookings.cancel',
  'live-ai-agents.handoff',
  'live-ai-agents.verify.send-code',
  'live-ai-agents.verify.check-code',
  'payments.payment-link.send',
  'contacts.update',
  'records.tags.add',
  'records.tags.remove',
  'workflows.enrol',
] as const;

export const FlowStep = z.object({
  id: z.string().min(1),
  kind: z.enum(['ask', 'say', 'branch', 'book', 'handoff', 'end']),
  text: z.string().optional(),
  saveTo: z.string().optional(),
  next: z.string().nullable().optional(),
  branches: z.array(z.object({ when: z.string(), next: z.string() })).optional(),
});

export const Flow = z.object({ start: z.string(), steps: z.array(FlowStep) });

export const Goal = z.object({
  kind: z.enum(['booking', 'email', 'phone', 'field']),
  field: z.string().optional(),
  then: z.enum(['end', 'continue']).default('end'),
  workflowId: Id.nullable().optional(),
});

export const Instructions = z.object({
  prompt: z.string().nullable(),
  flow: Flow.nullable(),
  goals: z.array(Goal),
});

export const HttpAction = z.object({
  key: z.string().regex(/^[a-z0-9-]+$/),
  name: z.string().min(1),
  method: z.enum(['GET', 'POST']),
  url: z.string(),
  params: z.array(z.object({ name: z.string().min(1), description: z.string().optional() })),
});

export const FollowUps = z.object({
  after: z.array(z.object({ amount: z.number().int().positive(), unit: z.enum(['minutes', 'hours', 'days']) })).min(1),
  max: z.number().int().min(1),
  purpose: Purpose,
});

export const Handoff = z.object({
  userId: Id.nullable(),
  agentIds: z.array(Id),
  ticket: z.object({ assigneeId: Id.nullable() }).nullable().optional(),
});

export const VoiceSettings = z.object({
  on: z.boolean(),
  voiceId: z.string(),
  languages: z.array(Locale),
  interruptions: z.enum(['allow', 'finish-sentence']),
  silence: z.object({ seconds: z.number().int().positive(), prompt: z.string().min(1) }).nullable(),
  recording: z.boolean(),
  transcripts: z.boolean(),
  aiNotice: z.string().nullable(),
  recordingNotice: z.string().nullable(),
  maxMinutes: z.number().int().positive(),
});

export const AgentNeed = z.object({
  kind: z.enum(['calendar', 'workflow', 'knowledge-base', 'user']),
  name: z.string(),
  detail: z.string(),
});

export const LiveAgent = z.object({
  id: Id,
  name: z.string(),
  status: z.enum(['draft', 'live', 'unpublished']),
  liveVersion: z.number().int().nullable(),
  latestVersion: z.number().int().nullable(),
  draftChanged: z.boolean(),
  greeting: z.string().nullable(),
  instructions: Instructions,
  model: z.string(),
  ownKeyId: Id.nullable(),
  knowledgeBaseIds: z.array(Id),
  tools: z.array(z.string()),
  calendarIds: z.array(Id),
  workflowIds: z.array(Id),
  httpActions: z.array(HttpAction),
  settableFields: z.array(z.string()),
  settableTags: z.array(z.string()),
  visibleFields: z.array(z.string()),
  choices: z.array(z.object({ name: z.string(), options: z.array(z.string()) })),
  handoff: Handoff,
  workingHours: BusinessHours.nullable(),
  outsideHours: z.enum(['reply', 'silent']),
  mode: z.enum(['auto', 'suggest']),
  channelAccountIds: z.array(Id),
  followUps: FollowUps.nullable(),
  voice: VoiceSettings.nullable(),
  needs: z.array(AgentNeed),
  sharedItemId: Id.nullable(),
  createdAt: Instant,
  deletedAt: Instant.nullable(),
});

const Definition = {
  greeting: z.string().nullable().optional(),
  instructions: z.object({ prompt: z.string().nullable().optional(), flow: Flow.nullable().optional(), goals: z.array(Goal).optional() }).optional(),
  model: z.string().optional(),
  ownKeyId: Id.nullable().optional(),
  knowledgeBaseIds: z.array(Id).optional(),
  tools: z.array(z.string()).optional(),
  calendarIds: z.array(Id).optional(),
  workflowIds: z.array(Id).optional(),
  httpActions: z.array(HttpAction).optional(),
  settableFields: z.array(z.string()).optional(),
  settableTags: z.array(z.string()).optional(),
  visibleFields: z.array(z.string()).optional(),
  choices: z.array(z.object({ name: z.string(), options: z.array(z.string()) })).optional(),
  handoff: Handoff.partial().optional(),
  workingHours: BusinessHours.nullable().optional(),
  outsideHours: z.enum(['reply', 'silent']).optional(),
  mode: z.enum(['auto', 'suggest']).optional(),
  followUps: z.object({ after: FollowUps.shape.after, max: z.number().int().min(1).optional(), purpose: Purpose.optional() }).nullable().optional(),
};

const DEFINITION_ERRORS =
  'fields[].path "name": empty (the message says a name is needed); "tools.<n>": a tool Live AI agents can never have (the message says so and names it); "model": not on the approved list (the message lists the approved models); "httpActions.<n>.url": not public https, such as a private network address (the message says that address is not allowed); "settableFields.<n>", "visibleFields.<n>": not a field of the Sub-account; "calendarIds.<n>", "workflowIds.<n>", "knowledgeBaseIds.<n>", "handoff.agentIds.<n>", "handoff.userId": not found in this Sub-account, answered alike for another Sub-account\'s; "followUps.max": missing (the message says a maximum is needed)';

export const AgentCreate = contract({
  name: 'live-ai-agents.create',
  input: z.object({ name: z.string(), ...Definition }),
  output: LiveAgent,
  errors: { forbidden: 'no create in AI', invalid_input: DEFINITION_ERRORS, approval_required: 'never: making a draft is not a Sensitive action' },
});

export const AgentUpdate = contract({
  name: 'live-ai-agents.update',
  input: z.object({ id: Id, name: z.string().optional(), ...Definition }),
  output: LiveAgent,
  errors: { forbidden: 'no manage-settings in AI', invalid_input: DEFINITION_ERRORS, not_found: 'missing, in the trash, or in another Sub-account' },
});

export const AgentGet = contract({
  name: 'live-ai-agents.get',
  input: z.object({ id: Id }),
  output: LiveAgent,
  errors: { forbidden: 'no view in AI', not_found: 'missing, in the trash, or in another Sub-account' },
});

export const AgentList = contract({
  name: 'live-ai-agents.list',
  input: PageInput.extend({ trash: z.boolean().optional() }),
  output: page('agents', LiveAgent),
  errors: { forbidden: 'no view in AI' },
});

export const ToolCall = z.object({
  tool: z.string(),
  input: z.unknown(),
  outcome: z.enum(['done', 'refused', 'would-run']),
  result: z.unknown(),
  error: z.object({ code: z.string(), message: z.string() }).nullable(),
});

export const KnowledgeUsed = z.object({ knowledgeBaseId: Id, sourceId: Id, title: z.string(), text: z.string() });

export const AgentTest = contract({
  name: 'live-ai-agents.test',
  input: z.object({
    id: Id,
    contactId: Id,
    mode: z.enum(['chat', 'voice']).default('chat'),
    message: z.string().optional(),
    sessionId: Id.optional(),
  }),
  output: z.object({
    sessionId: Id,
    mode: z.enum(['chat', 'voice']),
    replies: z.array(z.string()),
    toolCalls: z.array(ToolCall),
    knowledge: z.array(KnowledgeUsed),
    room: z.object({ name: z.string(), token: z.string() }).nullable(),
    logEntryId: Id,
  }),
  errors: {
    forbidden: 'no manage-settings in AI',
    quota_exceeded: 'the Wallet cannot cover the test (the message says the Wallet is empty); nothing starts',
    invalid_input: 'fields[].path "mode": voice is off for the agent',
  },
});

export const AgentPublish = contract({
  name: 'live-ai-agents.publish',
  input: z.object({ id: Id, version: z.number().int().min(1).optional() }),
  output: z.object({ agent: LiveAgent, version: z.number().int() }),
  errors: {
    forbidden: 'no manage-settings in AI',
    invalid_input:
      'fields[].path "instructions.flow.steps.<n>": a step leads to a step that does not exist (the message names it); "knowledgeBaseIds.<n>": deleted (the message names it); "needs": a copy still needs a choice (the message names it); the live version is unchanged',
  },
});

export const AgentUnpublish = contract({
  name: 'live-ai-agents.unpublish',
  input: z.object({ id: Id }),
  output: LiveAgent,
  errors: { forbidden: 'no manage-settings in AI' },
});

export const AgentVersion = z.object({
  version: z.number().int(),
  publishedAt: Instant,
  publishedBy: z.object({ kind: z.string(), id: z.string() }),
  definition: z.record(z.string(), z.unknown()),
});

export const AgentVersionsList = contract({
  name: 'live-ai-agents.versions.list',
  input: z.object({ id: Id, compare: z.object({ from: z.coerce.number().int(), to: z.coerce.number().int() }).optional() }),
  output: z.object({ versions: z.array(AgentVersion), changes: z.array(z.object({ path: z.string(), before: z.unknown(), after: z.unknown() })) }),
  errors: { forbidden: 'no view in AI', invalid_input: 'fields[].path "compare.from" or "compare.to": no such version' },
});

export const AgentDelete = contract({
  name: 'live-ai-agents.delete',
  input: z.object({ id: Id }),
  output: LiveAgent,
  errors: { forbidden: 'no delete in AI' },
});

export const AgentRestore = contract({
  name: 'live-ai-agents.restore',
  input: z.object({ id: Id }),
  output: LiveAgent,
  errors: { forbidden: 'no delete in AI', invalid_input: 'fields[].path "id": not in the trash' },
});

export const ChannelsSet = contract({
  name: 'live-ai-agents.channels.set',
  input: z.object({ id: Id, channelAccountIds: z.array(Id) }),
  output: LiveAgent,
  errors: {
    forbidden: 'no manage-settings in AI',
    invalid_input: 'fields[].path "channelAccountIds.<n>": another agent answers it (the message names that agent), or not a Channel account of this Sub-account',
  },
});

export const ContactSwitchSet = contract({
  name: 'live-ai-agents.contact-switch.set',
  input: z.object({ contactId: Id, on: z.boolean() }),
  output: z.object({ contactId: Id, on: z.boolean() }),
  errors: { forbidden: 'no edit in Conversations' },
});

export const Handback = contract({
  name: 'conversations.handback',
  input: z.object({ id: Id }),
  output: z.object({ conversationId: Id, agentId: Id.nullable() }),
  errors: { forbidden: 'no edit in Conversations', invalid_input: 'fields[].path "id": no agent answers its Channel account' },
});

export const Voice = z.object({ id: z.string(), name: z.string(), languages: z.array(Locale) });

export const VoicesList = contract({
  name: 'live-ai-agents.voices.list',
  input: z.object({ language: Locale.optional() }),
  output: z.object({ voices: z.array(Voice) }),
  errors: {},
});

export const VoiceSet = contract({
  name: 'live-ai-agents.voice.set',
  input: z.object({
    id: Id,
    on: z.boolean().optional(),
    voiceId: z.string().optional(),
    languages: z.array(Locale).optional(),
    interruptions: z.enum(['allow', 'finish-sentence']).optional(),
    silence: VoiceSettings.shape.silence.optional(),
    recording: z.boolean().optional(),
    transcripts: z.boolean().optional(),
    aiNotice: z.string().min(1).nullable().optional(),
    recordingNotice: z.string().min(1).nullable().optional(),
    maxMinutes: z.number().int().positive().optional(),
  }),
  output: LiveAgent,
  errors: {
    forbidden: 'no manage-settings in AI',
    invalid_input: 'fields[].path "aiNotice": empty text (null turns it off); "voiceId": cannot speak one of the languages (the message lists the voices that can)',
  },
});

export const OutboundStart = contract({
  name: 'live-ai-agents.outbound.start',
  input: z.object({
    id: Id,
    contactIds: z.array(Id).min(1),
    channel: z.enum(['sms', 'email', 'whatsapp', 'call']),
    channelAccountId: Id.optional(),
    purpose: Purpose.optional(),
  }),
  output: z.object({
    started: z.array(z.object({ contactId: Id, conversationId: Id.nullable(), callId: Id.nullable() })),
    skipped: z.array(z.object({ contactId: Id, reason: z.string() })),
  }),
  errors: {
    forbidden: 'no send in Conversations',
    invalid_input: 'fields[].path "id": the agent is not live',
    approval_required: 'an internal agent enrolling many Contacts (a bulk send)',
  },
});

export const HandoffTool = contract({
  name: 'live-ai-agents.handoff',
  input: z.object({ conversationId: Id.optional(), to: z.union([z.literal('person'), z.literal('ticket'), z.object({ agentId: Id })]), reason: z.string().optional() }),
  output: z.object({
    conversationId: Id,
    outcome: z.enum(['person', 'waiting', 'agent', 'ticket']),
    assigneeId: Id.nullable(),
    agentId: Id.nullable(),
    ticketId: Id.nullable().optional(),
  }),
  errors: { forbidden: 'not a Live AI agent, or hand-off to an agent its author did not allow', not_found: 'a conversation or agent of another Sub-account' },
});

export const VerifySendCode = contract({
  name: 'live-ai-agents.verify.send-code',
  input: z.object({ conversationId: Id.optional(), action: z.object({ tool: z.string(), input: z.record(z.string(), z.unknown()) }), channel: z.enum(['sms', 'email']).optional() }),
  output: z.object({ verificationId: Id, sentTo: z.string(), expiresAt: Instant }),
  errors: { forbidden: 'not a Live AI agent', invalid_input: 'fields[].path "channel": nothing on file to send it to' },
});

export const VerifyCheckCode = contract({
  name: 'live-ai-agents.verify.check-code',
  input: z.object({ conversationId: Id.optional(), code: z.string() }),
  output: z.object({ verificationId: Id, verified: z.boolean(), action: z.object({ tool: z.string(), input: z.unknown() }) }),
  errors: { forbidden: 'not a Live AI agent', invalid_input: 'fields[].path "code": wrong, used, or expired (the message says which)' },
});

export const LogEntry = z.object({
  id: Id,
  agentId: Id,
  kind: z.enum(['conversation', 'call']),
  test: z.boolean(),
  contactId: Id.nullable(),
  conversationId: Id.nullable(),
  callId: Id.nullable(),
  version: z.number().int().nullable(),
  language: Locale.nullable(),
  startedAt: Instant,
  endedAt: Instant.nullable(),
  transcript: z.array(z.object({ at: Instant, from: z.enum(['contact', 'agent', 'user']), text: z.string() })),
  recording: z.object({ fileId: Id.nullable(), seconds: z.number().int() }).nullable(),
  summary: z.string().nullable(),
  toolCalls: z.array(ToolCall),
  knowledge: z.array(KnowledgeUsed),
  goals: z.array(z.object({ kind: z.string(), at: Instant })),
  handoffs: z.array(z.object({ to: z.string(), at: Instant })),
  cost: Money,
});

export const KnowledgeGap = z.object({
  question: z.string(),
  askedAt: Instant,
  count: z.number().int().min(1),
  addTo: z.array(z.object({ knowledgeBaseId: Id, name: z.string() })),
});

export const AgentReview = z.object({
  id: Id,
  agentId: Id,
  messageId: Id,
  conversationId: Id,
  note: z.string().nullable(),
  flaggedBy: z.object({ kind: z.string(), id: z.string() }),
  flaggedAt: Instant,
});

export const LogList = contract({
  name: 'live-ai-agents.log.list',
  input: PageInput.extend({ id: Id, contactId: Id.optional(), test: z.boolean().optional() }),
  output: page('entries', LogEntry).extend({ knowledgeGaps: z.array(KnowledgeGap), reviews: z.array(AgentReview) }),
  errors: { forbidden: 'no view in AI', not_found: 'an agent missing or in another Sub-account' },
});

export const ReviewFlag = contract({
  name: 'live-ai-agents.reviews.flag',
  input: z.object({ messageId: Id, note: z.string().trim().max(2_000).optional() }),
  output: AgentReview,
  errors: { invalid_input: 'fields[].path "messageId": a message no Live AI agent wrote', not_found: "a message of another Sub-account, or of a conversation the caller cannot see" },
});

export const LogGet = contract({
  name: 'live-ai-agents.log.get',
  input: z.object({ id: Id }),
  output: LogEntry,
  errors: { forbidden: 'no view in AI', not_found: 'missing, or of another Sub-account' },
});

export const LogExport = contract({
  name: 'live-ai-agents.log.export',
  input: z.object({ id: Id }),
  output: z.object({ exportId: Id, status: z.enum(['running', 'ready']), fileId: Id.nullable() }),
  errors: { forbidden: 'no export in AI', approval_required: 'an internal agent exporting a log (a bulk export)' },
});

export const AgentShare = contract({
  name: 'live-ai-agents.share',
  input: z.object({ id: Id, fromSubAccountId: Id, subAccountIds: z.array(Id).min(1) }),
  output: z.object({ sharedItemId: Id, copies: z.array(z.object({ subAccountId: Id, agentId: Id })) }),
  errors: {
    forbidden: 'no create in Shared items',
    not_found: 'an agent or Sub-account outside the caller\'s reach, exactly as a missing one',
    invalid_input: 'fields[].path "id": in the trash (the message says so)',
  },
});

export const AgentCopy = contract({
  name: 'live-ai-agents.copy',
  input: z.object({ id: Id, toSubAccountId: Id.optional(), name: z.string().optional() }),
  output: LiveAgent,
  errors: { forbidden: 'no create in AI', not_found: 'outside reach' },
});

export const SiteRefresh = z.enum(['daily', 'weekly', 'monthly', 'never']);

export const KnowledgeSource = z.object({
  id: Id,
  kind: z.enum(['document', 'text', 'qa', 'site', 'table']),
  tableId: Id.nullable().optional(),
  name: z.string(),
  question: z.string().nullable(),
  answer: z.string().nullable(),
  fileName: z.string().nullable(),
  contentType: z.string().nullable(),
  site: z
    .object({
      url: z.string(),
      pageLimit: z.number().int(),
      refresh: SiteRefresh,
      lastCrawledAt: Instant.nullable(),
      lastError: z.string().nullable(),
      pages: z.number().int(),
    })
    .nullable(),
  status: z.enum(['processing', 'ready', 'failed']),
  statusDetail: z.string().nullable(),
  updatedAt: Instant,
});

export const KnowledgeBase = z.object({
  id: Id,
  name: z.string(),
  sources: z.array(KnowledgeSource),
  usedBy: z.array(z.object({ id: Id, name: z.string(), status: z.string() })),
  createdAt: Instant,
  deletedAt: Instant.nullable(),
});

export const SourceInput = z.union([
  z.object({ kind: z.literal('document'), fileName: z.string().min(1), contentType: z.string().min(1), contentBase64: z.string().min(1) }),
  z.object({ kind: z.literal('text'), name: z.string().min(1), text: z.string().min(1) }),
  z.object({ kind: z.literal('qa'), question: z.string().min(1), answer: z.string().min(1) }),
]);

export const KnowledgeCreate = contract({
  name: 'knowledge-bases.create',
  input: z.object({ name: z.string().trim().min(1), sources: z.array(SourceInput).optional() }),
  output: KnowledgeBase,
  errors: { forbidden: 'no create in AI', invalid_input: 'as knowledge-bases.sources.add, at "sources.<n>"' },
});

export const KnowledgeGet = contract({
  name: 'knowledge-bases.get',
  input: z.object({ id: Id }),
  output: KnowledgeBase,
  errors: { forbidden: 'no view in AI', not_found: 'missing, deleted, or in another Sub-account' },
});

export const KnowledgeList = contract({
  name: 'knowledge-bases.list',
  input: PageInput,
  output: page('knowledgeBases', KnowledgeBase),
  errors: { forbidden: 'no view in AI' },
});

export const SourcesAdd = contract({
  name: 'knowledge-bases.sources.add',
  input: z.object({ id: Id, sources: z.array(SourceInput).min(1) }),
  output: KnowledgeBase,
  errors: {
    forbidden: 'no manage-settings in AI',
    invalid_input: 'fields[].path "sources.<n>.contentType": a file type that cannot be read (the message names the type); nothing is added',
  },
});

export const SourcesRemove = contract({
  name: 'knowledge-bases.sources.remove',
  input: z.object({ id: Id, sourceIds: z.array(Id).min(1) }),
  output: KnowledgeBase,
  errors: { forbidden: 'no manage-settings in AI' },
});

export const Passage = z.object({
  knowledgeBaseId: Id,
  sourceId: Id,
  pageId: Id.nullable(),
  title: z.string(),
  text: z.string(),
  score: z.number(),
});

export const KnowledgeSearch = contract({
  name: 'knowledge-bases.search',
  input: z.object({ ids: z.array(Id).min(1), query: z.string().min(1), limit: z.coerce.number().int().min(1).max(50).optional() }),
  output: z.object({ passages: z.array(Passage) }),
  errors: { forbidden: 'no view in AI', not_found: 'a knowledge base missing, deleted, or in another Sub-account' },
});

export const KnowledgeDelete = contract({
  name: 'knowledge-bases.delete',
  input: z.object({ id: Id }),
  output: KnowledgeBase,
  errors: { forbidden: 'no delete in AI', invalid_input: 'fields[].path "id": a published agent answers from it (the message names the agent)' },
});

export const Page = z.object({
  id: Id,
  sourceId: Id,
  url: z.string(),
  title: z.string(),
  text: z.string(),
  excluded: z.boolean(),
  edited: z.boolean(),
  fetchedAt: Instant,
});

export const CrawlStart = contract({
  name: 'knowledge-bases.crawl.start',
  input: z.object({ id: Id, url: z.string(), pageLimit: z.number().int().min(1).max(5000).optional(), refresh: SiteRefresh.optional() }),
  output: z.object({ knowledgeBase: KnowledgeBase, sourceId: Id }),
  errors: {
    forbidden: 'no manage-settings in AI',
    invalid_input: 'fields[].path "url": not a public http(s) address, or the site\'s rules do not allow crawlers (the message says the site does not allow it); nothing is added',
  },
});

export const CrawlSchedule = contract({
  name: 'knowledge-bases.crawl.schedule',
  input: z.object({ sourceId: Id, refresh: SiteRefresh }),
  output: KnowledgeSource,
  errors: { forbidden: 'no manage-settings in AI' },
});

export const PagesList = contract({
  name: 'knowledge-bases.pages.list',
  input: PageInput.extend({ sourceId: Id }),
  output: page('pages', Page),
  errors: { forbidden: 'no view in AI', not_found: 'a source missing or in another Sub-account' },
});

export const PagesUpdate = contract({
  name: 'knowledge-bases.pages.update',
  input: z.object({ id: Id, excluded: z.boolean().optional(), text: z.string().optional() }),
  output: Page,
  errors: { forbidden: 'no manage-settings in AI' },
});

export const Table = z.object({
  id: Id,
  knowledgeBaseId: Id,
  name: z.string(),
  columns: z.array(z.string()),
  rows: z.array(z.array(z.string())),
  updatedAt: Instant,
});

export const TablesImport = contract({
  name: 'knowledge-bases.tables.import',
  input: z.object({ id: Id, name: z.string().trim().min(1), csv: z.string().min(1) }),
  output: Table,
  errors: { forbidden: 'no manage-settings in AI', invalid_input: 'fields[].path "csv": a row with a different number of columns (the message names the first bad row); nothing is imported' },
});

export const TablesUpdate = contract({
  name: 'knowledge-bases.tables.update',
  input: z.object({ id: Id, cells: z.array(z.object({ row: z.number().int().min(0), column: z.string(), value: z.string() })).min(1) }),
  output: Table,
  errors: { forbidden: 'no manage-settings in AI', invalid_input: 'fields[].path "cells.<n>": no such row or column' },
});

export const TablesExport = contract({
  name: 'knowledge-bases.tables.export',
  input: z.object({ id: Id }),
  output: z.object({ fileName: z.string(), contentType: z.literal('text/csv'), csv: z.string() }),
  errors: { forbidden: 'no view in AI', not_found: 'missing or in another Sub-account' },
});

export const AgentOptions = contract({
  name: 'live-ai-agents.options',
  input: z.object({}),
  output: z.object({ tools: z.array(z.string()), standardFields: z.array(z.string()), models: z.array(z.string()) }),
  errors: { forbidden: 'no view in AI' },
});

export const LIVE_AGENT_CONTRACTS = [
  AgentCreate, AgentUpdate, AgentGet, AgentList, AgentTest, AgentPublish, AgentUnpublish, AgentVersionsList, AgentDelete, AgentRestore,
  ChannelsSet, ContactSwitchSet, Handback, VoicesList, VoiceSet, OutboundStart, HandoffTool, VerifySendCode, VerifyCheckCode,
  LogList, LogGet, LogExport, AgentShare, AgentCopy, AgentOptions,
  KnowledgeCreate, KnowledgeGet, KnowledgeList, SourcesAdd, SourcesRemove, KnowledgeSearch, KnowledgeDelete,
  CrawlStart, CrawlSchedule, PagesList, PagesUpdate, TablesImport, TablesUpdate, TablesExport,
];

const MB = 1024 * 1024;

export const AI_FEATURES = ['assistant', 'live-agents', 'workflow-steps', 'routines', 'drafting', 'call-summaries', 'computer-use', 'web-search'] as const;
export const AiFeature = z.enum(AI_FEATURES);
export const accountSwitch = (feature: (typeof AI_FEATURES)[number]): string => `ai.${feature}`;

export const DRAFT_TEXT_LIMIT = 20_000;
export const AI_MEDIA_LIMIT_BYTES = 20 * MB;
export const ASSISTANT_FILE_LIMIT_BYTES = 25 * MB;
export const DISPATCH_CODE_TRIES = 3;
export const ASSISTANT_MAX_MODEL_CALLS = 25;

export const AiUsage = z.object({
  provider: z.string(),
  model: z.string(),
  inputTokens: z.number().int().nonnegative(),
  outputTokens: z.number().int().nonnegative(),
  cost: Money.nullable(),
  ownKey: z.boolean(),
  cached: z.boolean(),
});

export const DraftAction = z.enum(['draft', 'shorter', 'longer', 'clearer', 'fix-spelling', 'tone', 'translate', 'summarise']);

export const PlaceKind = z.enum([
  'email-body',
  'email-subject',
  'email-preview-text',
  'email-text-block',
  'email-heading',
  'email-button',
  'sms',
  'chat',
  'comment-reply',
  'review-reply',
  'note',
  'campaign-notes',
  'snippet',
  'social-post',
  'ad-primary-text',
  'ad-headline',
  'ad-description',
  'blog-post',
  'help-article',
  'page-section',
  'document',
  'lesson-text',
  'lesson-notes',
  'community-post',
]);
export const PLACE_MOST_CHARACTERS = 100_000;
export const PLACE_NETWORK_LENGTH = 60;

export const TextDraft = contract({
  name: 'ai.text.draft',
  input: z.object({
    action: DraftAction,
    text: z.string().optional(),
    brief: z.string().optional(),
    tone: z.string().optional(),
    language: Locale.optional(),
    length: z.enum(['short', 'medium', 'long']).optional(),
    place: z
      .object({
        kind: PlaceKind,
        maxCharacters: z.number().int().min(1).max(PLACE_MOST_CHARACTERS).optional(),
        network: z.string().min(1).max(PLACE_NETWORK_LENGTH).optional(),
      })
      .optional(),
    recordId: Id.optional(),
    conversationId: Id.optional(),
    reviewId: Id.optional(),
  }),
  output: z.object({
    suggestion: z.string(),
    usage: AiUsage,
    maxCharacters: z.number().int().positive().nullable(),
    sources: z.array(z.object({ kind: z.enum(['business', 'hours', 'knowledge', 'consent', 'appointments', 'invoices', 'opportunities', 'free-times', 'products']), label: z.string(), id: Id.nullable() })),
    gaps: z.array(z.object({ missing: z.string(), question: z.string() })),
    skipped: z.array(z.object({ kind: z.enum(['business', 'hours', 'knowledge', 'consent', 'appointments', 'invoices', 'opportunities', 'free-times', 'products']), reason: z.string() })),
  }),
  errors: {
    invalid_input:
      'fields[].path "brief": a draft with an empty brief and no conversationId or reviewId (the message says the brief is empty); "text": longer than DRAFT_TEXT_LIMIT (the message gives the limit) or missing for a rewrite; "language": not a language; "length": not short, medium or long; "place.kind": not one of PlaceKind (the message lists them); "place.maxCharacters": not a whole number from 1 to PLACE_MOST_CHARACTERS; "place.network": on a kind other than social-post, blank, longer than PLACE_NETWORK_LENGTH, or holding a line break or other control character, an angle bracket or a brace; a key place does not take; all before any model call or charge',
    not_found: "recordId, conversationId or reviewId names nothing the caller can see: another Sub-account's, or gone; nothing is charged",
    forbidden: 'drafting is off for the Sub-account; an App whose install did not approve the AI scope (the message names the scope, "ai"); a conversationId when the caller may not view Conversations; a reviewId when the caller may not view Reputation',
    closed_to_surface: "a reviewId, asked by an outside agent, of a site whose terms close its reviews to outside agents (as reviews.get); nothing is charged",
    quota_exceeded: 'the Wallet cannot cover the reservation: no model is called, and the message says AI is paused until the Wallet is funded',
    internal: 'every region the gateway may use failed (the message says AI could not answer and to try again); nothing is charged',
  },
});

export const UsageFeature = z.enum([...AI_FEATURES, 'media']);

export const UsageLine = z.object({
  day: LocalDate,
  subAccountId: Id,
  feature: UsageFeature,
  agent: z.object({ kind: z.enum(['live-ai-agent', 'routine']), id: Id, name: z.string(), url: z.string() }).nullable(),
  inputTokens: z.number().int().nonnegative(),
  outputTokens: z.number().int().nonnegative(),
  minutes: z.number().nonnegative(),
  searches: z.number().int().nonnegative(),
  cost: Money.nullable(),
  ownKey: z.boolean(),
});

export const UsageList = contract({
  name: 'ai.usage.list',
  input: PageInput.extend({ from: LocalDate.optional(), to: LocalDate.optional(), wholeAccount: jsonParam(z.boolean()).optional(), feature: UsageFeature.optional() }),
  output: page('lines', UsageLine),
  errors: {
    forbidden: 'no view in AI',
    invalid_input: 'fields[].path "to": the range ends before it starts (the message names both dates)',
  },
});

export const FeatureState = z.object({
  feature: AiFeature,
  on: z.boolean(),
  setBy: z.enum(['account', 'sub-account', 'default']),
  subAccountMayChange: z.boolean(),
});

export const OwnKey = z.object({
  provider: z.string(),
  last4: z.string().length(4),
  connectedBy: Id,
  connectedAt: Instant,
  wordingVersion: z.string(),
  status: z.enum(['working', 'failing']),
});

export const AiSettings = z.object({
  features: z.array(FeatureState),
  ownKey: OwnKey.nullable(),
  ownKeyWording: z.object({ version: z.string(), text: z.string() }),
});

export const SettingsGet = contract({ name: 'ai.settings.get', input: z.object({}), output: AiSettings, errors: {} });

export const SettingsUpdate = contract({
  name: 'ai.settings.update',
  input: z.object({ features: z.record(z.string(), z.boolean()) }),
  output: AiSettings,
  errors: {
    forbidden: 'no manage-settings in AI; a feature the Account switched off (the message says the Account switched it off)',
    invalid_input: 'fields[].path "features.<name>": no such feature (the message lists the feature names)',
  },
});

export const OwnKeyConnect = contract({
  name: 'ai.own-keys.connect',
  input: z.object({ provider: z.string(), apiKey: z.string().min(1), wordingVersion: z.string() }),
  output: OwnKey,
  errors: {
    forbidden: 'anyone but an Owner or Admin (no manage-settings in AI)',
    invalid_input: 'fields[].path "apiKey": the provider refused the key (the message gives the provider\'s reason); "provider": not a supported provider (the message lists them)',
    approval_required: 'an internal agent: a key is a Sensitive action',
  },
});

export const OwnKeyDisconnect = contract({
  name: 'ai.own-keys.disconnect',
  input: z.object({}),
  output: z.object({ provider: z.string(), keyDeleted: z.literal(true) }),
  errors: { forbidden: 'anyone but an Owner or Admin', approval_required: 'an internal agent' },
});

export const LiveAgentRef = z.object({ id: Id, name: z.string() }).loose();

export const AgentLimit = z.object({
  agentId: Id,
  dailyCap: Money.nullable(),
  spentToday: Money,
  resetsAt: Instant,
  capped: z.boolean(),
});

export const LimitsSet = contract({
  name: 'live-ai-agents.limits.set',
  input: z.object({ agentId: Id, dailyCap: Money.nullable() }),
  output: AgentLimit,
  errors: {
    forbidden: 'no manage-settings in AI',
    invalid_input: 'fields[].path "dailyCap": below zero (the message says a cap must be zero or more)',
    not_found: 'an agent of another Sub-account',
  },
});

export const LimitsGet = contract({ name: 'live-ai-agents.limits.get', input: z.object({ agentId: Id }), output: AgentLimit, errors: { not_found: 'an agent of another Sub-account' } });

export const MediaGenerate = contract({
  name: 'ai.media.generate',
  input: z.object({ prompt: z.string().trim().min(1), name: z.string().optional(), folderId: Id.optional(), recordId: Id.optional() }),
  output: z.object({ file: MediaFile, cost: Money.nullable(), usage: AiUsage }),
  errors: {
    forbidden: 'no create in Media',
    quota_exceeded: 'the Wallet cannot cover the image (as ai.text.draft)',
    internal: 'as ai.text.draft',
  },
});

export const MediaEdit = contract({
  name: 'ai.media.edit',
  input: z.object({ fileId: Id, prompt: z.string().trim().min(1) }),
  output: z.object({ file: MediaFile, sourceFileId: Id, cost: Money.nullable(), usage: AiUsage }),
  errors: {
    forbidden: 'no create in Media',
    invalid_input:
      'fields[].path "fileId": above AI_MEDIA_LIMIT_BYTES (checked first; the message names the limit, as "20 MB"), or a type the model cannot take; refused before any reservation',
    not_found: 'a file of another Sub-account',
  },
});

export const AttachedFile = z.object({ name: z.string().min(1), contentType: z.string().min(1), contentBase64: z.string() });

export const PreviewCard = z.object({
  id: Id,
  status: z.enum(['open', 'confirmed', 'dismissed']),
  tool: z.string(),
  input: z.unknown(),
  summary: z.string(),
  recordIds: z.array(Id),
  recipients: z.array(z.object({ name: z.string(), address: z.string() })),
  cost: CostEstimate.nullable(),
});

export const ToolCallMade = z.object({
  tool: z.string(),
  ok: z.boolean(),
  error: z.object({ code: z.string(), message: z.string() }).nullable(),
  entryId: Id.nullable(),
  result: z.unknown(),
});

export const AssistantMessage = z.object({
  id: Id,
  status: z.enum(['done', 'working', 'stopped']),
  text: z.string(),
  toolCalls: z.array(ToolCallMade),
  previews: z.array(PreviewCard),
  files: z.array(z.object({ id: Id, name: z.string() })),
  sources: z.array(z.object({ url: z.string(), title: z.string() })),
  skills: z.array(z.string()),
  speech: AttachedFile.nullable(),
  cost: Money.nullable(),
});

export const Chat = z.object({
  id: Id,
  title: z.string(),
  projectId: Id.nullable(),
  subAccountId: Id.nullable(),
  via: z.enum(['panel', 'sms', 'whatsapp']),
  updatedAt: Instant,
});

export const MessagesSend = contract({
  name: 'assistant.messages.send',
  input: z.object({
    chatId: Id.optional(),
    projectId: Id.optional(),
    text: z.string().optional(),
    audio: AttachedFile.optional(),
    attachments: z.array(AttachedFile).optional(),
    context: z.object({ screen: z.string().optional(), recordId: Id.optional(), timeZone: z.string().optional() }).optional(),
    mode: z.enum(['auto', 'ask']).optional(),
  }),
  output: z.object({
    chat: Chat,
    asked: z.object({ id: Id, text: z.string(), spoken: z.boolean() }),
    message: AssistantMessage,
  }),
  errors: {
    forbidden: 'the in-app assistant is off for the Sub-account',
    invalid_input: 'fields[].path "attachments.<n>": above ASSISTANT_FILE_LIMIT_BYTES, refused before anything is read or charged (the message gives the limit, as "25 MB"); "text": no text and no audio',
    not_found: 'a chat or project of another User or Sub-account',
    quota_exceeded: 'as ai.text.draft: no model is called; for an Admin the message carries a link to fund the Wallet, for anyone else none',
    internal: 'as ai.text.draft',
  },
});

export const ChatsList = contract({
  name: 'assistant.chats.list',
  input: z.object({ projectId: Id.optional() }),
  output: z.object({ chats: z.array(Chat) }),
  errors: {},
});

export const ChatGet = contract({
  name: 'assistant.chats.get',
  input: z.object({ id: Id }),
  output: Chat.extend({
    messages: z.array(
      z.object({
        id: Id,
        role: z.enum(['user', 'assistant']),
        status: z.enum(['done', 'working', 'stopped']),
        text: z.string(),
        spoken: z.boolean(),
        at: Instant,
        previews: z.array(PreviewCard),
        steps: z.array(z.object({ tool: z.string(), ok: z.boolean(), error: z.string().nullable(), entryId: Id.nullable() })),
      }),
    ),
  }),
  errors: { not_found: "another User's chat, or another Sub-account's" },
});

export const PreviewConfirm = contract({
  name: 'assistant.previews.confirm',
  input: z.object({ id: Id }),
  output: z.object({ card: PreviewCard, result: z.unknown(), entryIds: z.array(Id) }),
  errors: {
    forbidden: 'the person may no longer do what the card does (rights read again when they click)',
    invalid_input: 'fields[].path "id": already confirmed or dismissed (the message says which)',
    not_found: "another person's card",
  },
});

export const PreviewEdit = contract({
  name: 'assistant.previews.edit',
  input: z.object({ id: Id, changes: z.record(z.string(), z.unknown()) }),
  output: PreviewCard,
  errors: { invalid_input: 'fields[].path "changes.<name>": not an input of the card\'s tool, or a value it refuses', not_found: "another person's card" },
});

export const PreviewDismiss = contract({
  name: 'assistant.previews.dismiss',
  input: z.object({ id: Id }),
  output: PreviewCard,
  errors: { not_found: "another person's card" },
});

export const AssistantSettings = z.object({
  previewOnly: z.boolean(),
  previewOnlyUsers: z.array(Id),
  previewOnlyNote: z.string(),
});

export const AssistantSettingsGet = contract({ name: 'assistant.settings.get', input: z.object({}), output: AssistantSettings, errors: {} });

export const AssistantSettingsUpdate = contract({
  name: 'assistant.settings.update',
  input: z.object({ previewOnly: z.boolean(), userId: Id.optional() }),
  output: AssistantSettings,
  errors: {
    forbidden: 'no manage-settings in AI',
    invalid_input: 'fields[].path "userId": not an active User of the Sub-account (the message says so)',
  },
});

export const Project = z.object({
  id: Id,
  name: z.string(),
  instructions: z.string(),
  fileIds: z.array(Id),
  ownerId: Id,
  sharedWith: z.array(Id),
  subAccountId: Id,
});

export const ProjectCreate = contract({
  name: 'assistant.projects.create',
  input: z.object({ name: z.string().trim().min(1), instructions: z.string().optional(), fileIds: z.array(Id).optional() }),
  output: Project,
  errors: { invalid_input: 'fields[].path "name": the User already has a project of that name (the message names it)' },
});

export const ProjectUpdate = contract({
  name: 'assistant.projects.update',
  input: z.object({ id: Id, name: z.string().trim().min(1).optional(), instructions: z.string().optional(), fileIds: z.array(Id).optional() }),
  output: Project,
  errors: { not_found: 'not the caller\'s project', invalid_input: 'as assistant.projects.create' },
});

export const ProjectShare = contract({
  name: 'assistant.projects.share',
  input: z.object({ id: Id, userIds: z.array(Id) }),
  output: Project,
  errors: { not_found: 'not the caller\'s project', invalid_input: 'fields[].path "userIds.<n>": not a User of the Sub-account' },
});

export const ProjectList = contract({ name: 'assistant.projects.list', input: z.object({}), output: z.object({ projects: z.array(Project) }), errors: {} });

export const ProjectGet = contract({
  name: 'assistant.projects.get',
  input: z.object({ id: Id }),
  output: Project,
  errors: { not_found: 'neither the caller\'s nor shared with them, or another Sub-account\'s' },
});

export const Skill = z.object({
  id: Id,
  name: z.string(),
  instructions: z.string(),
  fileIds: z.array(Id),
  scope: z.enum(['mine', 'sub-account', 'account']),
  ownerId: Id.nullable(),
});

export const SkillCreate = contract({
  name: 'ai.skills.create',
  input: z.object({ name: z.string().trim().min(1), instructions: z.string(), fileIds: z.array(Id).optional(), scope: z.enum(['mine', 'sub-account']).optional() }),
  output: Skill,
  errors: {
    invalid_input: 'fields[].path "instructions": empty (the message says a skill needs instructions); "name": a clash',
    forbidden: 'publishing to the Sub-account without manage-settings in AI',
  },
});

export const SkillUpdate = contract({
  name: 'ai.skills.update',
  input: z.object({ id: Id, name: z.string().trim().min(1).optional(), instructions: z.string().optional(), scope: z.enum(['mine', 'sub-account']).optional() }),
  output: Skill,
  errors: { forbidden: 'publishing, or changing a published skill, without manage-settings in AI', invalid_input: 'as ai.skills.create', not_found: 'another User\'s own skill' },
});

export const SkillDelete = contract({
  name: 'ai.skills.delete',
  input: z.object({ id: Id }),
  output: Skill,
  errors: { forbidden: 'a published skill without manage-settings in AI; one the Account set', not_found: "another User's own skill" },
});

export const SkillList = contract({ name: 'ai.skills.list', input: z.object({}), output: z.object({ skills: z.array(Skill) }), errors: {} });

export const MemoryItem = z.object({
  id: Id,
  text: z.string(),
  recordIds: z.array(Id),
  routineId: Id.nullable(),
  createdAt: Instant,
});

export const MemoryList = contract({
  name: 'assistant.memory.list',
  input: z.object({ routineId: Id.optional() }),
  output: z.object({ items: z.array(MemoryItem), enabled: z.boolean() }),
  errors: {},
});

export const MemoryGet = contract({ name: 'assistant.memory.get', input: z.object({ id: Id }), output: MemoryItem, errors: { not_found: "another User's memory, or another Sub-account's" } });

export const MemoryUpdate = contract({
  name: 'assistant.memory.update',
  input: z.object({ id: Id.optional(), text: z.string().trim().min(1).optional(), recordIds: z.array(Id).optional(), enabled: z.boolean().optional() }),
  output: z.object({ item: MemoryItem.nullable(), enabled: z.boolean() }),
  errors: { not_found: "another User's item" },
});

export const MemoryDelete = contract({
  name: 'assistant.memory.delete',
  input: z.object({ id: Id }),
  output: MemoryItem,
  errors: { not_found: "already deleted, another User's, or another Sub-account's" },
});

export const DispatchLink = z.object({
  phone: PhoneNumber,
  status: z.enum(['code-sent', 'linked', 'failed']),
  triesLeft: z.number().int().nonnegative(),
  assistantAddresses: z.array(z.object({ channel: z.enum(['sms', 'whatsapp']), address: z.string() })),
});

export const DispatchLinkCall = contract({
  name: 'assistant.dispatch.link',
  input: z.object({ phone: PhoneNumber, code: z.string().optional() }),
  output: DispatchLink,
  errors: {
    invalid_input: `fields[].path "code": wrong (the message says how many tries are left); after ${DISPATCH_CODE_TRIES} wrong codes, or with no live code, the message says to ask for a new code`,
  },
});

export const DispatchUnlink = contract({ name: 'assistant.dispatch.unlink', input: z.object({}), output: z.object({ phone: PhoneNumber.nullable() }), errors: {} });

export const ConnectorTarget = z.discriminatedUnion('kind', [
  z.object({ kind: z.literal('in-app-assistant') }),
  z.object({ kind: z.literal('live-ai-agent'), agentId: Id }),
  z.object({ kind: z.literal('routine'), routineId: Id }),
]);

export const CatalogServer = z.object({
  key: z.string(),
  name: z.string(),
  tools: z.array(z.object({ name: z.string(), description: z.string() })),
  needsKey: z.boolean(),
  terms: z.object({ version: z.string(), url: z.string(), summary: z.string() }),
});

export const ConnectorCatalog = contract({ name: 'connectors.catalog.list', input: z.object({}), output: z.object({ servers: z.array(CatalogServer) }), errors: {} });

export const Connector = z.object({
  id: Id,
  server: z.string(),
  target: ConnectorTarget,
  tools: z.array(z.string()),
  hasKey: z.boolean(),
  termsAccepted: z.object({ version: z.string(), by: Id, at: Instant }),
});

export const ConnectorCreate = contract({
  name: 'connectors.create',
  input: z.object({ server: z.string().min(1), target: ConnectorTarget, tools: z.array(z.string()).min(1), termsVersion: z.string(), apiKey: z.string().optional() }),
  output: Connector,
  errors: {
    forbidden: 'no manage-settings in AI',
    invalid_input: 'fields[].path "server": not on the reviewed list (the message says only reviewed servers can be connected); "tools.<n>": not a tool of the server; "apiKey": the server needs one',
    approval_required: 'an internal agent connecting with a key, which stores a key',
  },
});

export const ConnectorUpdate = contract({
  name: 'connectors.update',
  input: z.object({ id: Id, tools: z.array(z.string()).min(1).optional(), apiKey: z.string().optional() }),
  output: Connector,
  errors: { forbidden: 'no manage-settings in AI', approval_required: 'an internal agent changing the key' },
});

export const ConnectorDelete = contract({
  name: 'connectors.delete',
  input: z.object({ id: Id }),
  output: z.object({ id: Id, keyDeleted: z.boolean() }),
  errors: { forbidden: 'no manage-settings in AI' },
});

export const RoutineGrant = z.object({
  id: Id,
  tools: z.array(z.string()),
  spendingCap: Money.nullable(),
  spent: Money,
  expiresAt: Instant.nullable(),
  sendLimit: z.enum(['inherit', 'on', 'off']),
  status: z.enum(['active', 'expired', 'revoked', 'ended']),
});

export const RoutineTrigger = z.discriminatedUnion('kind', [
  z.object({ kind: z.literal('tag-added'), tag: z.string().trim().min(1) }),
  z.object({ kind: z.literal('webhook') }),
]);

export const Routine = z.object({
  id: Id,
  name: z.string(),
  task: z.string(),
  schedule: Recurrence.nullable(),
  triggers: z.array(RoutineTrigger),
  webhook: z.object({ id: Id, url: z.string(), secret: z.string() }).nullable(),
  grant: RoutineGrant,
  sponsorId: Id,
  status: z.enum(['active', 'paused']),
  pausedReason: z.string().nullable(),
  nextRunAt: Instant.nullable(),
  spent: Money,
});

export const RoutineRun = z.object({
  id: Id,
  routineId: Id,
  startedAt: Instant,
  endedAt: Instant.nullable(),
  status: z.enum(['running', 'done', 'refused', 'stopped', 'failed', 'waiting']),
  cause: z.object({ kind: z.enum(['schedule', 'manual', 'event', 'webhook']), detail: z.string(), recordId: Id.nullable(), input: z.unknown() }),
  reason: z.string().nullable(),
  summary: z.string(),
  toolCalls: z.array(z.object({ tool: z.string(), ok: z.boolean(), cost: Money.nullable(), approvalId: Id.nullable() })),
  cost: Money.nullable(),
});

const GrantInput = z.object({ tools: z.array(z.string()).min(1), spendingCap: Money.optional(), expiresAt: Instant.optional(), sendLimit: z.enum(['inherit', 'on', 'off']).optional() });

export const RoutineCreate = contract({
  name: 'routines.create',
  input: z.object({ name: z.string().trim().min(1), task: z.string().trim().min(1), schedule: Recurrence.optional(), grant: GrantInput }),
  output: Routine,
  errors: {
    forbidden: 'Routines are off for the Sub-account',
    invalid_input:
      'fields[].path "grant.tools.<n>": a tool beyond the sponsor\'s own rights (the message says the Grant cannot be wider than the sponsor\'s rights); "schedule": a rule that never happens, such as the 30th of February (the message names the date)',
  },
});

export const RoutineUpdate = contract({
  name: 'routines.update',
  input: z.object({ id: Id, name: z.string().trim().min(1).optional(), task: z.string().optional(), schedule: Recurrence.nullable().optional(), grant: GrantInput.optional() }),
  output: Routine,
  errors: { forbidden: 'neither its sponsor nor an Admin', invalid_input: 'as routines.create' },
});

export const RoutineTriggersSet = contract({
  name: 'routines.triggers.set',
  input: z.object({ id: Id, triggers: z.array(RoutineTrigger) }),
  output: Routine,
  errors: { forbidden: 'neither its sponsor nor an Admin' },
});

export const RoutineWebhookRotate = contract({
  name: 'routines.webhook.rotate',
  input: z.object({ id: Id }),
  output: Routine,
  errors: { forbidden: 'neither its sponsor nor an Admin', invalid_input: 'fields[].path "id": the Routine has no webhook trigger' },
});

export const RoutineWebhookReceive = contract({
  name: 'routines.webhook.receive',
  input: z.object({ hookId: z.string(), payload: z.string(), signature: z.string() }),
  output: z.object({ runId: Id }),
  errors: { unauthenticated: 'unsigned, or signed with anything but the current secret; nothing runs' },
});

export const RoutineList = contract({
  name: 'routines.list',
  input: z.object({}),
  output: z.object({ routines: z.array(Routine) }),
  errors: {},
});

export const RoutineGet = contract({
  name: 'routines.get',
  input: z.object({ id: Id }),
  output: Routine.extend({ runs: z.array(RoutineRun) }),
  errors: { not_found: "another User's Routine for anyone but an Admin, or another Sub-account's" },
});

const RoutineAct = (name: string, invalid: string) =>
  contract({ name, input: z.object({ id: Id }), output: Routine, errors: { forbidden: 'neither its sponsor nor an Admin (the message says an Admin could)', invalid_input: invalid } });

export const RoutinePause = RoutineAct('routines.pause', 'fields[].path "id": already paused');
export const RoutineResume = RoutineAct('routines.resume', 'fields[].path "id": not paused (the message says so); or its sponsor left and an Admin must take it over');

export const RoutineRunNow = contract({
  name: 'routines.run',
  input: z.object({ id: Id }),
  output: RoutineRun,
  errors: { forbidden: 'neither its sponsor nor an Admin' },
});

export const RoutineDelete = contract({
  name: 'routines.delete',
  input: z.object({ id: Id }),
  output: Routine,
  errors: { forbidden: 'neither its sponsor nor an Admin' },
});

export const RoutineTakeover = contract({
  name: 'routines.takeover',
  input: z.object({ id: Id, tools: z.array(z.string()).min(1).optional() }),
  output: Routine,
  errors: {
    forbidden: 'no manage-settings in AI',
    invalid_input: 'fields[].path "tools": the Grant holds tools beyond the caller\'s rights (the message names them and says to narrow the Grant first)',
  },
});

export const WebSearch = contract({
  name: 'ai.web.search',
  input: z.object({ query: z.string().trim().min(1), maxResults: z.number().int().min(1).max(20).optional() }),
  output: z.object({ pages: z.array(z.object({ url: z.string(), title: z.string(), snippet: z.string() })), cost: Money.nullable() }),
  errors: {
    forbidden: 'web search is off for the Sub-account (the message says so)',
    quota_exceeded: 'the Wallet cannot cover the search: nothing is searched',
    internal: 'the search provider failed or timed out (the message says the search failed); its reservation is released',
  },
});

export const ComputerTask = z.object({
  id: Id,
  goal: z.string(),
  status: z.enum(['running', 'done', 'stopped', 'timed-out', 'failed']),
  startedAt: Instant,
  endedAt: Instant.nullable(),
  limitMinutes: z.number().int().positive(),
  minutesCharged: z.number().int().nonnegative(),
  report: z.string(),
  requests: z.array(z.object({ url: z.string(), at: Instant, blocked: z.boolean(), reason: z.string().nullable() })),
  watchUrl: z.string().nullable(),
  startedBy: PrincipalRef,
});

export const ComputerStart = contract({
  name: 'computer-use.tasks.start',
  input: z.object({ goal: z.string().trim().min(1), limitMinutes: z.number().int().min(1).max(60).optional(), startUrl: z.string().optional(), wait: z.boolean().optional() }),
  output: ComputerTask,
  errors: {
    forbidden: 'computer use is off for the Sub-account; no browser starts',
    quota_exceeded: 'the Wallet cannot cover its first minute',
  },
});

export const ComputerStop = contract({
  name: 'computer-use.tasks.stop',
  input: z.object({ id: Id }),
  output: ComputerTask,
  errors: { invalid_input: 'fields[].path "id": already ended', not_found: "another Sub-account's task" },
});

export const ComputerGet = contract({ name: 'computer-use.tasks.get', input: z.object({ id: Id }), output: ComputerTask, errors: { not_found: "another Sub-account's task" } });

export const AI_CONTRACTS = [
  TextDraft, UsageList, SettingsGet, SettingsUpdate, OwnKeyConnect, OwnKeyDisconnect, LimitsSet, LimitsGet, MediaGenerate, MediaEdit,
  MessagesSend, ChatsList, ChatGet, PreviewConfirm, PreviewEdit, PreviewDismiss, AssistantSettingsGet, AssistantSettingsUpdate,
  ProjectCreate, ProjectUpdate, ProjectShare, ProjectList, ProjectGet, SkillCreate, SkillUpdate, SkillDelete, SkillList,
  MemoryList, MemoryGet, MemoryUpdate, MemoryDelete, DispatchLinkCall, DispatchUnlink, ConnectorCatalog, ConnectorCreate,
  ConnectorUpdate, ConnectorDelete, RoutineCreate, RoutineUpdate, RoutineTriggersSet, RoutineWebhookRotate, RoutineWebhookReceive,
  RoutineList, RoutineGet, RoutinePause, RoutineResume, RoutineRunNow, RoutineDelete, RoutineTakeover, WebSearch, ComputerStart,
  ComputerStop, ComputerGet,
];

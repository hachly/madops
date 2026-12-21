// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { ChannelKind, Instant, ItemResult, LocalDate, LocalTime, Money, PageInput, Purpose, RecordRef, TimeZone, Weekday, page } from './shared-stage3.ts';
import { Filter, Id, PrincipalRef, RecordKind, contract, listParam, z } from './shared.ts';

export const FORMAT = 1;

export const Key = z.string().regex(/^[A-Za-z0-9_-]{1,64}$/);

export const TRIGGERS = {
  contactCreated: 'contact.created',
  recordCreated: 'record.created',
  fieldChanged: 'record.field-changed',
  tagAdded: 'tag.added',
  tagRemoved: 'tag.removed',
  dndChanged: 'dnd.changed',
  engagementScoreChanged: 'engagement-score.changed',
  noteAdded: 'note.added',
  noteChanged: 'note.changed',
  taskCompleted: 'task.completed',
  taskDue: 'task.due',
  dateField: 'record.date',
  messageReceived: 'message.received',
  userReplied: 'message.user-replied',
  messageFailed: 'message.failed',
  opportunityStage: 'opportunity.stage-entered',
  opportunityStatus: 'opportunity.status-changed',
  opportunityStale: 'opportunity.stale',
  appointmentBooked: 'appointment.booked',
  appointmentStatus: 'appointment.status-changed',
  appointmentCancelled: 'appointment.cancelled',
  formSubmitted: 'form.submitted',
  surveyAnswered: 'survey.answered',
  quizScored: 'quiz.scored',
  invoicePaid: 'invoice.paid',
  subscriptionFailed: 'subscription.payment-failed',
  refundMade: 'refund.made',
  couponRedeemed: 'coupon.redeemed',
  inboundWebhook: 'inbound-webhook',
  schedule: 'schedule',
  emailClicked: 'email.clicked',
  emailOpened: 'email.opened',
  emailUnsubscribed: 'email.unsubscribed',
  linkClicked: 'trigger-link.clicked',
  callEnded: 'call.ended',
  transcriptReady: 'call.transcript-ready',
  aiHandedOff: 'ai-agent.handed-off',
  aiFollowedUp: 'ai-agent.followed-up',
  orderPlaced: 'order.placed',
  orderFulfilled: 'order.fulfilled',
  checkoutAbandoned: 'checkout.abandoned',
  pageViewed: 'page.viewed',
  websiteEvent: 'website.event',
  cartAdded: 'cart.added',
  offerGranted: 'offer.granted',
  courseCompleted: 'course.completed',
  groupJoined: 'group.joined',
  groupJoinDeclined: 'group.join-declined',
  groupPost: 'group.post-created',
  levelReached: 'leaderboard.level',
  portalFile: 'portal.file-uploaded',
  recordLinked: 'record.linked',
  recordUnlinked: 'record.unlinked',
  postFailed: 'social-post.failed',
  postApproved: 'social-post.approved',
  postDrafted: 'social-post.drafted',
  leadForm: 'lead-form.submitted',
  prospectAdded: 'prospect.added-to-crm',
  socialComment: 'social-comment.received',
  slackMessage: 'slack.message',
  shopifyOrder: 'shopify.order',
  phoneMenu: 'phone-menu.option',
  appEvent: 'app.event',
  paymentReceived: 'payment.received',
  invoicePaymentFailed: 'invoice.payment-failed',
  estimateChanged: 'estimate.changed',
  invoiceChanged: 'invoice.changed',
  subscriptionChanged: 'subscription.changed',
  emailEvent: 'email.event',
  lessonCompleted: 'lesson.completed',
  courseStarted: 'course.started',
  moduleCompleted: 'module.completed',
  moduleStarted: 'module.started',
  lessonStarted: 'lesson.started',
  offerRemoved: 'offer.removed',
  channelAccessGranted: 'channel.access-granted',
  channelAccessRevoked: 'channel.access-revoked',
  memberAdded: 'member.added',
  affiliateSale: 'affiliate.sale',
  affiliateCreated: 'affiliate.created',
  affiliateEnrolled: 'affiliate.enrolled',
  affiliateReferral: 'affiliate.referral',
  groupComment: 'group.comment-created',
  groupJoinRequested: 'group.join-requested',
  memberRemoved: 'member.removed',
  certificateIssued: 'certificate.issued',
  badgeAwarded: 'badge.awarded',
  portalSignedIn: 'portal.signed-in',
  taskAdded: 'task.added',
} as const;

export const Trigger = z.object({
  id: Key,
  name: z.string().trim().max(100).optional(),
  kind: z.string().min(1),
  options: z.record(z.string(), z.unknown()).default({}),
  filter: Filter.nullable().default(null),
  start: Key.nullable(),
});

const Base = {
  id: Key,
  name: z.string().optional(),
  disabled: z.boolean().default(false),
  next: Key.nullable().optional(),
};

export const Branch = z.looseObject({ id: Key, name: z.string().optional(), next: Key.nullable().optional() });

const branches = <T extends z.ZodRawShape>(extra: T) => z.array(Branch.extend(extra)).min(1);

export const Target = z.union([z.literal('record'), z.object({ linked: z.object({ labelId: Id.optional(), kind: RecordKind.optional() }) })]);

export const SendStep = z.looseObject({
  ...Base,
  kind: z.literal('send'),
  channel: ChannelKind,
  channelAccountId: Id.optional(),
  from: z.string().optional(),
  fromName: z.string().optional(),
  to: Target.optional(),
  address: z.string().optional(),
  body: z.string().optional(),
  subject: z.string().optional(),
  emailTemplateId: Id.optional(),
  templateId: Id.optional(),
  variables: z.record(z.string(), z.string()).optional(),
  attachmentIds: z.array(Id).optional(),
  mediaFileIds: z.array(Id).optional(),
  cc: z.array(z.string()).optional(),
  bcc: z.array(z.string()).optional(),
  previewText: z.string().optional(),
});

export const WindowCheckStep = z.looseObject({ ...Base, kind: z.literal('channel-window'), channel: ChannelKind, channelAccountId: Id.optional(), branches: branches({}) });

export const InteractiveStep = z.looseObject({
  ...Base,
  kind: z.literal('interactive'),
  channel: ChannelKind,
  channelAccountId: Id.optional(),
  body: z.string().min(1),
  choices: z.array(z.string().min(1)).min(1),
  waitMinutes: z.number().int().positive(),
  branches: branches({}),
});

export const CommentReplyStep = z.looseObject({ ...Base, kind: z.literal('comment-reply'), publicReply: z.string().optional(), privateMessage: z.string().optional() });

export const CallStep = z.looseObject({
  ...Base,
  kind: z.literal('call'),
  channelAccountId: Id,
  ringFirst: z.union([z.literal('owner'), z.object({ userId: Id })]),
  detectVoicemail: z.boolean().default(true),
  branches: branches({}),
});

export const AiCallStep = z.looseObject({
  ...Base,
  kind: z.literal('ai-call'),
  agentId: Id,
  channelAccountId: Id.optional(),
  branches: branches({}),
});

export const VoicemailDropStep = z.looseObject({ ...Base, kind: z.literal('voicemail-drop'), channelAccountId: Id, recordingId: Id });

export const PhoneMenuStep = z.looseObject({ ...Base, kind: z.literal('phone-menu'), transferTo: z.object({ option: z.string() }) });

export const NotifyStep = z.looseObject({
  ...Base,
  kind: z.literal('notify'),
  to: z.array(z.union([z.literal('owner'), z.literal('followers'), z.object({ userId: Id })])).min(1),
  title: z.string().min(1),
  body: z.string().optional(),
});

export const TaskStep = z.looseObject({
  ...Base,
  kind: z.literal('task'),
  title: z.string().min(1),
  description: z.string().optional(),
  assignee: z.union([z.literal('owner'), z.object({ userId: Id }), z.object({ turns: z.array(Id).min(1) })]),
  otherwise: Id.optional(),
  dueIn: z.object({ amount: z.number().int().nonnegative(), unit: z.enum(['minutes', 'hours', 'days']) }).optional(),
});

export const TagStep = z.looseObject({ ...Base, kind: z.literal('tags'), action: z.enum(['add', 'remove']), tags: z.array(z.string()).min(1), target: Target.optional() });

export const UpdateStep = z.looseObject({
  ...Base,
  kind: z.literal('update'),
  target: Target.optional(),
  changes: z
    .array(
      z.object({
        field: z.string().min(1),
        op: z.enum(['set', 'clear', 'add', 'copy']),
        value: z.unknown().optional(),
        from: z.string().optional(),
      }),
    )
    .min(1),
});

export const FindCreateStep = z.looseObject({
  ...Base,
  kind: z.literal('find-create'),
  recordKind: RecordKind,
  by: z.object({ field: z.string(), value: z.string() }),
  create: z.record(z.string(), z.unknown()).optional(),
  link: z.object({ labelId: Id }).optional(),
  branches: branches({}).optional(),
});

export const AssignStep = z.looseObject({
  ...Base,
  kind: z.literal('assign'),
  action: z.enum(['owner', 'clear-owner', 'add-followers', 'remove-followers']),
  userIds: z.array(Id).optional(),
  turns: z.boolean().default(false),
  keepExisting: z.boolean().default(false),
});

export const NoteStep = z.looseObject({ ...Base, kind: z.literal('note'), body: z.string().min(1), target: Target.optional() });

export const DeleteStep = z.looseObject({ ...Base, kind: z.literal('delete'), target: Target.optional() });

export const OpportunityStep = z.looseObject({
  ...Base,
  kind: z.literal('opportunity'),
  pipelineId: Id,
  stageId: Id.optional(),
  status: z.enum(['open', 'won', 'lost', 'abandoned']).optional(),
  value: Money.optional(),
  opportunityName: z.string().optional(),
  source: z.string().optional(),
  allowSeveral: z.boolean().default(false),
  action: z.enum(['upsert', 'remove']).optional(),
});

export const FindOpportunityStep = z.looseObject({
  ...Base,
  kind: z.literal('find-opportunity'),
  pipelineId: Id.optional(),
  stageId: Id.optional(),
  status: z.enum(['any', 'open', 'won', 'lost', 'abandoned']),
  branches: branches({}).optional(),
});

export const ConversationStep = z.looseObject({ ...Base, kind: z.literal('conversation'), action: z.enum(['mark-read', 'mark-unread', 'close', 'reopen', 'star', 'unstar']) });

export const LogCallStep = z.looseObject({
  ...Base,
  kind: z.literal('log-call'),
  direction: z.enum(['outbound', 'inbound']),
  number: z.string().optional(),
  at: z.string().optional(),
  durationSeconds: z.union([z.number().int().nonnegative(), z.string()]).default(0),
  outcome: z.string().optional(),
  note: z.string().optional(),
});

const ReviewRequestChannel = z.enum(['sms', 'email', 'whatsapp']);
export const ReviewRequestStep = z.looseObject({
  ...Base, kind: z.literal('review-request'), channel: ReviewRequestChannel.optional(),
  channels: z.array(ReviewRequestChannel).min(1).max(3).optional(), channelAccountId: Id.optional(),
  sourceId: Id.optional(), collectorId: Id.optional(),
});

export const InvoiceStep = z.looseObject({
  ...Base,
  kind: z.literal('invoice'),
  document: z.enum(['invoice', 'estimate', 'recurring-invoice']),
  items: z.array(z.object({ productId: Id.optional(), name: z.string(), unitPrice: Money, quantity: z.number().int().positive() })).min(1),
  dueInDays: z.number().int().nonnegative().optional(),
  channels: z.array(z.enum(['email', 'sms'])).min(1),
});

export const ChargeStep = z.looseObject({
  ...Base,
  kind: z.literal('charge'),
  amount: z.union([Money, z.object({ field: z.string(), currency: z.string() })]),
  description: z.string().optional(),
  branches: branches({}),
});

export const OfferStep = z.looseObject({ ...Base, kind: z.literal('offer-access'), action: z.enum(['grant', 'revoke']), offerId: Id });

export const BadgeStep = z.looseObject({ ...Base, kind: z.literal('badge'), action: z.enum(['award', 'revoke']), badgeId: Id });

export const ChannelAccessStep = z.looseObject({ ...Base, kind: z.literal('channel-access'), action: z.enum(['grant', 'revoke']), channelId: Id });

export const AffiliateStep = z.looseObject({
  ...Base,
  kind: z.literal('affiliate'),
  action: z.enum(['add', 'update', 'remove', 'refer', 'record-sale']),
  campaignId: Id,
  amount: Money.optional(),
  affiliateId: z.string().min(1).optional(),
  status: z.enum(['active', 'paused']).optional(),
  coupon: z.string().min(1).optional(),
  payoutEmail: z.string().min(1).optional(),
});

export const WebhookStep = z.looseObject({
  ...Base,
  kind: z.literal('webhook'),
  method: z.enum(['GET', 'POST', 'PUT', 'PATCH', 'DELETE']),
  url: z.string().url(),
  headers: z.record(z.string(), z.string()).default({}),
  body: z.unknown().optional(),
  credentialId: Id.optional(),
  safeToRepeat: z.boolean().default(false),
  branches: branches({}).optional(),
});

export const WorkflowStep = z.looseObject({
  ...Base,
  kind: z.literal('workflow'),
  action: z.enum(['add', 'remove', 'remove-from-all-others']),
  workflowIds: z.array(Id).optional(),
  target: Target.optional(),
});

export const ApprovalStep = z.looseObject({
  ...Base,
  kind: z.literal('approval'),
  about: z.literal('post').optional(),
  approverIds: z.array(Id).min(1),
  subject: z.string().min(1),
  waitHours: z.number().positive(),
  branches: branches({}),
});

export const ToolStep = z.looseObject({ ...Base, kind: z.literal('tool'), tool: z.string().min(1), input: z.record(z.string(), z.unknown()).default({}) });

export const AppActionStep = z.looseObject({ ...Base, kind: z.literal('app-action'), appId: Id, action: z.string(), fields: z.record(z.string(), z.unknown()).default({}) });

export const WaitStep = z.looseObject({
  ...Base,
  kind: z.literal('wait'),
  for: z.object({ amount: z.number().int(), unit: z.enum(['seconds', 'minutes', 'hours', 'days']) }).optional(),
  until: z
    .object({
      at: Instant.optional(),
      weekday: Weekday.optional(),
      time: LocalTime.optional(),
      field: z.object({ name: z.string(), offsetDays: z.number().int() }).optional(),
      appointment: z.object({ offsetMinutes: z.number().int() }).optional(),
      recurring: z
        .object({ every: z.enum(['day', 'week', 'month']), days: z.array(Weekday).min(1).optional(), dayOfMonth: z.number().int().min(1).max(31).optional(), time: LocalTime, closes: LocalTime.optional() })
        .optional(),
    })
    .optional(),
  event: z
    .object({
      kind: z.enum(['reply', 'email-open', 'task-completed', 'appointment-booked', 'user-reply', 'link-click']),
      within: z.object({ amount: z.number().int().positive(), unit: z.enum(['minutes', 'hours', 'days']) }),
      linkId: Id.optional(),
    })
    .optional(),
  advanceWindow: z.object({ days: z.array(Weekday).min(1).optional(), opens: LocalTime, closes: LocalTime }).optional(),
  conditions: z.object({ filter: Filter, within: z.object({ amount: z.number().int().positive(), unit: z.enum(['minutes', 'hours', 'days']) }).optional() }).optional(),
  branches: branches({}).optional(),
});

export const IfElseStep = z.looseObject({ ...Base, kind: z.literal('if-else'), branches: branches({ condition: Filter.optional() }) });

export const GotoStep = z.looseObject({ ...Base, kind: z.literal('goto'), target: Key });

export const SplitStep = z.looseObject({ ...Base, kind: z.literal('split'), branches: branches({ percent: z.number().int().min(0).max(100) }) });

export const AbTestStep = z.looseObject({
  ...Base,
  kind: z.literal('ab-test'),
  goal: z.object({ event: z.enum(['reply', 'click', 'booking']), withinDays: z.number().int().positive() }),
  autoEnd: z.boolean().default(false),
  branches: branches({ percent: z.number().int().min(0).max(100) }),
});

export const RouterStep = z.looseObject({ ...Base, kind: z.literal('router'), value: z.string().min(1), branches: branches({ values: z.array(z.string()).optional() }) });

export const DripStep = z.looseObject({ ...Base, kind: z.literal('drip'), batchSize: z.number().int().positive(), every: z.object({ amount: z.number().int().positive(), unit: z.enum(['minutes', 'hours', 'days']) }) });

export const LoopStep = z.looseObject({ ...Base, kind: z.literal('loop'), over: z.string().optional(), times: z.number().int().positive().optional(), body: Key });

export const GoalStep = z.looseObject({
  ...Base,
  kind: z.literal('goal'),
  condition: z.object({ tag: z.string().optional(), event: z.enum(['booking', 'click', 'reply']).optional() }),
  whenUnmet: z.enum(['wait', 'continue', 'end']),
});

export const FormatterStep = z.looseObject({
  ...Base,
  kind: z.literal('formatter'),
  op: z.string().min(1),
  inputs: z.array(z.string()).min(1),
  options: z.record(z.string(), z.unknown()).default({}),
  output: z.string().min(1),
  writeTo: z.string().optional(),
});

export const CodeStep = z.looseObject({
  ...Base,
  kind: z.literal('code'),
  language: z.literal('javascript'),
  source: z.string().min(1),
  inputs: z.record(z.string(), z.string()).default({}),
  allowHosts: z.array(z.string()).default([]),
  secrets: z.record(z.string(), Id).default({}),
  branches: branches({}).optional(),
});

export const AiStep = z.looseObject({
  ...Base,
  kind: z.literal('ai'),
  task: z.enum(['summarise', 'translate', 'classify', 'extract', 'decide', 'write', 'agent', 'media']),
  model: z.string().optional(),
  prompt: z.string().optional(),
  source: z.string().optional(),
  memory: z.boolean().default(false),
  fields: z.array(z.object({ name: z.string(), type: z.enum(['text', 'number', 'date', 'money']), writeTo: z.string().optional() })).optional(),
  agent: z
    .object({
      liveAgentId: Id.optional(),
      tools: z.array(z.string()).default([]),
      mcpServerIds: z.array(Id).default([]),
      webSearch: z.boolean().default(false),
      skillIds: z.array(Id).default([]),
      maxToolCalls: z.number().int().positive().default(20),
    })
    .optional(),
  media: z.object({ mode: z.enum(['image', 'video', 'describe']), seconds: z.number().int().positive().optional() }).optional(),
  writeTo: z.string().optional(),
  branches: branches({}).optional(),
});

export const Step = z.discriminatedUnion('kind', [
  SendStep, WindowCheckStep, InteractiveStep, CommentReplyStep, CallStep, AiCallStep, VoicemailDropStep, PhoneMenuStep, NotifyStep, TaskStep, TagStep,
  UpdateStep, FindCreateStep, AssignStep, NoteStep, DeleteStep, OpportunityStep, ReviewRequestStep, InvoiceStep, ChargeStep, OfferStep, BadgeStep,
  ChannelAccessStep, AffiliateStep, WebhookStep, WorkflowStep, ApprovalStep, ToolStep, AppActionStep, WaitStep, IfElseStep, GotoStep, SplitStep, AbTestStep,
  RouterStep, LoopStep, GoalStep, FormatterStep, CodeStep, AiStep, FindOpportunityStep, ConversationStep, LogCallStep, DripStep,
]);
export type Step = z.input<typeof Step>;

export const STEP_KINDS = Step.options.map((option) => option.shape.kind.value);

export const Settings = z.object({
  reentry: z.boolean().default(false),
  endOnReply: z.boolean().default(false),
  timeZone: z.union([z.literal('contact'), z.literal('sub-account'), TimeZone]).default('contact'),
  senders: z
    .object({ channelAccountIds: z.record(z.string(), Id).default({}), email: z.string().nullable().default(null), fromName: z.string().nullable().default(null) })
    .default({ channelAccountIds: {}, email: null, fromName: null }),
  quietDates: z.array(LocalDate).default([]),
  continueOnCancel: z.boolean().default(false),
  markAsRead: z.boolean().default(false),
  allowMultipleOpportunities: z.boolean().default(false),
});

export const Definition = z.object({
  format: z.number().int().default(FORMAT),
  triggers: z.array(Trigger).default([]),
  steps: z.array(Step).default([]),
  settings: Settings.default(Settings.parse({})),
});
export type DefinitionIn = z.input<typeof Definition>;

export const Notes = z.object({
  workflow: z.string().nullable(),
  steps: z.record(z.string(), z.string()),
  sticky: z.array(z.object({ id: Id, text: z.string(), nearStepId: Key.nullable() })),
});

export const Binding = z.object({
  key: z.string(),
  kind: z.enum(['channel-account', 'email-sender', 'calendar', 'user', 'credential', 'workflow', 'payment-account', 'pipeline', 'form', 'template', 'other']),
  stepId: Key.nullable(),
  triggerId: Key.nullable(),
  label: z.string(),
  value: Id.nullable(),
});

export const WorkflowStatus = z.enum(['draft', 'published', 'paused', 'unpublished']);

export const VersionSummary = z.object({
  number: z.number().int(),
  publishedAt: Instant,
  publishedBy: PrincipalRef,
  onBehalfOf: Id.nullable(),
  kind: z.enum(['publish', 'rollback', 'ab-test-end', 'shared-push', 'undo']),
  copiedFrom: z.number().int().nullable(),
});

export const Workflow = z.object({
  id: Id,
  name: z.string(),
  type: Purpose,
  subAccountId: Id.nullable(),
  folderId: Id.nullable(),
  folderPath: z.array(z.string()),
  status: WorkflowStatus,
  liveVersion: z.number().int().nullable(),
  hasDraftChanges: z.boolean(),
  revision: z.number().int(),
  draft: Definition,
  bindings: z.array(Binding),
  notes: Notes,
  lastPublished: VersionSummary.nullable(),
  inboundWebhooks: z.array(z.object({ triggerId: Key, url: z.string().nullable() })),
  shared: z.object({ itemId: Id, following: z.boolean(), locked: z.boolean() }).nullable(),
  counts: z.object({ active: z.number().int(), finished: z.number().int() }),
  createdAt: Instant,
  deletedAt: Instant.nullable(),
});

export const Problem = z.object({
  stepId: Key.nullable(),
  triggerId: Key.nullable(),
  path: z.string(),
  message: z.string(),
});

export const WorkflowCreate = contract({
  name: 'workflows.create',
  input: z.object({
    name: z.string().trim().min(1),
    type: Purpose,
    folderId: Id.optional(),
    from: z.union([z.string(), Definition]).optional(),
  }),
  output: Workflow,
  errors: {
    forbidden: 'no create in Workflows; at Account scope (no Sub-account), a Role without create in Workflows at Account level',
    invalid_input:
      'fields[].path "name": empty or only spaces (the message says a workflow needs a name); "type": not marketing or one of the Sub-account\'s informational Purposes (the message lists them); "from.<path>": as workflows.import',
  },
});

export const WorkflowGet = contract({
  name: 'workflows.get',
  input: z.object({ id: Id }),
  output: Workflow.extend({ failureNotify: z.boolean().optional() }),
  errors: { not_found: 'missing, in another Sub-account, or in the trash (use workflows.list with trash)' },
});

export const WorkflowUpdate = contract({
  name: 'workflows.update',
  input: z.object({
    id: Id,
    basedOn: z.number().int().optional(),
    name: z.string().trim().min(1).optional(),
    type: Purpose.optional(),
    definition: Definition.optional(),
    patch: z
      .object({
        steps: z.array(Step).optional(),
        removeSteps: z.array(Key).optional(),
        triggers: z.array(Trigger).optional(),
        removeTriggers: z.array(Key).optional(),
        settings: Settings.partial().optional(),
      })
      .optional(),
    replace: z.object({ find: z.string().min(1), with: z.string() }).optional(),
    bindings: z.record(z.string(), Id).optional(),
  }),
  output: Workflow,
  errors: {
    forbidden: 'no edit in Workflows; a Shared item copy the Account locked (the message says so)',
    invalid_input:
      'fields[].path "definition.steps.<n>.kind": a step kind that does not exist; "definition.steps.<n>.<field>": a value the kind refuses (a tag of only spaces, an empty note, a negative wait, percentages that do not add up to 100, two router branches with one value, more buttons than the Channel shows, an unreviewed MCP server, a tool closed to workflows such as contacts.erase); "definition.triggers.<n>.kind": an unknown trigger; "definition.triggers.<n>.options.<field>": an empty phrase, a weekly schedule with no days, a negative duration, a non-date field for a date trigger; "definition.settings.timeZone": not a named zone; "patch.steps.<id>": changed by someone else since basedOn (the message quotes their version); "basedOn": the draft changed since',
    not_found: 'the workflow, or a Channel account, Calendar, User or other id a step names, is missing or in another Sub-account',
  },
});

export const WorkflowValidate = contract({
  name: 'workflows.validate',
  input: z.object({ id: Id }),
  output: z.object({ problems: z.array(Problem) }),
  errors: {},
});

export const WorkflowPublish = contract({
  name: 'workflows.publish',
  input: z.object({ id: Id }),
  output: z.object({ workflow: Workflow, version: VersionSummary }),
  errors: {
    forbidden:
      'no publish in Workflows; or a step needs a right the publisher\'s Role lacks (fields[].path "steps.<id>", the message names the right, such as delete in Contacts or send in Conversations)',
    invalid_input:
      'the draft has problems: one fields[] entry per problem, at "steps.<id>", "triggers.<id>" (a filter naming a deleted field, pipeline, Calendar, form question, template, product, course, label or tag; a disconnected account) or "bindings.<key>" (a binding not chosen); a loop with no wait; a step that adds Records to its own workflow with no wait before it; a step that needs a Record the trigger does not give; a comment step without a comment trigger; a type mismatch in a condition or tool input',
    not_found: 'a step names a Channel account or other object of another Sub-account, exactly as for one that does not exist (fields[].path "steps.<id>")',
    approval_required: 'an internal assistant (Connected assistant, in-app assistant): the approval names the trigger, the messages it sends and the cost per Enrollment',
  },
});

export const DraftDiscard = contract({
  name: 'workflows.drafts.discard',
  input: z.object({ id: Id }),
  output: Workflow,
  errors: { forbidden: 'no edit in Workflows', invalid_input: 'fields[].path "id": the draft has no changes from the live version, or the workflow was never published (the message says there is nothing to discard)' },
});

export const Version = VersionSummary.extend({
  workflowId: Id,
  definition: Definition,
  pins: z.array(z.object({ kind: z.string(), id: Id, version: z.number().int() })),
  contracts: z.record(z.string(), z.number().int()).optional(),
});

export const VersionList = contract({
  name: 'workflows.versions.list',
  input: z.object({ workflowId: Id }),
  output: z.object({ versions: z.array(VersionSummary), live: z.number().int().nullable() }),
  errors: { forbidden: 'no view in Workflows' },
});

export const VersionGet = contract({
  name: 'workflows.versions.get',
  input: z.object({ workflowId: Id, number: z.coerce.number().int() }),
  output: Version,
  errors: { invalid_input: 'fields[].path "number": no such version (the message names it)' },
});

const StepChange = z.object({ stepId: Key, kind: z.string() });
export const VersionCompare = contract({
  name: 'workflows.versions.compare',
  input: z.object({ workflowId: Id, from: z.coerce.number().int(), to: z.coerce.number().int() }),
  output: z.object({
    from: VersionSummary,
    to: VersionSummary,
    added: z.array(StepChange),
    removed: z.array(StepChange),
    changed: z.array(StepChange.extend({ fields: z.array(z.string()) })),
  }),
  errors: { invalid_input: 'fields[].path "from" or "to": no such version' },
});

export const VersionRestore = contract({
  name: 'workflows.versions.restore',
  input: z.object({ workflowId: Id, number: z.number().int(), confirm: z.boolean().default(false) }),
  output: Workflow,
  errors: {
    forbidden: 'no edit in Workflows',
    invalid_input: 'fields[].path "number": no such version (the message names it); "confirm": the draft has unpublished changes that would be replaced',
  },
});

export const Rollback = contract({
  name: 'workflows.rollback',
  input: z.object({ workflowId: Id, number: z.number().int() }),
  output: z.object({ workflow: Workflow, version: VersionSummary }),
  errors: {
    forbidden: 'no edit in Workflows',
    invalid_input: 'fields[].path "number": no such version, or it is already live (the message says so)',
    approval_required: 'an internal assistant, as for workflows.publish',
  },
});

const ById = z.object({ id: Id });
export const Pause = contract({
  name: 'workflows.pause',
  input: ById,
  output: Workflow,
  errors: { forbidden: 'no edit in Workflows', invalid_input: 'fields[].path "id": not published (the message says only a published workflow can be paused), or already paused' },
});
export const Resume = contract({ name: 'workflows.resume', input: ById, output: Workflow, errors: { forbidden: 'no edit in Workflows', invalid_input: 'fields[].path "id": not paused' } });
export const Unpublish = contract({ name: 'workflows.unpublish', input: ById, output: Workflow, errors: { forbidden: 'no edit in Workflows', invalid_input: 'fields[].path "id": not published' } });

export const Folder = z.object({ id: Id, name: z.string(), parentId: Id.nullable(), path: z.array(z.string()) });
export const FolderCreate = contract({
  name: 'workflows.folders.create',
  input: z.object({ name: z.string().trim().min(1), parentId: Id.optional() }),
  output: Folder,
  errors: { forbidden: 'no edit in Workflows', invalid_input: 'fields[].path "name": the name is taken in that folder, in any letter case (the message names it)' },
});
export const FolderUpdate = contract({
  name: 'workflows.folders.update',
  input: z.object({ id: Id, name: z.string().trim().min(1).optional(), parentId: Id.nullable().optional() }),
  output: Folder,
  errors: { forbidden: 'no edit in Workflows', invalid_input: 'fields[].path "parentId": the folder itself or one inside it (the message says a folder cannot go inside itself); "name": taken in that folder' },
});
export const FolderDelete = contract({
  name: 'workflows.folders.delete',
  input: ById,
  output: z.object({ id: Id, movedWorkflows: z.array(Id), movedFolders: z.array(Id) }),
  errors: { forbidden: 'no edit in Workflows' },
});
export const Move = contract({
  name: 'workflows.move',
  input: z.object({ ids: z.array(Id).min(1), folderId: Id.nullable() }),
  output: z.object({ results: z.array(ItemResult) }),
  errors: { forbidden: 'no edit in Workflows', not_found: 'the folder is missing or in another Sub-account' },
});

export const NotesUpdate = contract({
  name: 'workflows.notes.update',
  input: z.object({
    workflowId: Id,
    workflow: z.string().nullable().optional(),
    steps: z.record(z.string(), z.string().nullable()).optional(),
    sticky: z.array(z.object({ id: Id.optional(), text: z.string(), nearStepId: Key.nullable() })).optional(),
  }),
  output: Notes,
  errors: { forbidden: 'no edit in Workflows', invalid_input: 'fields[].path at the note: longer than 5,000 characters (the message gives the limit)' },
});

export const Copy = contract({
  name: 'workflows.copy',
  input: z.object({ id: Id, toSubAccountId: Id.optional(), name: z.string().optional() }),
  output: Workflow,
  errors: {
    forbidden: 'no create in Workflows (in the target Sub-account)',
    invalid_input: 'fields[].path "id": in the trash (the message says to restore it first)',
    not_found: 'the target Sub-account is outside the caller\'s reach, exactly as for one that does not exist',
  },
});

export const StepsCopy = contract({
  name: 'workflows.steps.copy',
  input: z.object({ fromId: Id, stepIds: z.array(Key).min(1), toId: Id, afterStepId: Key.nullable() }),
  output: Workflow,
  errors: { forbidden: 'no edit in Workflows', invalid_input: 'fields[].path "stepIds.<n>" or "afterStepId": no such step' },
});

export const WorkflowSummary = Workflow.pick({ id: true, name: true, type: true, status: true, folderId: true, folderPath: true, liveVersion: true, lastPublished: true, counts: true, createdAt: true, deletedAt: true }).extend({
  triggers: z.array(z.object({ id: Key, kind: z.string() })),
  updatedAt: Instant,
  updatedBy: PrincipalRef.nullable(),
  deletedBy: PrincipalRef.nullable(),
});

export const WorkflowList = contract({
  name: 'workflows.list',
  input: PageInput.extend({
    q: z.string().optional(),
    status: listParam(WorkflowStatus).optional(),
    folderId: Id.optional(),
    topLevel: z.boolean().optional(),
    triggerKind: z.string().optional(),
    stepKind: listParam(z.string()).optional(),
    updatedBy: Id.optional(),
    createdFrom: Instant.optional(),
    createdTo: Instant.optional(),
    templateId: Id.optional(),
    trash: z.boolean().optional(),
  }),
  output: page('workflows', WorkflowSummary).extend({ count: z.number().int() }),
  errors: { forbidden: 'no view in Workflows', not_found: 'the folder is missing or in another Sub-account' },
});

export const Bulk = contract({
  name: 'workflows.bulk',
  input: z.object({ ids: z.array(Id).min(1), action: z.enum(['move', 'pause', 'publish', 'draft', 'delete']), folderId: Id.nullable().optional() }),
  output: z.object({ results: z.array(ItemResult.extend({ problems: z.array(Problem).default([]) })) }),
  errors: { forbidden: 'no edit (or delete, or publish) in Workflows', approval_required: 'an internal assistant deleting more than 20' },
});

export const WorkflowDelete = contract({
  name: 'workflows.delete',
  input: z.object({ id: Id, confirm: z.boolean().default(false) }),
  output: Workflow,
  errors: {
    forbidden: 'no delete in Workflows',
    invalid_input: 'fields[].path "id": already in the trash (the message says so); "confirm": it has active Enrollments (the message gives their number)',
  },
});

export const WorkflowRestore = contract({
  name: 'workflows.restore',
  input: ById,
  output: Workflow,
  errors: { forbidden: 'no delete in Workflows', not_found: 'not in this Sub-account\'s trash' },
});

export const LogEntry = z.object({
  stepId: Key.nullable(),
  at: Instant,
  outcome: z.enum(['started', 'done', 'skipped', 'waiting', 'branched', 'stopped', 'failed', 'switched-off', 'ended', 'paused', 'resumed']),
  branch: Key.nullable(),
  reason: z.string().nullable(),
  input: z.unknown(),
  output: z.unknown(),
  messageId: Id.nullable(),
  contract: z.number().int().nullable().optional(),
  printed: z.array(z.string()).optional(),
});

export const StartedBy = z.object({
  kind: z.enum(['trigger', 'user', 'app', 'workflow', 'live-ai-agent', 'connected-assistant', 'shared-item', 'schedule', 'test']),
  principal: PrincipalRef.nullable(),
  triggerId: Key.nullable(),
  eventId: z.string().nullable(),
  workflowId: Id.nullable(),
});

export const Enrollment = z.object({
  id: Id,
  workflowId: Id,
  workflowName: z.string(),
  version: z.number().int(),
  record: RecordRef.nullable(),
  status: z.enum(['active', 'finished', 'ended']),
  currentStepId: Key.nullable(),
  waitingOn: z
    .object({
      kind: z.enum(['wait', 'event', 'send-window', 'paused', 'problem', 'approval', 'provider']),
      until: Instant.nullable(),
      reason: z.string(),
      requestId: Id.nullable(),
    })
    .nullable(),
  startedBy: StartedBy,
  startedAt: Instant,
  endedAt: Instant.nullable(),
  endReason: z.string().nullable(),
  endedBy: PrincipalRef.nullable(),
  test: z.boolean(),
});

export const EnrollmentDetail = Enrollment.extend({ log: z.array(LogEntry) });

export const Enrol = contract({
  name: 'workflows.enrol',
  input: z.object({ workflowId: Id, recordIds: z.array(Id).min(1) }),
  output: z.object({
    enrolled: z.array(Id),
    skipped: z.array(z.object({ recordId: Id, reason: z.string() })),
    enrollments: z.array(Enrollment),
  }),
  errors: {
    forbidden: 'no edit in Workflows; a Live AI agent enrolling into a workflow its author did not pick, or anyone but the Contact it talks to',
    invalid_input:
      'fields[].path "workflowId": not published, or paused (the message says which); "recordIds.<n>": the workflow does not allow re-entry and the Record finished it (the message says so). A Record already active is skipped with the reason "already active"',
    not_found: 'a Record the caller may not see or in another Sub-account, exactly as for one that does not exist',
    approval_required: 'an internal agent enrolling many Records in a workflow that sends (a bulk send)',
  },
});

export const EnrollmentList = contract({
  name: 'workflows.enrollments.list',
  input: PageInput.extend({
    workflowId: Id.optional(),
    recordId: Id.optional(),
    status: listParam(z.enum(['active', 'finished', 'ended'])).optional(),
    version: z.coerce.number().int().optional(),
    stepId: Key.optional(),
    outcome: z.string().optional(),
    from: Instant.optional(),
    to: Instant.optional(),
  }),
  output: page('enrollments', Enrollment.extend({ nextRunAt: Instant.nullable(), step: LogEntry.nullable().optional() })),
  errors: {
    forbidden: 'no view in Workflows',
    invalid_input: 'fields[].path "from": after "to" (the message names the date filter)',
    not_found: 'the workflow or Record is missing, hidden from the caller, or in another Sub-account',
  },
});

export const EnrollmentGet = contract({
  name: 'workflows.enrollments.get',
  input: ById,
  output: EnrollmentDetail.extend({ nextRunAt: Instant.nullable() }),
  errors: { forbidden: 'no view in Workflows', not_found: 'missing, in another Sub-account, or about a Record the caller may not see' },
});

export const EnrollmentRemove = contract({
  name: 'workflows.enrollments.remove',
  input: z.object({ ids: z.array(Id).min(1) }),
  output: z.object({ results: z.array(ItemResult) }),
  errors: { forbidden: 'no edit in Workflows' },
});

export const EnrollmentMove = contract({
  name: 'workflows.enrollments.move',
  input: z.object({ id: Id, stepId: Key }),
  output: Enrollment,
  errors: {
    forbidden: 'no edit in Workflows',
    not_found: 'missing, in another Sub-account, a test run, or about a Record the caller may not see',
    invalid_input: 'fields[].path "id": the Enrollment has ended; "stepId": the version it runs has no such step, or it is already at it',
    operation_in_progress: 'a step of the Enrollment is running right now; try again in a few seconds',
  },
});

export const ScheduledPause = z.object({
  id: Id,
  name: z.string(),
  from: Instant,
  to: Instant,
  yearly: z.boolean(),
  timeZone: z.string(),
  workflowIds: z.array(Id),
  active: z.boolean(),
  pausedWorkflowIds: z.array(Id),
});

export const ScheduledPausesList = contract({
  name: 'workflows.scheduled-pauses.list',
  input: z.object({}),
  output: z.object({ pauses: z.array(ScheduledPause), most: z.number().int() }),
  errors: { forbidden: 'no view in Workflows' },
});

export const ScheduledPausesUpdate = contract({
  name: 'workflows.scheduled-pauses.update',
  input: z.object({
    pauses: z
      .array(z.object({ id: Id.optional(), name: z.string().optional(), from: Instant, to: Instant, yearly: z.boolean().optional(), timeZone: TimeZone.optional(), workflowIds: z.array(Id).min(1) }))
      .max(15),
  }),
  output: z.object({ pauses: z.array(ScheduledPause), most: z.number().int() }),
  errors: {
    forbidden: 'no manage-settings in Workflows',
    invalid_input:
      'fields[].path "pauses": more than 15, or two with one id; "pauses.<n>.to": it ends before it starts, a yearly one lasts a year or more, or a new one is already over; "pauses.<n>.workflowIds": a workflow not found here, or one also in an overlapping pause; "pauses.<n>.id": not found',
  },
});

export const EnrollmentRetry = contract({
  name: 'workflows.enrollments.retry',
  input: z.object({ ids: z.array(Id).optional(), workflowId: Id.optional(), stepId: Key.optional() }),
  output: z.object({ results: z.array(ItemResult) }),
  errors: { forbidden: 'no edit in Workflows', invalid_input: 'fields[].path "ids": nothing waits on a problem (the message says there is nothing to retry)' },
});

export const LogFilter = z.object({
  workflowId: Id,
  enrollmentId: Id.optional(),
  stepId: Key.optional(),
  outcome: listParam(LogEntry.shape.outcome).optional(),
  recordId: Id.optional(),
  from: Instant.optional(),
  to: Instant.optional(),
});

export const LogsList = contract({
  name: 'workflows.logs.list',
  input: PageInput.extend(LogFilter.shape),
  output: page('entries', LogEntry.extend({ enrollmentId: Id, record: RecordRef.nullable(), recordName: z.string().nullable() })),
  errors: {
    forbidden: 'no view in Workflows',
    invalid_input: 'fields[].path "from": after "to"',
    not_found: 'the workflow or Record is missing, hidden from the caller, or in another Sub-account',
  },
});

export const LogsExport = contract({
  name: 'workflows.logs.export',
  input: LogFilter,
  output: z.object({ fileName: z.string(), csv: z.string(), count: z.number().int(), truncated: z.boolean() }),
  errors: { forbidden: 'no export in Workflows', approval_required: 'an internal agent: every export is a disclosure', not_found: 'the workflow or Record is missing or hidden from the caller' },
});

export const WorkflowProblem = z.object({
  id: Id,
  workflowId: Id,
  stepId: Key.nullable(),
  message: z.string(),
  fix: z.string(),
  waiting: z.number().int(),
  lastAt: Instant.nullable().optional(),
});

export const ProblemList = contract({
  name: 'workflows.problems.list',
  input: z.object({ workflowId: Id.optional() }),
  output: z.object({ problems: z.array(WorkflowProblem) }),
  errors: {},
});

export const FailureNotificationsSet = contract({
  name: 'workflows.failure-notifications.set',
  input: z.object({ id: Id, notify: z.boolean() }),
  output: z.object({ workflowId: Id, notify: z.boolean() }),
  errors: { not_found: "the workflow is missing or another Sub-account's", invalid_input: 'chosen at Account level, or by anyone but a User for themselves' },
});

export const ErrorNotifications = z.object({ enabled: z.boolean(), admins: z.boolean(), userIds: z.array(Id) });

export const ErrorNotificationsGet = contract({ name: 'workflows.error-notifications.get', input: z.object({}), output: ErrorNotifications, errors: { forbidden: 'no view in Workflows' } });

export const ErrorNotificationsSet = contract({
  name: 'workflows.error-notifications.set',
  input: z.object({ enabled: z.boolean().optional(), admins: z.boolean().optional(), userIds: z.array(Id).optional() }),
  output: ErrorNotifications,
  errors: { forbidden: 'no manage settings in Workflows', invalid_input: 'fields[].path "userIds.<n>": not a User of this Sub-account' },
});

export const StatsGet = contract({
  name: 'workflows.stats.get',
  input: z.object({ workflowId: Id, from: Instant.optional(), to: Instant.optional(), version: z.coerce.number().int().optional() }),
  output: z.object({
    triggers: z.array(z.object({ id: Key, kind: z.string(), description: z.string(), enrolled: z.number().int() })),
    steps: z.array(z.object({ stepId: Key, entered: z.number().int(), waiting: z.number().int(), done: z.number().int(), skipped: z.number().int(), stopped: z.number().int() })),
    totals: z.object({ enrolled: z.number().int(), active: z.number().int(), finished: z.number().int(), ended: z.number().int() }),
    tests: z.array(z.object({ stepId: Key, paths: z.array(z.object({ branch: Key, count: z.number().int(), goalRate: z.number(), confidence: z.number() })), winner: Key.nullable() })),
  }),
  errors: { forbidden: 'no view in Workflows', invalid_input: 'fields[].path "version": no such version (the message names it)' },
});

export const MessagesStats = contract({
  name: 'workflows.messages.stats',
  input: z.object({ workflowIds: listParam(Id), from: Instant.optional(), to: Instant.optional() }),
  output: z.object({
    workflows: z.array(
      z.object({
        workflowId: Id,
        email: z.object({ sent: z.number().int(), delivered: z.number().int(), opened: z.number().int().nullable(), clicked: z.number().int().nullable(), replied: z.number().int(), bounced: z.number().int(), failed: z.number().int() }).nullable(),
        sms: z.object({ sent: z.number().int(), delivered: z.number().int(), clicked: z.number().int().nullable(), failed: z.number().int() }).nullable(),
      }),
    ),
  }),
  errors: { forbidden: 'no view in Workflows', not_found: 'a workflow missing or in another Sub-account', invalid_input: 'fields[].path "workflowIds": none or more than 50' },
});

export const AbTestEnd = contract({
  name: 'workflows.ab-tests.end',
  input: z.object({ workflowId: Id, stepId: Key, winner: Key }),
  output: z.object({ workflow: Workflow, version: VersionSummary }),
  errors: {
    forbidden: 'no publish in Workflows',
    invalid_input: 'fields[].path "stepId": nobody has reached the test yet (the message says there are no results)',
    approval_required: 'an internal assistant: it publishes a version',
  },
});

export const Use = z.object({ workflowId: Id, workflowName: z.string(), stepId: Key.nullable(), triggerId: Key.nullable() });

export const MapGet = contract({
  name: 'workflows.map.get',
  input: z.object({}),
  output: z.object({
    workflows: z.array(z.object({ id: Id, name: z.string(), status: WorkflowStatus, failing: z.boolean() })),
    links: z.array(z.object({ fromId: Id, toId: Id, stepId: Key })),
    uses: z.array(Use.extend({ kind: z.enum(['tag', 'form', 'calendar', 'template', 'field', 'smart-list', 'workflow']), ref: z.string() })),
  }),
  errors: { forbidden: 'no view in Workflows' },
});

export const UsageFind = contract({
  name: 'workflows.usage.find',
  input: z.object({ kind: z.enum(['tag', 'form', 'calendar', 'template', 'field', 'smart-list', 'workflow']), ref: z.string() }),
  output: z.object({ uses: z.array(Use) }),
  errors: { not_found: 'no tag, form, Calendar, template, field, smart list or workflow with that id here' },
});

export const Export = contract({
  name: 'workflows.export',
  input: ById,
  output: z.object({ fileName: z.string(), file: z.string(), format: z.number().int() }),
  errors: { forbidden: 'no export in Workflows', not_found: 'missing or in another Sub-account' },
});

export const Import = contract({
  name: 'workflows.import',
  input: z.object({ file: z.string().min(1), name: z.string().optional(), folderId: Id.optional() }),
  output: Workflow,
  errors: {
    forbidden: 'no create in Workflows',
    invalid_input: 'fields[].path "file.format": a newer format (the message lists the versions the server reads); "file.steps.<n>.<field>": a step that breaks the format (such as no kind); "file": not JSON',
  },
});

export const TestStepResult = z.object({
  stepId: Key,
  outcome: LogEntry.shape.outcome,
  branch: Key.nullable(),
  reason: z.string().nullable(),
  reads: z.unknown(),
  changes: z.array(z.object({ tool: z.string(), input: z.unknown() })),
  sends: z.array(z.object({ channel: ChannelKind, to: z.string(), body: z.string() })),
  output: z.unknown(),
});

export const TestRun = z.object({
  id: Id,
  workflowId: Id,
  recordId: Id,
  real: z.boolean(),
  status: z.enum(['running', 'finished', 'waiting']),
  steps: z.array(TestStepResult),
});

export const TestStart = contract({
  name: 'workflows.test.start',
  input: z.object({
    workflowId: Id,
    recordId: Id,
    eventId: z.string().optional(),
    sample: z.record(z.string(), z.unknown()).optional(),
    real: z.boolean().default(false),
    skipWaits: z.boolean().default(false),
    live: z.boolean().default(false),
  }),
  output: TestRun,
  errors: { forbidden: 'no edit in Workflows', invalid_input: 'fields[].path "recordId": in the trash (the message says so)' },
});

export const TestGet = contract({ name: 'workflows.test.get', input: ById, output: TestRun, errors: {} });

export const TestStep = contract({
  name: 'workflows.test.step',
  input: z.object({
    workflowId: Id,
    stepId: Key,
    recordId: Id.optional(),
    eventId: z.string().optional(),
    values: z.record(z.string(), z.unknown()).optional(),
    confirm: z.boolean().default(false),
  }),
  output: z.object({ input: z.unknown(), output: z.unknown(), error: z.string().nullable(), cost: Money.nullable(), printed: z.array(z.string()).optional() }),
  errors: {
    forbidden: 'no edit in Workflows',
    invalid_input: 'fields[].path "confirm": the step sends or charges (the message says what it would do to whom); "stepId": no such step',
  },
});

export const TriggerKind = z.object({
  kind: z.string(),
  module: z.string(),
  description: z.string(),
  facts: z.array(z.object({ name: z.string(), type: z.string() })),
  options: z.array(z.object({ name: z.string(), type: z.string(), required: z.boolean() })),
  noRecord: z.boolean(),
});

export const TriggersList = contract({
  name: 'workflows.triggers.list',
  input: z.object({ kinds: z.array(z.string()).max(20).optional() }),
  output: z.object({ catalogueVersion: z.string(), triggers: z.array(TriggerKind.partial({ module: true, facts: true, options: true, noRecord: true })) }),
  errors: {},
});

export const ToolsList = contract({
  name: 'workflows.tools.list',
  input: z.object({ q: z.string().optional(), names: z.array(z.string()).max(20).optional() }),
  output: z.object({ tools: z.array(z.object({ name: z.string(), description: z.string(), input: z.unknown().optional() })) }),
  errors: {},
});

export const InboundRotate = contract({
  name: 'workflows.inbound-webhooks.rotate',
  input: z.object({ workflowId: Id, triggerId: Key }),
  output: z.object({ url: z.string(), secret: z.string().nullable() }),
  errors: { forbidden: 'no edit in Workflows', invalid_input: 'fields[].path "triggerId": not an inbound webhook trigger' },
});

export const SIGNATURE_HEADER = 'x-mados-signature';

export const CredentialCreate = contract({
  name: 'workflows.credentials.create',
  input: z.object({
    name: z.string().trim().min(1),
    kind: z.enum(['bearer', 'basic', 'header', 'oauth2']),
    secret: z.string().min(1),
    refresh: z.object({ url: z.string().url(), token: z.string() }).optional(),
    expiresAt: Instant.optional(),
  }),
  output: z.object({ id: Id, name: z.string(), kind: z.string(), createdAt: Instant }),
  errors: { forbidden: 'no edit in Workflows' },
});

export const CODE_USAGE_ITEM = 'code.run';

export const CodeRun = contract({
  name: 'workflows.code.run',
  input: z.object({ workflowId: Id, stepId: Key, inputs: z.record(z.string(), z.unknown()) }),
  output: z.object({ outputs: z.record(z.string(), z.unknown()).nullable(), error: z.string().nullable(), cost: Money }),
  errors: {
    forbidden: 'only the workflow principal of that step runs it (a person, an App or an assistant calling it is refused)',
    not_found: "the workflow or step is in another Sub-account, exactly as for one that does not exist",
  },
});

export const AppStepsRegister = contract({
  name: 'apps.workflow-steps.register',
  input: z.object({
    triggers: z.array(z.object({ key: z.string(), name: z.string(), facts: z.array(z.string()) })).default([]),
    actions: z.array(z.object({ key: z.string(), name: z.string(), url: z.string().url(), fields: z.array(z.string()) })).default([]),
    event: z.object({ key: z.string(), recordId: Id, facts: z.record(z.string(), z.unknown()) }).optional(),
  }),
  output: z.object({ appId: Id, triggers: z.array(z.string()), actions: z.array(z.string()), enrolled: z.array(Id) }),
  errors: { forbidden: 'not an App, or an App without the workflows scope', not_found: 'the Record is in another Sub-account' },
});

export const ApprovalRequest = z.object({
  id: Id,
  workflowId: Id,
  enrollmentId: Id,
  status: z.enum(['waiting', 'approved', 'rejected', 'expired']),
  approverIds: z.array(Id),
  subject: z.string(),
  decidedBy: PrincipalRef.nullable(),
  comment: z.string().nullable(),
});

export const ApprovalRequestFile = contract({
  name: 'workflows.approvals.request',
  input: z.object({ enrollmentId: Id, stepId: Key }),
  output: ApprovalRequest,
  errors: { forbidden: 'only the workflow principal of that step files it' },
});

export const ApprovalStepDecide = contract({
  name: 'workflows.approvals.decide',
  input: z.object({ id: Id, decision: z.enum(['approve', 'reject']), comment: z.string().optional() }),
  output: ApprovalRequest,
  errors: { forbidden: 'not a named approver, or any agent (assistants can never approve)', invalid_input: 'fields[].path "id": already decided or expired' },
});

export const SendWindow = z.object({
  purpose: Purpose,
  window: z.object({ opens: LocalTime, closes: LocalTime }).nullable(),
  lockedByAccount: z.boolean(),
});

export const AppStepsList = contract({
  name: 'workflows.app-steps.list',
  input: z.object({}),
  output: z.object({
    apps: z.array(
      z.object({
        appId: z.string(),
        name: z.string(),
        triggers: z.array(z.object({ key: z.string(), name: z.string(), facts: z.array(z.string()) })),
        actions: z.array(z.object({ key: z.string(), name: z.string(), fields: z.array(z.string()) })),
      }),
    ),
  }),
  errors: { forbidden: 'no view in Workflows' },
});

export const CredentialsList = contract({
  name: 'workflows.credentials.list',
  input: z.object({}),
  output: z.object({ credentials: z.array(z.object({ id: Id, name: z.string(), kind: z.string(), createdAt: Instant, expiresAt: Instant.nullable() })) }),
  errors: { forbidden: 'no view in Workflows' },
});

export const SendWindowsGet = contract({
  name: 'workflows.send-windows.get',
  input: z.object({}),
  output: z.object({ windows: z.array(SendWindow) }),
  errors: {},
});

export const SendWindowsUpdate = contract({
  name: 'workflows.send-windows.update',
  input: z.object({
    purpose: Purpose,
    window: z.object({ opens: LocalTime, closes: LocalTime }).nullable().optional(),
    lock: z.boolean().optional(),
  }),
  output: z.object({ windows: z.array(SendWindow) }),
  errors: {
    forbidden: 'no manage settings in Workflows; a Sub-account changing what the Account locked (the message says the Account set it)',
    invalid_input: 'fields[].path "window.closes": before "window.opens" (both fields are named)',
  },
});

export const NEEDS_ATTENTION = 'needs-attention.list';

export const WORKFLOWS_CONTRACTS = [
  WorkflowCreate, WorkflowGet, WorkflowUpdate, WorkflowValidate, WorkflowPublish, DraftDiscard, VersionList, VersionGet, VersionCompare,
  VersionRestore, Rollback, Pause, Resume, Unpublish, FolderCreate, FolderUpdate, FolderDelete, Move, NotesUpdate, Copy, StepsCopy,
  WorkflowList, Bulk, WorkflowDelete, WorkflowRestore, Enrol, EnrollmentList, EnrollmentGet, EnrollmentRemove, EnrollmentRetry, LogsList, LogsExport,
  ProblemList, FailureNotificationsSet, ErrorNotificationsGet, ErrorNotificationsSet, StatsGet, MessagesStats, AbTestEnd, MapGet, UsageFind, Export, Import, TestStart, TestGet, TestStep, TriggersList, ToolsList, InboundRotate,
  CredentialCreate, CodeRun, AppStepsRegister, ApprovalRequestFile, ApprovalStepDecide, SendWindowsGet, SendWindowsUpdate, AppStepsList, CredentialsList,
];

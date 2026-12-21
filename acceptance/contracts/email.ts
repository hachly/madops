// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { EmailAddress, Id, Instant, Money, PageInput, Purpose, page } from './shared-stage3.ts';
import { contract, listParam, z } from './shared.ts';

export const DnsRecord = z.object({
  kind: z.enum(['spf', 'dkim', 'dmarc', 'mx']),
  host: z.string(),
  type: z.enum(['TXT', 'CNAME', 'MX']),
  value: z.string(),
  status: z.enum(['pending', 'verified', 'missing', 'wrong']),
  problem: z.string().nullable(),
});

export const Sender = z.object({
  id: Id,
  address: EmailAddress,
  displayName: z.string(),
  replyTo: EmailAddress.nullable(),
  photoUrl: z.string().nullable(),
  domainId: Id.nullable(),
  ready: z.boolean(),
  isSubAccountDefault: z.boolean(),
  isMyDefault: z.boolean(),
  forwardingAddress: EmailAddress.nullable(),
});

export const WarmUp = z.object({
  day: z.number().int().positive(),
  dailyLimit: z.number().int().nonnegative(),
  usedToday: z.number().int().nonnegative(),
  remainingToday: z.number().int().nonnegative(),
  schedule: z.array(z.object({ day: z.number().int().positive(), limit: z.number().int().nonnegative() })),
});

export const Domain = z.object({
  id: Id,
  domain: z.string(),
  replyDomain: z.string(),
  status: z.enum(['pending', 'verified', 'failing']),
  canSend: z.boolean(),
  statusReason: z.string().nullable(),
  records: z.array(DnsRecord),
  senders: z.array(Sender),
  warmUp: WarmUp.nullable(),
  checkedAt: Instant.nullable(),
  createdAt: Instant,
  deletedAt: Instant.nullable(),
});

export const DomainCreate = contract({
  name: 'email-domains.create',
  input: z.object({ domain: z.string().trim().min(3) }),
  output: Domain,
  errors: { forbidden: 'no manage-settings in Email', invalid_input: 'fields[].path "domain": not a domain name, or already added in this Sub-account (the message names it)' },
});

export const DomainVerify = contract({
  name: 'email-domains.verify',
  input: z.object({ id: Id }),
  output: Domain,
  errors: { forbidden: 'no manage-settings in Email' },
});

export const DomainWarmUpSet = contract({
  name: 'email-domains.warm-up.set',
  input: z.object({ id: Id, dailyLimit: z.number().int().nonnegative().nullable() }),
  output: Domain,
  errors: {
    not_found: 'missing, deleted, or in another Sub-account',
    forbidden: 'no manage-settings in Email',
    invalid_input: 'fields[].path "dailyLimit": above today\'s scheduled limit (the message says warm-up limits cannot be raised by hand), or the domain has finished warming up',
  },
});

export const DomainGet = contract({
  name: 'email-domains.get',
  input: z.union([z.object({ id: Id }), z.object({ domain: z.string().min(3) })]),
  output: Domain,
  errors: { not_found: 'missing, deleted, or in another Sub-account', forbidden: 'no view in Email' },
});

export const DomainDelete = contract({
  name: 'email-domains.delete',
  input: z.object({ id: Id }),
  output: Domain,
  errors: { forbidden: 'no manage-settings in Email', invalid_input: 'fields[].path "id": a scheduled Campaign or a live workflow sends from it (the message names them)' },
});

export const SenderCreate = contract({
  name: 'email-senders.create',
  input: z.object({
    address: z.string(),
    displayName: z.string().trim().min(1),
    replyTo: z.string().optional(),
    photo: z.object({ fileName: z.string(), contentType: z.string(), contentBase64: z.string() }).optional(),
  }),
  output: Sender,
  errors: {
    forbidden: 'no manage-settings in Email',
    invalid_input: 'fields[].path "address": not an email address, taken, or on a domain this Sub-account has not verified (the message says the domain must be verified first)',
  },
});

export const SenderUpdate = contract({
  name: 'email-senders.update',
  input: z.object({
    id: Id,
    displayName: z.string().trim().min(1).optional(),
    replyTo: z.string().nullable().optional(),
    default: z.enum(['mine', 'sub-account']).optional(),
  }),
  output: Sender,
  errors: { forbidden: 'changing anything but the caller\'s own default without manage-settings in Email', not_found: 'missing or in another Sub-account' },
});

export const SenderDelete = contract({ name: 'email-senders.delete', input: z.object({ id: Id }), output: Sender, errors: { forbidden: 'no manage-settings in Email' } });

export const ReplySettings = z.object({
  forwardCopyTo: EmailAddress.nullable(),
  replyDomains: z.array(z.object({ domainId: Id, replyDomain: z.string() })),
  neutralReplyDomain: z.string(),
});

export const ReplySettingsUpdate = contract({
  name: 'email-reply-settings.update',
  input: z.object({ forwardCopyTo: z.string().nullable() }),
  output: ReplySettings,
  errors: { forbidden: 'no manage-settings in Email', invalid_input: 'fields[].path "forwardCopyTo": not an email address' },
});

export const BounceKind = z.enum([
  'mailbox-does-not-exist',
  'permanent-other',
  'unsubscribed-recipient',
  'tenant-suppressed',
  'validation-suppressed',
  'already-suppressed',
  'temporary',
]);

export const EmailStatus = z.enum(['queued', 'sent', 'delivered', 'bounced', 'complained', 'blocked', 'held', 'failed']);

export const EmailRecord = z.object({
  id: Id,
  messageId: Id.nullable(),
  contactId: Id.nullable(),
  from: EmailAddress,
  to: z.array(EmailAddress),
  subject: z.string(),
  purpose: Purpose,
  topic: z.string().nullable(),
  status: EmailStatus,
  blockReason: z.enum(['consent', 'unsubscribed', 'suppressed', 'wallet-empty', 'invalid-address', 'health-paused', 'warm-up']).nullable(),
  statusDetail: z.string().nullable(),
  replyTo: EmailAddress.nullable(),
  providerId: z.string().nullable(),
  via: z.enum(['ours', 'mailbox', 'own-provider']),
  test: z.boolean(),
  sentAt: Instant.nullable(),
  dueAt: Instant.nullable(),
  deliveredAt: Instant.nullable(),
  openedAt: Instant.nullable(),
  clickedAt: Instant.nullable(),
  bounce: z.object({ kind: BounceKind, at: Instant }).nullable(),
  validation: z.object({ result: z.enum(['valid', 'invalid', 'risky', 'unknown']), checkedAt: Instant }).nullable(),
});

export const EmailSend = contract({
  name: 'email.send',
  input: z.object({
    to: z.string(),
    contactId: Id.optional(),
    messageId: Id.optional(),
    from: z.string(),
    fromName: z.string().trim().min(1).optional(),
    subject: z.string().min(1),
    html: z.string().optional(),
    text: z.string().optional(),
    templateId: Id.optional(),
    purpose: Purpose,
    topic: z.string().optional(),
    cc: z.array(z.string()).optional(),
    bcc: z.array(z.string()).optional(),
    attachments: z.array(z.object({ fileName: z.string(), contentType: z.string(), contentBase64: z.string() })).optional(),
    bulkJobId: Id.optional(),
  }),
  output: EmailRecord,
  errors: {
    forbidden: 'no send in Conversations, or an App without the email send scope (the message names it)',
    invalid_input:
      'fields[].path "from": not one of this Sub-account\'s verified sender addresses (the message names it), answered alike for an address no Sub-account has and one of another Sub-account\'s, so nothing tells which addresses exist elsewhere; "purpose": marketing email while the Sending business has no postal address (the message says so); "to": not an email address',
  },
});

export const SpamWarning = z.object({ code: z.string(), message: z.string(), fix: z.string(), blocking: z.boolean() });

export const SpamCheck = contract({
  name: 'email.spam-check',
  input: z.object({ templateId: Id.optional(), from: z.string().optional(), subject: z.string().optional(), html: z.string().optional() }),
  output: z.object({ score: z.number().min(0).max(10), warnings: z.array(SpamWarning) }),
  errors: { forbidden: 'no view in Email', invalid_input: 'fields[].path "templateId": neither a template nor html given' },
});

export const Unsubscribe = contract({
  name: 'email.unsubscribe',
  input: z.object({ token: z.string().min(1) }),
  output: z.object({ address: EmailAddress, sendingBusiness: z.string(), unsubscribedAt: Instant }),
  errors: { invalid_input: 'fields[].path "token": not valid or tampered (the message says the link is not valid and offers to send a preferences link to the address)' },
});

export const Preferences = z.object({
  address: EmailAddress,
  subscribed: z.array(z.string()),
  pendingConfirmation: z.boolean(),
});

export const PreferencesUpdate = contract({
  name: 'email.preferences.update',
  input: z.object({
    token: z.string().min(1).optional(),
    contactId: Id.optional(),
    subscribed: z.union([z.literal('all'), z.array(z.string())]).optional(),
    confirm: z.boolean().optional(),
  }),
  output: Preferences,
  errors: {
    forbidden: 'anyone but the person: staff or agents (the message says only the person can subscribe again, from their own address)',
    invalid_input: 'fields[].path "token": not valid',
  },
});

export const Suppression = z.object({
  id: Id,
  address: EmailAddress,
  scope: z.enum(['platform', 'sending-business']),
  reason: z.enum(['bounce', 'complaint', 'unsubscribe']),
  bounceKind: BounceKind.nullable(),
  at: Instant,
  expiresAt: Instant.nullable(),
  expired: z.boolean(),
  clearable: z.boolean(),
  clearedAt: Instant.nullable(),
});

export const SuppressionList = contract({
  name: 'email-suppressions.list',
  input: z.object({ address: z.string().optional(), contactId: Id.optional(), includeExpired: z.boolean().optional(), ...PageInput.shape }),
  output: page('suppressions', Suppression),
  errors: {},
});

export const SuppressionClear = contract({
  name: 'email-suppressions.clear',
  input: z.object({ id: Id }),
  output: Suppression,
  errors: { forbidden: 'no manage-settings in Email', invalid_input: 'fields[].path "id": a complaint, or a suppression of another scope (the message says complaints cannot be cleared)' },
});

export const ProviderEventType = z.enum(['delivered', 'deferred', 'bounced', 'complained', 'opened', 'clicked', 'received']);

export const EventsReceive = contract({
  name: 'email.events.receive',
  input: z.object({
    provider: z.string().min(1),
    connection: z.string().min(1),
    payload: z.string().min(2),
    signature: z.string().min(1).optional(),
  }),
  output: z.object({
    eventId: z.string(),
    type: ProviderEventType,
    applied: z.boolean(),
    emailId: Id.nullable(),
    messageId: Id.nullable(),
    suppression: Suppression.nullable(),
    healthPaused: z.boolean(),
  }),
  errors: {
    unauthenticated: 'a missing or bad signature, a connection that is not live, input that does not parse, or any principal but the provider: nothing is recorded or emitted',
    internal: 'received mail could not be stored safely; the provider is answered with a temporary error and sends it again',
  },
});

export const DomainHealth = z.object({
  domainId: Id.nullable(),
  domain: z.string(),
  sent: z.number().int().nonnegative(),
  deliveryRate: z.number().min(0).max(1),
  bounceRate: z.number().min(0).max(1),
  complaintRate: z.number().min(0).max(1),
  limits: z.object({ bounceRate: z.number(), complaintRate: z.number() }),
  marketing: z.enum(['active', 'paused']),
  pausedReason: z.string().nullable(),
});

export const HealthGet = contract({
  name: 'email-health.get',
  input: z.object({}),
  output: z.object({ domains: z.array(DomainHealth), pool: z.enum(['new', 'established']) }),
  errors: { forbidden: 'no view in Email' },
});

export const HealthResume = contract({
  name: 'email-health.resume',
  input: z.object({ domainId: Id.optional() }),
  output: z.object({ domains: z.array(DomainHealth) }),
  errors: { forbidden: 'no manage-settings in Email', invalid_input: 'fields[].path "domainId": a rate is still over its limit (the message names the rate)' },
});

export const EmailEvent = z.object({
  id: Id,
  type: z.enum(['accepted', 'delivered', 'deferred', 'bounced', 'complained', 'unsubscribed', 'opened', 'clicked']),
  at: Instant,
  automated: z.boolean(),
  bounceKind: BounceKind.nullable(),
  url: z.string().nullable(),
});

export const EventList = contract({
  name: 'email-events.list',
  input: z.object({ emailId: Id }),
  output: z.object({
    events: z.array(EmailEvent),
    tracking: z.object({ opens: z.enum(['tracked', 'not-tracked']), clicks: z.enum(['tracked', 'not-tracked']) }),
  }),
  errors: { not_found: 'missing, in another Sub-account, to a Contact the caller may not see, or private mailbox mail' },
});

export const LogList = contract({
  name: 'email-logs.list',
  input: z.object({
    q: z.string().optional(),
    recipient: z.string().optional(),
    sender: z.string().optional(),
    status: listParam(EmailStatus).optional(),
    sentAfter: Instant.optional(),
    sentBefore: Instant.optional(),
    ...PageInput.shape,
  }),
  output: page('emails', EmailRecord),
  errors: { invalid_input: 'fields[].path "sentBefore": the range ends before it starts (the message names the range)' },
});

export const LogGet = contract({
  name: 'email-logs.get',
  input: z.object({ id: Id }),
  output: EmailRecord.extend({ events: z.array(EmailEvent) }),
  errors: { not_found: 'as for email-events.list' },
});

export const LogSummary = contract({
  name: 'email-logs.summary',
  input: z.object({ bulkJobIds: listParam(Id) }),
  output: z.object({
    emails: z.number().int(),
    delivered: z.number().int(),
    opened: z.number().int(),
    clicked: z.number().int(),
    bounced: z.number().int(),
    unsubscribed: z.number().int(),
    complained: z.number().int(),
    machineOpens: z.number().int(),
    machineClicks: z.number().int(),
    openTracking: z.boolean(),
    clickTracking: z.boolean(),
    expired: z.boolean(),
    links: z.array(z.object({ url: z.string(), clicks: z.number().int(), machineClicks: z.number().int() })),
  }),
  errors: { forbidden: 'no view in Email' },
});

export const LogRecipients = contract({
  name: 'email-logs.recipients',
  input: z.object({ bulkJobIds: listParam(Id), event: z.enum(['opened', 'clicked', 'bounced', 'unsubscribed', 'not-opened']), url: z.string().max(4_000).optional() }),
  output: z.object({ contactIds: z.array(Id), expired: z.boolean() }),
  errors: { forbidden: 'no view in Email', invalid_input: 'fields[].path "url": given for an event other than clicked' },
});

export const ValidationSettings = z.object({ enabled: z.boolean(), risky: z.enum(['send', 'skip']), recheckAfterDays: z.number().int().positive() });

export const ValidationSettingsUpdate = contract({
  name: 'email-validation.settings.update',
  input: z.object({ enabled: z.boolean().optional(), risky: z.enum(['send', 'skip']).optional() }),
  output: ValidationSettings,
  errors: { forbidden: 'no manage-settings in Email' },
});

export const ValidationRun = contract({
  name: 'email-validation.run',
  input: z.object({ addresses: z.array(z.string()).min(1) }),
  output: z.object({
    results: z.array(z.object({ address: EmailAddress, result: z.enum(['valid', 'invalid', 'risky', 'unknown']), checkedAt: Instant, charged: z.boolean(), cost: Money.nullable() })),
  }),
  errors: { forbidden: 'no manage-settings in Email', invalid_input: 'fields[].path "addresses": checks are off' },
});

export const Mailbox = z.object({
  id: Id,
  ownerId: Id,
  provider: z.enum(['gmail', 'outlook', 'imap']),
  address: EmailAddress,
  visibility: z.enum(['private', 'shared']),
  status: z.enum(['connected', 'needs-reconnect', 'disconnected']),
  statusReason: z.string().nullable(),
  connectedAt: Instant,
  disconnectedAt: Instant.nullable(),
  sendOnly: z.boolean(),
});

export const MailboxConnect = contract({
  name: 'mailboxes.connect',
  input: z.object({
    provider: z.enum(['gmail', 'outlook', 'imap']),
    credentials: z.union([
      z.object({ code: z.string().min(1), state: z.string().optional() }),
      z.object({ host: z.string(), port: z.number().int(), username: z.string(), password: z.string(), smtpHost: z.string().optional(), smtpPort: z.number().int().optional() }),
    ]),
  }),
  output: Mailbox,
  errors: {
    forbidden: 'an agent: a person must sign in to the mailbox provider (the message says so)',
    invalid_input: 'fields[].path "credentials": the provider or server refused the sign-in (the message says so)',
    approval_required: 'never for a person; agents are refused, not asked',
  },
});

export const MailboxUpdate = contract({
  name: 'mailboxes.update',
  input: z.object({ id: Id, visibility: z.enum(['private', 'shared']).optional() }),
  output: Mailbox,
  errors: { forbidden: 'anyone but the mailbox\'s owner (the message says only the owner can share it)' },
});

export const MailboxList = contract({
  name: 'mailboxes.list',
  input: z.object({}),
  output: z.object({ mailboxes: z.array(Mailbox) }),
  errors: {},
});

export const SyncStatus = contract({
  name: 'mailboxes.sync-status',
  input: z.object({ id: Id }),
  output: z.object({
    mailboxId: Id,
    state: z.enum(['syncing', 'up-to-date', 'behind', 'needs-reconnect', 'stopped', 'send-only']),
    lastSyncAt: Instant.nullable(),
    backlog: z.number().int().nonnegative(),
  }),
  errors: { not_found: 'another User\'s private mailbox, or in another Sub-account' },
});

export const MailboxDisconnect = contract({
  name: 'mailboxes.disconnect',
  input: z.object({ id: Id, syncedMail: z.enum(['keep', 'delete']).default('keep') }),
  output: Mailbox.extend({ kept: z.number().int().nonnegative(), deleted: z.number().int().nonnegative() }),
  errors: {
    forbidden: 'anyone but the owner or an Admin',
    invalid_input: 'fields[].path "id": already disconnected (the message says so)',
    approval_required: 'an internal agent choosing delete: deleting synced mail is permanent',
  },
});

export interface Component {
  type: string;
  props: Record<string, unknown>;
  children?: Component[] | undefined;
}
export const Component: z.ZodType<Component> = z.lazy(() =>
  z.object({ type: z.string().min(1), props: z.record(z.string(), z.unknown()), children: z.array(Component).optional() }),
);

export const RenderCheck = z.object({ client: z.string(), device: z.enum(['desktop', 'mobile']), mode: z.enum(['light', 'dark']), passed: z.boolean(), problem: z.string().nullable() });

export const Template = z.object({
  id: Id,
  name: z.string(),
  subject: z.string(),
  document: z.array(Component),
  version: z.number().int().positive(),
  detachedBlockIds: z.array(Id),
  usesBrandStyles: z.boolean(),
  checks: z.array(RenderCheck),
  updatedAt: Instant,
});

export const TemplateCreate = contract({
  name: 'email-templates.create',
  input: z.object({ name: z.string().trim().min(1), subject: z.string().default(''), document: z.array(Component), usesBrandStyles: z.boolean().default(true) }),
  output: Template,
  errors: {
    forbidden: 'no create in Email',
    invalid_input: 'fields[].path "document.<n>.type": not in the email-safe set (the message names it); "document": an unknown merge field (the message names it)',
  },
});

export const TemplateDelete = contract({
  name: 'email-templates.delete',
  input: z.object({ id: Id }),
  output: Template,
  errors: { not_found: 'missing, deleted, or in another Sub-account', forbidden: 'no delete in Email' },
});

export const TemplateUpdate = contract({
  name: 'email-templates.update',
  input: z.object({
    id: Id,
    name: z.string().trim().min(1).optional(),
    subject: z.string().optional(),
    document: z.array(Component).optional(),
    detachBlockIds: z.array(Id).optional(),
  }),
  output: Template,
  errors: {
    forbidden: 'no edit in Email',
    invalid_input: 'fields[].path "document.<n>.type" (or deeper): not in the email-safe set (the message names it); "document" or "subject": an unknown merge field (the message names it)',
  },
});

export const TemplateRestore = contract({
  name: 'email-templates.versions.restore',
  input: z.object({ id: Id, version: z.number().int().positive() }),
  output: Template,
  errors: { forbidden: 'no edit in Email', invalid_input: 'fields[].path "version": no such version' },
});

export const TemplateList = contract({
  name: 'email-templates.list',
  input: z.object({ ...PageInput.shape }),
  output: page('templates', Template),
  errors: { forbidden: 'no view in Email' },
});

export const Render = contract({
  name: 'email-templates.render',
  input: z.object({
    id: Id,
    contactId: Id.optional(),
    values: z.record(z.string(), z.string()).optional(),
    device: z.enum(['desktop', 'mobile']).default('desktop'),
    mode: z.enum(['light', 'dark']).default('light'),
  }),
  output: z.object({ subject: z.string(), html: z.string(), text: z.string(), device: z.enum(['desktop', 'mobile']), mode: z.enum(['light', 'dark']) }),
  errors: { forbidden: 'no view in Email', not_found: 'the template or Contact is missing or out of reach' },
});

export const SendTest = contract({
  name: 'email-templates.send-test',
  input: z.object({ id: Id, to: z.array(z.string()).min(1).max(5), contactId: Id.optional() }),
  output: z.object({ emails: z.array(EmailRecord) }),
  errors: { forbidden: 'no send in Conversations', invalid_input: 'fields[].path "to.<n>": not a User of the Sub-account (the message says tests go only to Users)' },
});

export const Block = z.object({
  id: Id,
  name: z.string(),
  document: z.array(Component),
  usedBy: z.array(z.object({ id: Id, name: z.string() })),
  version: z.number().int().positive(),
});

export const BlockCreate = contract({
  name: 'email-blocks.create',
  input: z.object({ name: z.string().trim().min(1), document: z.array(Component) }),
  output: Block,
  errors: { forbidden: 'no create in Email', invalid_input: 'fields[].path "document.<n>.type": not in the email-safe set' },
});

export const BlockUpdate = contract({
  name: 'email-blocks.update',
  input: z.object({ id: Id, name: z.string().trim().min(1).optional(), document: z.array(Component).optional() }),
  output: Block.extend({ templatesUpdated: z.number().int().nonnegative() }),
  errors: { forbidden: 'no edit in Email' },
});

export const BlockDelete = contract({
  name: 'email-blocks.delete',
  input: z.object({ id: Id }),
  output: Block,
  errors: { forbidden: 'no delete in Email', invalid_input: 'fields[].path "id": templates use it (the message names them)' },
});

export const EMAIL_CONTRACTS = [
  DomainCreate,
  DomainVerify,
  DomainGet,
  DomainWarmUpSet,
  DomainDelete,
  SenderCreate,
  SenderUpdate,
  SenderDelete,
  ReplySettingsUpdate,
  EmailSend,
  EventsReceive,
  SpamCheck,
  Unsubscribe,
  PreferencesUpdate,
  SuppressionList,
  SuppressionClear,
  HealthGet,
  HealthResume,
  EventList,
  LogList,
  LogGet,
  ValidationSettingsUpdate,
  ValidationRun,
  MailboxConnect,
  MailboxUpdate,
  MailboxList,
  SyncStatus,
  MailboxDisconnect,
  TemplateCreate,
  TemplateUpdate,
  TemplateDelete,
  TemplateRestore,
  TemplateList,
  Render,
  SendTest,
  BlockCreate,
  BlockUpdate,
  BlockDelete,
] as const;

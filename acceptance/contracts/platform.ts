// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { SearchQuery } from './contacts.ts';
import { ActivityList as RecordsActivityList, ActivityUndo, ApprovalGet as RecordsApprovalGet, NotificationList as RecordsNotificationList } from './records.ts';
import { CostEstimate, EmailAddress, Instant, Locale, Money, PageInput, PhoneNumber, Purpose, RecordRef, TimeZone, page } from './shared-stage3.ts';
import { ActivityEntry, Id, PrincipalRef, RecordKind, contract, jsonParam, listParam, z } from './shared.ts';

export { ActivityUndo };

export const Action = z.enum(['view', 'create', 'edit', 'delete', 'export', 'send', 'publish', 'refund', 'manage-settings']);
export const Rights = z.record(z.string(), z.array(Action));
export const RoleRef = z.union([z.object({ builtIn: z.enum(['owner', 'admin', 'user']) }), z.object({ roleId: Id })]);
export const Reach = z.union([z.object({ all: z.literal(true) }), z.object({ subAccountIds: z.array(Id) }), z.object({ none: z.literal(true) })]);
export const Scope = z.string().regex(/^[a-z][a-z-]*\.[a-z-]+$/);

export const SettingSource = z.enum(['default', 'sub-account', 'account']);

export const SettingsSearch = contract({
  name: 'settings.search',
  input: z.object({ query: z.string().trim().min(1), limit: z.coerce.number().int().min(1).max(50).optional() }),
  output: z.object({
    results: z.array(z.object({ key: z.string(), name: z.string(), matched: z.string(), area: z.enum(['sub-account', 'account']), path: z.string() })),
    askAssistant: z.boolean(),
  }),
  errors: {},
});

export const SettingsGet = contract({
  name: 'settings.get',
  input: z.object({ key: z.string().min(1) }),
  output: z.object({
    key: z.string(),
    name: z.string(),
    value: z.unknown(),
    source: SettingSource,
    locked: z.boolean(),
    editable: z.boolean(),
    sources: z.record(z.string(), z.union([SettingSource, z.record(z.string(), SettingSource)])).optional(),
  }),
  errors: { forbidden: "the caller's Role may not view the setting", not_found: 'no such key' },
});

export const RecordLabel = z.object({ kind: RecordKind, singular: z.string(), plural: z.string(), locale: Locale });

export const RecordLabelsSet = contract({
  name: 'settings.record-labels.set',
  input: z.object({ kind: RecordKind, singular: z.string().trim().min(1), plural: z.string().trim().min(1), locale: Locale.optional() }),
  output: z.object({ labels: z.array(RecordLabel) }),
  errors: {
    forbidden: 'no manage-settings in Settings',
    invalid_input: 'fields[].path "singular" or "plural": the name is another kind\'s (the message says it is taken and names that kind)',
  },
});

export const CustomValue = z.object({
  id: Id,
  name: z.string(),
  value: z.string(),
  reference: z.string(),
  source: z.enum(['sub-account', 'account']),
  locked: z.boolean(),
});

export const CustomValueCreate = contract({
  name: 'custom-values.create',
  input: z.object({ name: z.string().trim().min(1), value: z.string() }),
  output: CustomValue,
  errors: { forbidden: 'no manage-settings in Settings', invalid_input: 'fields[].path "name": a value of that name exists' },
});

export const CustomValueUpdate = contract({
  name: 'custom-values.update',
  input: z.object({ id: Id, name: z.string().trim().min(1).optional(), value: z.string().optional() }),
  output: CustomValue,
  errors: { forbidden: 'no manage-settings in Settings, or the Account locked it', not_found: 'missing or in another Sub-account' },
});

export const CustomValueDelete = contract({
  name: 'custom-values.delete',
  input: z.object({ id: Id }),
  output: CustomValue,
  errors: {
    forbidden: 'no manage-settings in Settings',
    invalid_input: 'fields[].path "id": in use; the message names every workflow, email, page or agent that uses it',
  },
});

export const CustomValueGet = contract({ name: 'custom-values.get', input: z.object({ id: Id }), output: CustomValue, errors: { not_found: 'missing or in another Sub-account' } });
export const CustomValueList = contract({
  name: 'custom-values.list',
  input: z.object({}),
  output: z.object({ customValues: z.array(CustomValue), businessHours: z.string().nullable() }),
  errors: {},
});

const OpenWindow = z.object({ opens: z.string().regex(/^([01]\d|2[0-3]):[0-5]\d$/), closes: z.string().regex(/^(([01]\d|2[0-3]):[0-5]\d|24:00)$/) });
const Weekday = z.enum(['mon', 'tue', 'wed', 'thu', 'fri', 'sat', 'sun']);

export const BusinessHoursSet = z.object({
  weekly: z.array(z.object({ day: Weekday, windows: z.array(OpenWindow).min(1) })),
  exceptions: z.array(z.object({ date: z.iso.date(), windows: z.array(OpenWindow), name: z.string().optional() })).optional(),
});

export const BusinessHoursOut = z.object({
  hours: z.object({ timeZone: TimeZone, weekly: BusinessHoursSet.shape.weekly, exceptions: z.array(z.object({ date: z.iso.date(), windows: z.array(OpenWindow), name: z.string().optional() })) }).nullable(),
  text: z.string().nullable(),
  source: SettingSource.optional(),
});

export const BusinessHoursGet = contract({ name: 'settings.business-hours.get', input: z.object({}), output: BusinessHoursOut, errors: { forbidden: 'no view in Settings' } });
export const BusinessHoursSetTool = contract({
  name: 'settings.business-hours.set',
  input: z.object({ hours: BusinessHoursSet.nullable() }),
  output: BusinessHoursOut,
  errors: { forbidden: 'no manage-settings in Settings, or the Account locked it', invalid_input: 'fields[].path under "hours": a time not HH:MM, a window that closes before it opens, a day or date given twice' },
});

export const Invitation = z.object({
  id: Id,
  email: EmailAddress,
  subAccountId: Id.nullable(),
  role: RoleRef,
  reach: Reach.nullable(),
  brandId: Id,
  status: z.enum(['waiting', 'accepted', 'cancelled', 'expired']),
  expiresAt: Instant,
});

export const UsersInvite = contract({
  name: 'users.invite',
  input: z.object({ email: z.string(), role: RoleRef, reach: Reach.optional() }),
  output: Invitation,
  errors: {
    forbidden: 'no manage-settings in Users',
    invalid_input: 'fields[].path "email": not valid, or already a User of this Account (the message says so)',
    approval_required: 'an internal agent: inviting changes permissions',
  },
});

export const InvitationCancel = contract({
  name: 'users.invitations.cancel',
  input: z.object({ id: Id }),
  output: Invitation,
  errors: { forbidden: 'no manage-settings in Users', invalid_input: 'fields[].path "id": already accepted, cancelled or expired' },
});

export const RemovedUser = z.object({ userId: Id, status: z.enum(['active', 'removed']), removedAt: Instant.nullable(), restorableUntil: Instant.nullable() });

export const UsersRemove = contract({
  name: 'users.remove',
  input: z.object({ userId: Id }),
  output: RemovedUser,
  errors: {
    forbidden: 'no manage-settings in Users',
    invalid_input: 'fields[].path "userId": the Account\'s only Owner (the message says an Account needs at least one Owner)',
    approval_required: 'an internal agent: removing changes permissions',
  },
});

export const UsersRestore = contract({
  name: 'users.restore',
  input: z.object({ userId: Id }),
  output: RemovedUser,
  errors: { forbidden: 'no manage-settings in Users', invalid_input: 'fields[].path "userId": not removed, or removed more than 30 days ago' },
});

export const UsersRoleSet = contract({
  name: 'users.role.set',
  input: z.object({ userId: Id, role: RoleRef }),
  output: z.object({ userId: Id, role: RoleRef, permissionVersion: z.number().int() }),
  errors: {
    forbidden: 'no manage-settings in Users',
    invalid_input: 'fields[].path "role.roleId": no such Role (the message says it does not exist)',
    approval_required: 'an internal agent: a Role change changes permissions',
  },
});

export const UsersReachSet = contract({
  name: 'users.reach.set',
  input: z.object({ userId: Id, reach: Reach }),
  output: z.object({ userId: Id, reach: Reach, permissionVersion: z.number().int() }),
  errors: { forbidden: 'a Sub-account\'s own staff: only the Account changes reach', approval_required: 'an internal agent' },
});

export const Preferences = z.object({
  userId: Id,
  language: Locale,
  direction: z.enum(['ltr', 'rtl']),
  timeZone: TimeZone,
  dateFormat: z.enum(['month-day-year', 'day-month-year', 'year-month-day']),
  numberFormat: Locale,
  clock: z.enum(['12h', '24h']),
  onboardingVideoSeen: z.boolean(),
});

export const PreferencesSet = contract({
  name: 'users.preferences.set',
  input: z.object({
    userId: Id.optional(),
    language: Locale.optional(),
    timeZone: TimeZone.optional(),
    dateFormat: Preferences.shape.dateFormat.optional(),
    numberFormat: Locale.optional(),
    clock: Preferences.shape.clock.optional(),
    onboardingVideoSeen: z.boolean().optional(),
  }),
  output: Preferences,
  errors: { forbidden: "another User's preferences", invalid_input: 'fields[].path "language": not supported (the message lists the supported languages)' },
});

export const Role = z.object({
  id: Id,
  name: z.string(),
  builtIn: z.enum(['owner', 'admin', 'user']).nullable(),
  rights: Rights,
  onlyAssigned: z.boolean(),
  hiddenFields: z.array(z.string()),
});

const RoleInput = { name: z.string().trim().min(1), rights: Rights, onlyAssigned: z.boolean().optional(), hiddenFields: z.array(z.string()).optional() };

export const RoleCreate = contract({
  name: 'roles.create',
  input: z.object(RoleInput),
  output: Role,
  errors: {
    forbidden: 'no manage-settings in Roles, or the Role would allow an action its creator may not take (the message names it)',
    invalid_input: 'fields[].path "name": a Role of that name exists (the message names it); "rights.<module>": no such module',
    approval_required: 'an internal agent: Roles are permissions',
  },
});

export const RoleUpdate = contract({
  name: 'roles.update',
  input: z.object({ id: Id, name: RoleInput.name.optional(), rights: Rights.optional(), onlyAssigned: z.boolean().optional(), hiddenFields: z.array(z.string()).optional() }),
  output: Role,
  errors: { ...RoleCreate.errors, invalid_input: 'fields[].path "id": a built-in Role; "name": taken' },
});

export const RoleDelete = contract({
  name: 'roles.delete',
  input: z.object({ id: Id }),
  output: Role,
  errors: {
    forbidden: 'no manage-settings in Roles',
    invalid_input: 'fields[].path "id": a built-in Role (the message says built-in Roles cannot be deleted), or Users still have it (the message names them)',
    approval_required: 'an internal agent',
  },
});

export const RoleList = contract({ name: 'roles.list', input: z.object({}), output: z.object({ roles: z.array(Role) }), errors: { forbidden: 'no view in Roles' } });

export const SessionCreate = contract({
  name: 'auth.sessions.create',
  input: z.object({
    email: z.string().optional(),
    password: z.string().optional(),
    code: z.string().optional(),
    passkey: z.unknown().optional(),
    external: z.object({ provider: z.string(), code: z.string() }).optional(),
  }),
  output: z.object({ userId: Id, subAccountIds: z.array(Id), needs: z.enum(['nothing', 'second-factor', 'set-up-second-factor', 'identity-provider']) }),
  errors: {
    unauthenticated:
      'the email or password is wrong, in the same words and timing for every cause; a passkey that does not work here; an outside sign-in that did not go through, or of a person with no User here (the message says to ask for an invitation)',
    quota_exceeded: 'too many wrong codes; attempts pause',
  },
});

export const PasswordResetRequest = contract({
  name: 'auth.password-reset.request',
  input: z.object({ email: z.string() }),
  output: z.object({ requested: z.literal(true) }),
  errors: {},
});

export const MfaEnrol = contract({
  name: 'auth.mfa.enrol',
  input: z.object({ method: z.enum(['authenticator', 'passkey']), proof: z.string().optional(), passkey: z.unknown().optional() }),
  output: z.object({ method: z.enum(['authenticator', 'passkey']), secret: z.string().nullable(), recoveryCodes: z.array(z.string()), host: z.string() }),
  errors: { invalid_input: 'fields[].path "proof": the code did not verify; "passkey": missing, or it did not verify' },
});

export const MfaRequire = contract({
  name: 'auth.mfa.require',
  input: z.object({ required: z.boolean() }),
  output: z.object({ required: z.boolean() }),
  errors: { forbidden: 'anyone but an Owner' },
});

export const SsoConnect = contract({
  name: 'auth.sso.connect',
  input: z.object({ brandId: Id, issuer: z.url(), clientId: z.string(), clientSecret: z.string(), emailDomains: z.array(z.string()).min(1) }),
  output: z.object({ id: Id, brandId: Id, issuer: z.string(), enforced: z.boolean(), emailDomains: z.array(z.string()) }),
  errors: {
    forbidden: 'anyone but an Owner',
    invalid_input: 'fields[].path "issuer": the provider cannot be reached or answers no discovery document; "emailDomains": none named',
  },
});

export const SsoEnforce = contract({
  name: 'auth.sso.enforce',
  input: z.object({ id: Id, enforced: z.boolean() }),
  output: SsoConnect.output,
  errors: { forbidden: 'anyone but an Owner' },
});

export const SocialLink = contract({
  name: 'auth.social.link',
  input: z.object({ provider: z.enum(['google', 'microsoft', 'apple']), code: z.string() }),
  output: z.object({ provider: z.string(), linked: z.boolean() }),
  errors: { invalid_input: 'fields[].path "provider": the Brand does not offer it; "code": the provider did not accept the code' },
});

export const SensitiveKind = z.enum(['bulk-export', 'bulk-send', 'bulk-delete', 'permanent', 'keys-permissions-payments']);

export const Key = z.object({
  id: Id,
  name: z.string(),
  kind: z.enum(['master', 'scoped']),
  subAccountIds: z.array(Id).nullable(),
  rights: Rights.nullable(),
  sensitive: z.array(SensitiveKind),
  lastFour: z.string().length(4),
  apiVersion: z.string(),
  expiresAt: Instant.nullable(),
  createdBy: Id,
  status: z.enum(['active', 'expired', 'revoked', 'stopped']),
});

export const KeyCreate = contract({
  name: 'keys.create',
  input: z.object({
    name: z.string().trim().min(1),
    kind: z.enum(['master', 'scoped']),
    subAccountIds: z.array(Id).optional(),
    rights: Rights.optional(),
    sensitive: z.array(SensitiveKind).optional(),
    expiresAt: Instant.optional(),
    apiVersion: z.string().optional(),
  }),
  output: z.object({ key: Key, secret: z.string().min(24) }),
  errors: {
    forbidden: 'a master key by anyone but an Owner, or rights beyond the maker\'s own (the message names the right)',
    invalid_input: 'fields[].path "expiresAt": in the past (the message names the date); "rights": empty for a scoped key',
    approval_required: 'an internal agent: keys are a Sensitive action; the secret goes to the approving person',
  },
});

export const KeyList = contract({ name: 'keys.list', input: z.object({}), output: z.object({ keys: z.array(Key) }), errors: { forbidden: 'no manage-settings in Settings' } });

export const KeyRevoke = contract({
  name: 'keys.revoke',
  input: z.object({ id: Id }),
  output: Key,
  errors: { forbidden: 'no manage-settings in Settings', invalid_input: 'fields[].path "id": already revoked (the message says so)', approval_required: 'an internal agent' },
});

export const KeyRotate = contract({
  name: 'keys.rotate',
  input: z.object({ id: Id }),
  output: z.object({ key: Key, secret: z.string().min(24), oldSecretValidUntil: Instant }),
  errors: { forbidden: 'no manage-settings in Settings', invalid_input: 'fields[].path "id": revoked', approval_required: 'an internal agent' },
});

export const App = z.object({
  id: Id,
  name: z.string(),
  kind: z.enum(['key', 'oauth', 'marketplace', 'automation']),
  developerAppId: Id.nullable(),
  subAccountIds: z.array(Id).nullable(),
  installedBy: Id,
  cappedByRoleId: Id.nullable(),
  scopes: z.array(Scope),
  status: z.enum(['active', 'needs-approval', 'uninstalled']),
});

export const AppGet = contract({ name: 'apps.get', input: z.object({ id: Id }), output: App, errors: { not_found: 'missing or installed elsewhere' } });

export const ScopesApprove = contract({
  name: 'apps.scopes.approve',
  input: z.object({ id: Id, scopes: z.array(Scope).optional() }),
  output: App,
  errors: { forbidden: 'a scope beyond the approver\'s Role (the message names it)', approval_required: 'an internal agent' },
});

export const ScreenScope = z.object({ scope: Scope, title: z.string(), sensitive: z.boolean() });

export const AppInstall = contract({
  name: 'apps.install',
  input: z.object({
    developerAppId: Id,
    subAccountIds: z.array(Id).optional(),
    scopes: z.array(Scope).optional(),
    preview: z.boolean().optional(),
    link: z.string().optional(),
  }),
  output: z.object({
    screen: z.array(ScreenScope),
    app: App.nullable(),
    credential: z.object({ token: z.string().min(24) }).nullable(),
  }),
  errors: {
    forbidden: 'no manage-settings in Apps, a scope beyond the approver\'s Role (the message names it), or the Account blocked the app',
    not_found: 'a private app of another Account',
    approval_required: 'an internal agent: installing gives permissions',
  },
});

export const AppUninstall = contract({ name: 'apps.uninstall', input: z.object({ id: Id }), output: App, errors: { forbidden: 'no manage-settings in Apps' } });

export const DeveloperApp = z.object({
  id: Id,
  clientId: z.string(),
  name: z.string(),
  redirectUris: z.array(z.url()),
  scopes: z.array(Scope),
  webhookUrl: z.url().nullable(),
  uninstallUrl: z.url().nullable(),
  installsOn: z.enum(['sub-account', 'account', 'both']),
  listing: z.enum(['private', 'in-review', 'listed', 'unlisted']),
});

const DeveloperAppInput = {
  name: z.string().trim().min(1),
  redirectUris: z.array(z.string()).min(1),
  scopes: z.array(Scope).min(1),
  webhookUrl: z.string().optional(),
  uninstallUrl: z.string().optional(),
  installsOn: DeveloperApp.shape.installsOn.optional(),
};

export const DeveloperAppCreate = contract({
  name: 'developer-apps.create',
  input: z.object(DeveloperAppInput),
  output: z.object({ developerApp: DeveloperApp, clientSecret: z.string().min(24) }),
  errors: { forbidden: 'no manage-settings in Apps', invalid_input: 'fields[].path "redirectUris.<n>": not https (the message names the address)' },
});

export const DeveloperAppUpdate = contract({
  name: 'developer-apps.update',
  input: z.object({ id: Id, name: DeveloperAppInput.name.optional(), redirectUris: z.array(z.string()).optional(), scopes: z.array(Scope).optional(), webhookUrl: z.string().optional() }),
  output: DeveloperApp,
  errors: DeveloperAppCreate.errors,
});

export const DeveloperSecretRotate = contract({
  name: 'developer-apps.secret.rotate',
  input: z.object({ id: Id }),
  output: z.object({ developerApp: DeveloperApp, clientSecret: z.string().min(24) }),
  errors: { forbidden: 'no manage-settings in Apps' },
});

export const Subscription = z.object({
  id: Id,
  appId: Id,
  events: z.array(z.string()),
  url: z.url(),
  version: z.string(),
  status: z.enum(['active', 'failing']),
});

export const SubscriptionCreate = contract({
  name: 'webhooks.subscriptions.create',
  input: z.object({ events: z.array(z.string()).min(1), url: z.string(), version: z.string().optional() }),
  output: z.object({ subscription: Subscription, signingSecret: z.string().min(16) }),
  errors: { forbidden: 'an event outside the App\'s scopes (the message names the missing scope)', invalid_input: 'fields[].path "events.<n>": no such event; "url": not https' },
});

export const SubscriptionDelete = contract({ name: 'webhooks.subscriptions.delete', input: z.object({ id: Id }), output: Subscription, errors: {} });

export const Delivery = z.object({
  id: Id,
  subscriptionId: Id,
  eventId: Id,
  event: z.string(),
  attempt: z.number().int().min(1),
  at: Instant,
  result: z.enum(['delivered', 'failed', 'timed-out']),
  status: z.number().int().nullable(),
});

export const DeliveryList = contract({
  name: 'webhooks.deliveries.list',
  input: PageInput.extend({ subscriptionId: Id }),
  output: page('deliveries', Delivery),
  errors: { not_found: 'a subscription of another Sub-account' },
});

export const WebhookEvent = z.object({ id: Id, event: z.string(), version: z.string(), occurredAt: Instant, subAccountId: Id, data: z.record(z.string(), z.unknown()) });

export const ApiDocsGet = contract({
  name: 'api.docs.get',
  input: z.object({ version: z.string().optional() }),
  output: z.object({ brandName: z.string(), host: z.string(), version: z.string(), openapi: z.record(z.string(), z.unknown()) }),
  errors: {},
});

export const ToolsSearch = contract({
  name: 'tools.search',
  input: z.object({ query: z.string().min(1), limit: z.coerce.number().int().optional() }),
  output: z.object({ tools: z.array(z.object({ name: z.string(), title: z.string(), description: z.string() })) }),
  errors: {},
});
export const ToolsDescribe = contract({
  name: 'tools.describe',
  input: z.object({ name: z.string() }),
  output: z.object({ name: z.string(), description: z.string(), input: z.unknown(), output: z.unknown() }),
  errors: { unknown_tool: 'no such tool; the message lists the closest names' },
});
export const ToolsCall = contract({
  name: 'tools.call',
  input: z.object({ name: z.string(), input: z.unknown() }),
  output: z.unknown(),
  errors: { unknown_tool: 'no such tool; the message lists the closest names', forbidden: 'the Grant does not cover the tool (the message names the Grant)' },
});

export const Grant = z.object({
  id: Id,
  sponsorId: Id,
  clientId: z.string(),
  subAccountIds: z.array(Id),
  access: z.enum(['read-draft', 'full']),
  withoutTools: z.array(z.string()),
  spendingCap: Money.nullable(),
  spent: Money,
  expiresAt: Instant.nullable(),
  sendLimit: z.enum(['inherit', 'on', 'off']),
  status: z.enum(['active', 'expired', 'revoked', 'ended']),
});

export const GrantCreate = contract({
  name: 'grants.create',
  input: z.object({
    clientId: z.string().min(1),
    subAccountIds: z.array(Id).optional(),
    access: Grant.shape.access.optional(),
    spendingCap: Money.optional(),
    expiresAt: Instant.optional(),
    sendLimit: Grant.shape.sendLimit.optional(),
  }),
  output: Grant,
  errors: { not_found: 'a Sub-account outside the User\'s reach', approval_required: 'an internal agent' },
});

export const GrantList = contract({
  name: 'grants.list',
  input: z.object({ userId: Id.optional() }),
  output: z.object({ grants: z.array(Grant) }),
  errors: {},
});

export const GrantUpdate = contract({
  name: 'grants.update',
  input: z.object({ id: Id, withoutTools: z.array(z.string()).optional(), subAccountIds: z.array(Id).optional(), spendingCap: Money.optional(), sendLimit: Grant.shape.sendLimit.optional() }),
  output: Grant,
  errors: { forbidden: "another User's Grant", invalid_input: 'fields[].path "subAccountIds": widens the Grant' },
});

export const GrantRevoke = contract({
  name: 'grants.revoke',
  input: z.object({ id: Id }),
  output: Grant,
  errors: { forbidden: "another User's Grant, unless the caller is an Admin of its Sub-account" },
});

export const SendLimitValue = z.enum(['on', 'off']);

export const SendLimitSet = contract({
  name: 'send-limits.set',
  input: z.object({ limit: SendLimitValue, grantId: Id.optional() }),
  output: z.object({ level: z.enum(['account', 'sub-account', 'grant']), limit: SendLimitValue, effective: SendLimitValue, note: z.string() }),
  errors: { forbidden: 'no manage-settings in Settings', invalid_input: 'fields[].path "limit": not on or off (the message lists both)' },
});

export const SendLimitGet = contract({
  name: 'send-limits.get',
  input: z.object({ grantId: Id.optional() }),
  output: z.object({ account: SendLimitValue, subAccount: SendLimitValue.nullable(), grant: SendLimitValue.nullable(), effective: SendLimitValue, note: z.string() }),
  errors: {},
});

export const ApprovalStatus = z.enum(['waiting', 'approved', 'rejected', 'used', 'expired']);
export const Approval = z.object({
  id: Id,
  status: ApprovalStatus,
  tool: z.string(),
  count: z.number().int().nullable(),
  subAccountId: Id.nullable(),
  requestedBy: PrincipalRef,
  onBehalfOf: z.string().nullable(),
  input: z.unknown(),
  inputHidden: z.boolean(),
  summary: z.string(),
  selection: z
    .object({ action: z.string().nullable(), count: z.number().int(), records: z.array(z.object({ id: Id, kind: z.string(), name: z.string() })) })
    .nullable()
    .optional(),
  reason: z.string(),
  amount: CostEstimate.nullable(),
  createdAt: Instant,
  expiresAt: Instant,
  decidedBy: z.string().nullable(),
  decidedAt: Instant.nullable(),
  decisionReason: z.string().nullable(),
  usedAt: Instant.nullable(),
});

export const ApprovalList = contract({
  name: 'approvals.list',
  input: z.object({ status: ApprovalStatus.optional(), cursor: z.string().optional(), limit: z.coerce.number().int().optional() }),
  output: z.object({ approvals: z.array(Approval), cursor: z.string().nullable() }),
  errors: {},
});

export const ApprovalGet = contract({ ...RecordsApprovalGet, output: Approval, errors: { not_found: "another agent's request, or out of reach" } });

export const ApprovalDecide = contract({
  name: 'approvals.decide',
  input: z.object({ id: Id, decision: z.enum(['approve', 'reject']), reason: z.string().trim().min(1).optional() }),
  output: Approval,
  errors: {
    forbidden: "any agent, or a person whose own Role may not take the action asked for",
    invalid_input: 'fields[].path "id": already decided or used, or expired (the message says which)',
  },
});

export const AttentionItem = z.object({
  id: z.string(),
  kind: z.string(),
  title: z.string(),
  detail: z.string(),
  subAccountId: Id.nullable(),
  about: z.object({ kind: z.string(), id: z.string() }).nullable(),
  fix: z.object({ label: z.string(), tool: z.string().nullable(), input: z.unknown(), url: z.string().nullable() }),
  createdAt: Instant,
  deadline: Instant.nullable(),
});

export const NeedsAttentionList = contract({
  name: 'needs-attention.list',
  input: z.object({ wholeAccount: z.boolean().optional() }),
  output: z.object({ items: z.array(AttentionItem) }),
  errors: {},
});

export const LiveUpdatesToken = contract({
  name: 'live-updates.token',
  input: z.object({ feed: z.string().optional() }),
  output: z.object({ url: z.string().nullable(), feed: z.string(), connectionToken: z.string(), feedToken: z.string(), expiresAt: Instant }),
  errors: { not_found: "another Sub-account's feed, or a name that is no feed" },
});

export const NOTIFICATION_KINDS = ['message.new', 'record.assigned', 'record.changed', 'booking.new', 'task.due', 'mention', 'workflow', 'grant.revoked'] as const;

export const Notification = z.object({
  id: Id,
  ids: z.array(Id),
  count: z.number().int(),
  kind: z.string(),
  subAccountId: Id.nullable(),
  recordId: Id.nullable(),
  url: z.string().nullable(),
  at: Instant,
  title: z.string(),
  body: z.string(),
  read: z.boolean(),
});

export const NotificationList = contract({
  ...RecordsNotificationList,
  input: z.object({ unread: z.boolean().optional(), cursor: z.string().optional(), limit: z.coerce.number().int().optional() }),
  output: z.object({ notifications: z.array(Notification), unread: z.number().int(), cursor: z.string().nullable() }),
});

export const NotificationRead = contract({
  name: 'notifications.read',
  input: z.union([z.object({ ids: z.array(Id).min(1) }), z.object({ all: z.literal(true) })]),
  output: z.object({ unread: z.number().int() }),
  errors: { not_found: "another User's Notification" },
});

export const Choice = z.object({ kind: z.string(), inApp: z.boolean(), email: z.boolean(), push: z.boolean() });

export const PreferencesNotify = contract({
  name: 'notifications.preferences.set',
  input: z.object({ userId: Id.optional(), choices: z.array(Choice.partial({ inApp: true, email: true, push: true })).min(1) }),
  output: z.object({ choices: z.array(Choice.extend({ own: z.boolean() })) }),
  errors: { forbidden: "another User's choices", invalid_input: 'fields[].path "choices.<n>.kind": no such kind (the message lists the kinds)' },
});

export const PreferencesNotifyGet = contract({
  name: 'notifications.preferences.get',
  input: z.object({}),
  output: PreferencesNotify.output,
  errors: {},
});

export const DefaultsNotify = contract({
  name: 'notifications.defaults.set',
  input: z.object({ choices: z.array(Choice.partial({ inApp: true, email: true, push: true })).min(1) }),
  output: z.object({ defaults: z.array(Choice) }),
  errors: { forbidden: 'no manage-settings in Settings', invalid_input: 'as notifications.preferences.set' },
});

export const NotificationSend = contract({
  name: 'notifications.send',
  input: z.object({ userIds: z.array(Id).min(1), kind: z.string(), title: z.string(), body: z.string(), recordId: Id.optional(), sms: z.boolean().optional() }),
  output: z.object({ notifications: z.array(z.object({ userId: Id, id: Id, sms: z.unknown().optional() })) }),
  errors: { invalid_input: 'fields[].path "userIds.<n>": not a User of the Sub-account' },
});

export const LogEntry = ActivityEntry.extend({ subAccountId: Id.nullable().optional(), module: z.string().optional(), cost: Money.nullable().optional() });

export const ActivityList = contract({
  ...RecordsActivityList,
  input: z.object({
    recordId: Id.optional(),
    principal: jsonParam(PrincipalRef).optional(),
    module: z.string().optional(),
    action: z.string().optional(),
    from: Instant.optional(),
    to: Instant.optional(),
    wholeAccount: z.boolean().optional(),
    cursor: z.string().optional(),
    limit: z.coerce.number().int().optional(),
  }),
  output: z.object({ entries: z.array(LogEntry), cursor: z.string().nullable() }),
  errors: {
    forbidden: 'searching a whole Sub-account\'s log without manage-settings (a Record\'s own history needs only view of it)',
    invalid_input: 'fields[].path "to": before "from" (the message names both dates)',
  },
});

export const ActivityExport = contract({
  name: 'activity-log.export',
  input: z.object({ from: Instant.optional(), to: Instant.optional(), wholeAccount: z.boolean().optional() }),
  output: z.object({ exportId: Id, status: z.enum(['running', 'ready']), fileUrl: z.string().nullable() }),
  errors: { forbidden: 'no manage-settings in Settings', approval_required: 'an internal agent: a bulk export' },
});

export const OperatorAccess = z.object({
  id: Id,
  operatorId: z.string(),
  subAccountIds: z.array(Id),
  scope: z.enum(['read', 'read-write']),
  status: z.enum(['waiting', 'approved', 'declined', 'revoked', 'expired']),
  expiresAt: Instant,
});

export const OperatorRequest = contract({
  name: 'operator-access.request',
  input: z.object({ subAccountIds: z.array(Id).min(1), scope: OperatorAccess.shape.scope, hours: z.number().int().min(1).max(72), reason: z.string().min(1) }),
  output: OperatorAccess,
  errors: { forbidden: 'anyone but an Operator' },
});
export const OperatorDecide = contract({
  name: 'operator-access.decide',
  input: z.object({ id: Id, decision: z.enum(['approve', 'decline']) }),
  output: OperatorAccess,
  errors: { forbidden: 'anyone but an Owner or Admin of the Sub-accounts named' },
});
export const OperatorRevoke = contract({ name: 'operator-access.revoke', input: z.object({ id: Id }), output: OperatorAccess, errors: { forbidden: 'anyone but an Owner or Admin' } });

const OperationsKind = z.enum(['unknown-outcome', 'failed-send', 'paused-sender', 'job']);

export const OperationsItem = z.object({
  id: Id,
  kind: OperationsKind,
  subAccountId: Id.nullable(),
  channel: z.string(),
  messageId: Id.nullable(),
  stepId: z.string().nullable(),
  providerRef: z.string().nullable(),
  providerStatus: z.string().nullable(),
  amount: Money.nullable(),
  since: Instant,
});

export const OperationsQueueList = contract({
  name: 'operations.queue.list',
  input: PageInput.extend({ kind: OperationsKind.optional(), subAccountId: Id.optional() }),
  output: page('items', OperationsItem),
  errors: { forbidden: 'anyone but an Operator: customers never see our operations queue' },
});

export const DutiesDo = contract({
  name: 'operations.duties.do',
  input: z.object({ itemId: Id }),
  output: z.object({ itemId: Id, subAccountId: Id, tool: z.string(), result: z.record(z.string(), z.unknown()) }),
  errors: {
    forbidden: "anyone but an Operator; or the duty's own tool refuses (the business's first 24 hours)",
    not_found: 'no such open duty',
    invalid_input: 'done already, or closed when the business decided it',
  },
});

export const ScriptVersion = z.object({
  version: z.number().int().min(1),
  status: z.enum(['draft', 'waiting-approval', 'running', 'replaced', 'rolled-back']),
  hosts: z.array(z.string()),
  scopes: z.array(Scope),
  slots: z.array(z.object({ slot: z.string(), label: z.string() })),
  sizeBytes: z.number().int(),
});

export const Script = z.object({
  id: Id,
  name: z.string(),
  running: z.number().int().nullable(),
  versions: z.array(ScriptVersion),
  switches: z.object({
    on: z.boolean(),
    brandIds: z.array(Id).nullable(),
    subAccounts: z.union([z.object({ all: z.literal(true) }), z.object({ only: z.array(Id) }), z.object({ except: z.array(Id) })]),
    views: z.enum(['sub-account', 'account', 'both']),
  }),
});

const ScriptSource = { source: z.string(), hosts: z.array(z.string()).max(20).default([]), scopes: z.array(Scope).default([]), slots: ScriptVersion.shape.slots.default([]) };

export const ScriptCreate = contract({
  name: 'scripts.create',
  input: z.object({ name: z.string().trim().min(1), ...ScriptSource }),
  output: Script,
  errors: { forbidden: 'a Sub-account\'s own staff: scripts belong to the Account', invalid_input: 'fields[].path "source": over 1 MB (the message gives the limit); "hosts": more than 20' },
});

export const ScriptPublish = contract({
  name: 'scripts.publish',
  input: z.object({ id: Id, ...ScriptSource, draft: z.boolean().optional() }),
  output: Script,
  errors: ScriptCreate.errors,
});

export const ScriptRollback = contract({ name: 'scripts.rollback', input: z.object({ id: Id, version: z.number().int().min(1) }), output: Script, errors: { forbidden: 'as scripts.create' } });

export const ScriptSwitches = contract({
  name: 'scripts.switches.set',
  input: z.object({ id: Id.optional(), on: z.boolean().optional(), brandIds: z.array(Id).nullable().optional(), subAccounts: Script.shape.switches.shape.subAccounts.optional(), views: Script.shape.switches.shape.views.optional() }),
  output: z.object({ scripts: z.array(Script), allOn: z.boolean() }),
  errors: { forbidden: 'as scripts.create' },
});

export const ScriptList = contract({
  name: 'scripts.list',
  input: z.object({}),
  output: z.object({ scripts: z.array(Script.extend({ runsHere: z.boolean(), setBy: z.literal('account') })), allOn: z.boolean() }),
  errors: {},
});

export const ScriptToolCall = contract({ name: 'scripts.tools.call', input: z.object({ scriptId: Id, name: z.string(), input: z.unknown() }), output: z.unknown(), errors: { forbidden: 'outside the script\'s approved scopes' } });
export const ScriptIdentity = contract({
  name: 'scripts.identity.assert',
  input: z.object({ scriptId: Id, host: z.string() }),
  output: z.object({ token: z.string(), expiresAt: Instant }),
  errors: { invalid_input: 'fields[].path "host": a host the script does not list' },
});

export const ScriptIdentityKeys = contract({
  name: 'scripts.identity.keys',
  input: z.object({ brandId: Id.optional() }),
  output: z.object({ brandId: Id, keys: z.array(z.object({ kty: z.string(), crv: z.string(), x: z.string(), kid: z.string(), alg: z.string(), use: z.string() })) }),
  errors: { not_found: "another Brand than the host's, or a Brand of another Account" },
});

export const BlockedHostSet = contract({
  name: 'scripts.blocked-hosts.set',
  input: z.object({ host: z.string(), blocked: z.boolean(), reason: z.string().optional() }),
  output: z.object({ host: z.string(), blocked: z.boolean() }),
  errors: { forbidden: 'anyone but an Operator', invalid_input: 'fields[].path "host": not a host name; "reason": blocking with none' },
});

export const BlockedHostList = contract({
  name: 'scripts.blocked-hosts.list',
  input: z.object({}),
  output: z.object({ hosts: z.array(z.object({ host: z.string(), reason: z.string(), blockedAt: Instant })) }),
  errors: { forbidden: 'anyone but an Operator' },
});

export const DataExport = z.object({
  id: Id,
  subAccountId: Id.nullable(),
  requestedBy: Id,
  status: z.enum(['running', 'ready', 'failed', 'expired']),
  fileUrl: z.string().nullable(),
  expiresAt: Instant.nullable(),
  parts: z.array(z.string()),
});

export const DataExportStart = contract({
  name: 'data-exports.start',
  input: z.object({}),
  output: DataExport,
  errors: { forbidden: 'anyone but an Owner', approval_required: 'an internal agent: a bulk export' },
});
export const DataExportGet = contract({ name: 'data-exports.get', input: z.object({ id: Id }), output: DataExport, errors: { not_found: "another person's export" } });

export const RetentionKind = z.enum(['activity-log', 'message-events', 'message-bodies', 'recordings', 'transcripts', 'workflow-history']);
export const Keep = z.union([z.number().int().positive(), z.literal('kept')]);
export const RetentionRow = z.object({ kind: RetentionKind, keep: Keep, maximum: Keep, choices: z.array(Keep), source: SettingSource, locked: z.boolean() });

export const RetentionSet = contract({
  name: 'retention.set',
  input: z.object({ kind: RetentionKind, keep: Keep }),
  output: RetentionRow,
  errors: {
    forbidden: 'no manage-settings in Settings, or the Account locked it (the message says the Account set it)',
    invalid_input: 'fields[].path "keep": not one of the choices, or longer than the platform maximum (the message gives the maximum)',
  },
});
export const RetentionGet = contract({ name: 'retention.get', input: z.object({}), output: z.object({ settings: z.array(RetentionRow) }), errors: {} });

export const EmailTrackingRule = z.object({
  purpose: Purpose.optional(),
  countries: z.array(z.string().min(2)).min(1).optional(),
  opens: z.boolean().optional(),
  clicks: z.boolean().optional(),
});
export const Tracking = z.object({
  opens: z.boolean(),
  clicks: z.boolean(),
  callRecording: z.boolean(),
  transcription: z.boolean(),
  emailRules: z.array(EmailTrackingRule).optional(),
});
export const TrackingSet = contract({ name: 'tracking.set', input: Tracking.partial(), output: Tracking, errors: { forbidden: 'no manage-settings in Settings' } });

export const ErasureRequest = z.object({
  id: Id,
  contactId: Id,
  source: z.enum(['portal', 'phone', 'email', 'letter', 'other']),
  status: z.enum(['open', 'completed', 'declined']),
  deadline: Instant,
  createdAt: Instant,
  closedAt: Instant.nullable(),
  reason: z.string().nullable(),
});

export const ErasureCreate = contract({
  name: 'erasure-requests.create',
  input: z.object({ contactId: Id, source: ErasureRequest.shape.source, note: z.string().optional() }),
  output: ErasureRequest,
  errors: { forbidden: 'no manage-settings in Settings' },
});
export const ErasureList = contract({ name: 'erasure-requests.list', input: z.object({ status: ErasureRequest.shape.status.optional() }), output: z.object({ requests: z.array(ErasureRequest) }), errors: {} });
export const ErasureComplete = contract({
  name: 'erasure-requests.complete',
  input: z.object({ id: Id }),
  output: ErasureRequest,
  errors: { forbidden: 'no delete in Contacts or no manage-settings', invalid_input: 'fields[].path "id": closed', approval_required: 'an internal agent: erasing is permanent' },
});
export const ErasureDecline = contract({
  name: 'erasure-requests.decline',
  input: z.object({ id: Id, reason: z.string().trim().optional() }),
  output: ErasureRequest,
  errors: { forbidden: 'as erasure-requests.complete', invalid_input: 'fields[].path "reason": missing or empty (the message says a reason is needed); "id": closed' },
});

export const OwnProvider = z.object({
  id: Id,
  kind: z.enum(['email', 'phone']),
  provider: z.enum(['twilio', 'telnyx', 'sip', 'amazon-ses', 'mailgun', 'sendgrid']),
  lastFour: z.string(),
  domainIds: z.array(Id),
  status: z.enum(['healthy', 'failing', 'disconnected']),
  accepted: z.object({ by: Id, at: Instant, wordingVersion: z.string() }),
  host: z.string().optional(),
});

export const OwnProviderConnect = contract({
  name: 'own-providers.connect',
  input: z.object({
    kind: OwnProvider.shape.kind,
    provider: OwnProvider.shape.provider,
    keys: z.record(z.string(), z.string()),
    accepted: z.object({ wordingVersion: z.string().min(1) }),
    domainIds: z.array(Id).optional(),
  }),
  output: OwnProvider,
  errors: {
    forbidden: 'no manage-settings in Settings',
    invalid_input: 'fields[].path "keys": the provider refused them (the message gives its reason); "accepted": missing; "provider": a new own carrier (Twilio or Telnyx) on a Plan without one (Free, Studio), the message naming the Plan that has it',
    approval_required: 'an internal agent: keys',
  },
});
export const OwnProviderCheck = contract({
  name: 'own-providers.check',
  input: z.object({ id: Id }),
  output: OwnProvider.extend({ checkedAt: Instant, problem: z.string().nullable() }),
  errors: {},
});
export const OwnProviderDisconnect = contract({ name: 'own-providers.disconnect', input: z.object({ id: Id }), output: OwnProvider, errors: { approval_required: 'an internal agent' } });

export const LinksResolve = contract({
  name: 'links.resolve',
  input: z.object({ url: z.string() }),
  output: z.object({ target: z.string(), kind: z.string(), subAccountId: Id.nullable() }),
  errors: { not_found: 'no such link, or the host is no Brand\'s link domain' },
});

export { SearchQuery };

export const LinkDestination = z.union([
  z.object({ url: z.string() }),
  z.object({ projectId: Id, pageId: Id.optional() }),
  z.object({ formId: Id }),
  z.object({ bookingPageId: Id }),
  z.object({ reviewPage: z.literal(true) }),
  z.object({ appStore: z.enum(['ios', 'android']), url: z.string() }),
  z.object({ cardUserId: Id }),
]);

export const ShortLink = z.object({
  id: Id,
  name: z.string(),
  kind: z.enum(['short', 'qr', 'card']),
  destination: LinkDestination,
  target: z.string(),
  shortUrl: z.url(),
  qrUrl: z.url(),
  style: z.object({ foreground: z.string(), background: z.string(), logo: z.boolean() }),
  expiresAt: Instant.nullable(),
  fallbackUrl: z.string().nullable(),
  status: z.enum(['active', 'expired', 'deleted']),
  createdAt: Instant,
});

export const LinkCreate = contract({
  name: 'links.create',
  input: z.object({
    name: z.string().optional(),
    kind: z.enum(['short', 'qr']).optional(),
    destination: LinkDestination.optional(),
    style: z.object({ foreground: z.string().optional(), background: z.string().optional(), logo: z.boolean().optional() }).optional(),
    expiresAt: Instant.optional(),
    fallbackUrl: z.string().optional(),
    csvBase64: z.string().optional(),
  }),
  output: z.object({ link: ShortLink.nullable(), links: z.array(ShortLink), rejected: z.array(z.object({ row: z.number().int(), reason: z.string() })) }),
  errors: { forbidden: 'no create in sites', invalid_input: 'fields[].path "destination.url": not http or https, nor one of our pages (the message says which are allowed)' },
});

export const LinkUpdate = contract({
  name: 'links.update',
  input: z.object({ id: Id, name: z.string().optional(), destination: LinkDestination.optional(), style: z.object({ foreground: z.string().optional(), background: z.string().optional(), logo: z.boolean().optional() }).optional(), expiresAt: Instant.nullable().optional(), fallbackUrl: z.string().nullable().optional(), delete: z.boolean().optional() }),
  output: ShortLink,
  errors: { forbidden: 'no edit in sites', invalid_input: 'fields[].path "destination.url": not http or https' },
});

export const LinkQr = contract({
  name: 'links.qr.render',
  input: z.object({ id: Id, format: z.enum(['png', 'svg', 'pdf']) }),
  output: z.object({ contentType: z.string(), contentBase64: z.string(), encodes: z.string() }),
  errors: { forbidden: 'no view in sites' },
});

export const LinkStats = contract({
  name: 'links.stats',
  input: z.object({ id: Id, from: Instant, to: Instant, by: listParam(z.enum(['day', 'device', 'country', 'city'])).optional() }),
  output: z.object({
    scans: z.number().int(),
    clicks: z.number().int(),
    scanners: z.number().int(),
    rows: z.array(z.object({ key: z.record(z.string(), z.string().nullable()), scans: z.number().int(), clicks: z.number().int() })),
  }),
  errors: { forbidden: 'no view in sites', invalid_input: 'fields[].path "to": before "from"' },
});

export const WalletPass = z.object({
  id: Id,
  linkId: Id,
  platform: z.enum(['ios', 'android']),
  url: z.string(),
  organization: z.string(),
  logoUrl: z.string().nullable(),
  barcode: z.string(),
  voided: z.boolean(),
});

export const WalletPassCreate = contract({
  name: 'links.wallet-pass.create',
  input: z.object({ linkId: Id, platform: z.enum(['ios', 'android']) }),
  output: WalletPass,
  errors: { forbidden: 'no create in sites' },
});

export const WalletPassGet = contract({
  name: 'links.wallet-passes.get',
  input: z.object({ id: Id }),
  output: WalletPass,
  errors: { forbidden: 'no view in sites' },
});

export const Card = z.object({
  id: Id,
  userId: Id.nullable(),
  status: z.enum(['on', 'off', 'ended']),
  show: z.array(z.enum(['name', 'title', 'phone', 'email', 'photo', 'address', 'website'])),
  url: z.url(),
  qrUrl: z.url(),
  vcfUrl: z.url(),
  scans: z.number().int(),
  saves: z.number().int(),
});

export const CardUpdate = contract({
  name: 'links.cards.update',
  input: z.object({ userId: Id.optional(), business: z.boolean().optional(), on: z.boolean().optional(), show: z.array(z.enum(['name', 'title', 'phone', 'email', 'photo', 'address', 'website'])).optional(), phone: z.string().optional() }),
  output: Card,
  errors: { forbidden: "another User's card, unless an Admin", invalid_input: 'fields[].path "show": no way to reach the owner is left (the message says a card needs one)' },
});

const Loose = z.record(z.string(), z.unknown());
const later = (name: string, input: z.ZodType = Loose) => contract({ name, input, output: Loose, errors: {} });

export const DeviceSignIn = later('auth.device.sign-in', z.object({ code: z.string() }));
export const DeviceSignOut = later('auth.device.sign-out', z.object({}));
export const WorkingSet = later('mobile.working-set.manifest', z.object({}));
export const PushRegister = later('notifications.push.register', z.object({ token: z.string(), platform: z.enum(['ios', 'android']) }));
export const MobileLink = later('mobile.links.resolve', z.object({ url: z.string() }));
export const BrandedConfigure = later('branded-apps.configure');
export const BrandedBuild = later('branded-apps.build');
export const WebManifest = contract({
  name: 'web.manifest.get',
  input: z.object({}),
  output: z.object({ name: z.string(), short_name: z.string(), icons: z.array(z.object({ src: z.string() })).min(1), display: z.string(), start_url: z.string() }),
  errors: {},
});

export const ListingVersion = z.object({
  n: z.number().int(),
  name: z.string(),
  tagline: z.string().nullable(),
  description: z.string(),
  screenshots: z.array(z.string()),
  price: z.object({ kind: z.literal('free') }),
  supportContact: z.object({ email: z.string().nullable(), url: z.string().nullable() }),
  scopes: z.array(Scope),
  submittedAt: Instant,
});

export const Listing = z.object({
  developerAppId: Id,
  status: z.enum(['in-review', 'rejected', 'listed', 'unlisted']),
  live: ListingVersion.nullable(),
  pending: ListingVersion.nullable(),
  pendingState: z.enum(['in-review', 'rejected']).nullable(),
  reviewNote: z.string().nullable(),
  withdrawn: z.boolean(),
  takenDown: z.boolean(),
  hasPrivateLink: z.boolean(),
});

const MarketMoney = z.object({ amountMicros: z.number().int(), currency: z.string() });

export const MarketApp = z.object({
  developerAppId: Id,
  name: z.string(),
  tagline: z.string().nullable(),
  description: z.string(),
  screenshots: z.array(z.string()),
  scopes: z.array(z.object({ scope: Scope, sensitive: z.boolean() })),
  price: z.discriminatedUnion('kind', [z.object({ kind: z.literal('free') }), z.object({ kind: z.literal('resold'), amount: MarketMoney, interval: z.enum(['month', 'year']) })]),
  subscription: z.object({ id: Id, status: z.enum(['pending', 'active', 'past-due', 'cancelling', 'ended']), cancelAt: Instant.nullable() }).nullable(),
  supportContact: z.object({ email: z.string().nullable(), url: z.string().nullable() }),
  status: Listing.shape.status,
  rating: z.object({ average: z.number().nullable(), count: z.number().int() }),
  installed: z.boolean(),
  blocked: z.boolean(),
  own: z.boolean(),
  notice: z.string().nullable(),
  newScopes: z.array(Scope),
  reviews: z.array(z.object({ stars: z.number().int(), text: z.string(), at: Instant, mine: z.boolean() })),
  listing: Listing.nullable(),
});

export const MarketplaceList = contract({
  name: 'marketplace.apps.list',
  input: z.object({ query: z.string().optional(), developerAppId: Id.optional(), mine: z.boolean().optional(), cursor: z.string().optional(), limit: z.number().int().min(1).max(200).optional() }),
  output: z.object({ apps: z.array(MarketApp), cursor: z.string().nullable() }),
  errors: { forbidden: 'no view in Apps', not_found: 'developerAppId: an app not listed, not your own and not installed here' },
});

export const MarketplaceBlock = contract({
  name: 'marketplace.apps.block',
  input: z.object({ developerAppId: Id, blocked: z.boolean() }),
  output: z.object({ developerAppId: Id, blocked: z.boolean() }),
  errors: { forbidden: 'no manage-settings in Apps, or from a Sub-account' },
});

export const MarketplaceReview = contract({
  name: 'marketplace.reviews.create',
  input: z.object({ developerAppId: Id, stars: z.number().int().min(1).max(5), text: z.string() }),
  output: z.object({ id: Id, developerAppId: Id, stars: z.number().int(), text: z.string(), createdAt: Instant, updatedAt: Instant }),
  errors: { forbidden: 'no create in Apps', invalid_input: 'fields[].path "developerAppId": not installed here' },
});

const ListingContent = {
  name: z.string().optional(),
  tagline: z.string().optional(),
  screenshots: z.array(z.string()).optional(),
  price: z.object({ kind: z.enum(['free', 'paid']) }).optional(),
  scopes: z.array(Scope).optional(),
};
const SubmitOut = z.object({ listing: Listing, privateLinkToken: z.string().nullable() });

export const ListingSubmit = contract({
  name: 'marketplace.listings.submit',
  input: z.object({ developerAppId: Id, description: z.string(), supportContact: z.object({ email: z.string().optional(), url: z.string().optional() }), ...ListingContent }),
  output: SubmitOut,
  errors: {
    forbidden: 'no publish in Apps',
    invalid_input: 'fields[].path "supportContact" (or a field of it): missing; "price": paid listings come later; nothing is submitted',
    not_found: 'not one of your developer apps',
  },
});

export const ListingUpdate = contract({
  name: 'marketplace.listings.update',
  input: z.object({ developerAppId: Id, description: z.string().optional(), supportContact: z.object({ email: z.string().optional(), url: z.string().optional() }).optional(), listed: z.boolean().optional(), newPrivateLink: z.boolean().optional(), ...ListingContent }),
  output: SubmitOut,
  errors: { forbidden: 'no publish in Apps', invalid_input: 'fields[].path "price": paid listings come later', not_found: 'not one of your listings' },
});

export const ListingReview = contract({
  name: 'marketplace.listings.review',
  input: z.object({ developerAppId: Id, decision: z.enum(['approve', 'reject', 'take-down']), note: z.string().optional() }),
  output: z.object({ decision: z.unknown().nullable(), listing: Listing }),
  errors: { unknown_tool: 'anyone but our Operators', invalid_input: 'fields[].path "note": missing for a rejection or take-down' },
});

export const ResaleSet = contract({
  name: 'marketplace.resale.set',
  input: z.object({ developerAppId: Id, brandId: Id, price: MarketMoney, interval: z.enum(['month', 'year']).optional(), stop: z.boolean().optional() }),
  output: z.object({ developerAppId: Id, brandId: Id, price: MarketMoney, interval: z.enum(['month', 'year']), reselling: z.boolean() }),
  errors: { forbidden: 'no manage-settings in Reselling', invalid_input: 'fields[].path "price.amountMicros": below zero; nothing changes', not_found: 'an app neither listed nor your own' },
});

export const ImportStart = later('imports.start');
export const ImportGet = later('imports.get', z.object({ id: Id }));
export const ImportRemove = later('imports.remove', z.object({ id: Id }));


export const SessionGet = contract({
  name: 'session.get',
  input: z.object({}),
  output: z.object({
    principal: PrincipalRef,
    user: z.object({ id: Id, name: z.string(), email: EmailAddress, language: Locale }).nullable(),
    account: z.object({ id: Id, name: z.string() }),
    brand: z.object({ id: Id, name: z.string() }).nullable(),
    subAccountId: Id.nullable(),
    subAccounts: z.array(z.object({ id: Id, name: z.string(), roleName: z.string() })),
  }),
  errors: { unauthenticated: 'no session' },
});

export const StaffUser = z.object({
  id: Id,
  name: z.string(),
  email: z.string(),
  status: z.enum(['active', 'removed']),
  role: RoleRef.nullable(),
  phone: PhoneNumber.nullable(),
});

export const UsersList = contract({
  name: 'users.list',
  input: z.object({
    query: z.string().optional(),
    removed: z.boolean().optional(),
    cursor: z.string().optional(),
    limit: z.coerce.number().int().min(1).max(200).optional(),
  }),
  output: z.object({ users: z.array(StaffUser), cursor: z.string().nullable() }),
  errors: { forbidden: 'no view in Contacts' },
});

export const UsersUpdate = contract({
  name: 'users.update',
  input: z.object({ userId: Id.optional(), phone: z.string().nullable() }),
  output: StaffUser,
  errors: {
    forbidden: "another User's profile without manage settings in Users",
    invalid_input: 'fields[].path "phone": not a phone number (the message gives an example in E.164)',
    not_found: "not a User who works in the session's place",
  },
});

export const UsersGet = contract({
  name: 'users.get',
  input: z.object({ id: Id }),
  output: StaffUser,
  errors: { forbidden: 'no view in Contacts', not_found: 'not a User who works in the session\'s place' },
});

export { RecordRef, listParam };

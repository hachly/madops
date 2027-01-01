// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import type { BusinessEventInput, ChangeLine } from '@mados/outbox';
import type { ClientBase } from 'pg';
import type * as z from 'zod';
import type { AttemptLimit, Attempts } from './attempts.ts';
import type { ToolErrorBody } from './errors.ts';
import type { PrincipalKind, TenantContext } from './shared-shapes.ts';
import type { RecordVisibility } from './visibility.ts';

export type ActionClass = 'read' | 'reversible' | 'compensatable' | 'irreversible';

export const ROLE_ACTIONS = [
  'view',
  'create',
  'edit',
  'delete',
  'export',
  'send',
  'publish',
  'refund',
  'manage-settings',
] as const;
export type RoleAction = (typeof ROLE_ACTIONS)[number];

export type ToolScope = 'sub-account' | 'account' | 'either';

export const SURFACES = ['web', 'rest', 'mcp', 'cli', 'workflow', 'in-app-assistant'] as const;
export type Surface = (typeof SURFACES)[number];

export type SensitiveKind =
  | 'bulk-export'
  | 'bulk-send'
  | 'bulk-delete'
  | 'permanent'
  | 'keys-permissions-payments'
  | 'money-above-cap'
  | 'send-outside-limit'
  | 'untrusted-message';

export type Sensitivity<I> =
  | false
  | {
      kind: SensitiveKind;
      appliesTo?(input: I): boolean;
      agentsOnly?: true;
      agentsAtRunTime?: true;
    };

export interface CostEstimate {
  amountMicros: number;
  currency: string;
  description: string;
}

export type GuidePrice = (item: string, units: number) => number;

export interface ReserveRequest {
  item: string;
  units: number;
  subAccountId?: string;
  holdDays?: number;
}

export type Spends<I> =
  | false
  | {
      estimate(input: I, price?: GuidePrice): CostEstimate;
      reserve?(input: I): ReserveRequest | null;
      whenRefused?: 'refuse' | 'handler';
      named?(input: I): boolean;
    };

export type HeldReservation =
  | { status: 'reserved'; id: string; key: string; item: string; units: number; subAccountId: string | null }
  | { status: 'refused'; reason: string; message: string; item: string; units: number; subAccountId: string | null };

export interface CheckFor {
  tool?: string;
  permission?: { module: string; action: RoleAction };
  principal?: { kind: PrincipalKind; id: string; onBehalfOf?: string };
  subAccountId?: string | null;
  input?: unknown;
  surface?: Surface;
  queued?: boolean;
}

export type CheckedFor = { outcome: 'allow'; visibility: RecordVisibility } | { outcome: 'deny' | 'approval-required'; reason: string };

export interface ClientPlace {
  country: string | null;
  region: string | null;
  city: string | null;
}

export type UndoRule =
  | { tool: string; restoresPaused?: Readonly<Record<string, string | null>>; remadeAs?: Readonly<Record<string, string | null>>; leaves?: readonly string[] }
  | { none: string; leaves?: readonly string[] };

export interface RunsAs {
  principal: PrincipalKind;
  through: string;
  work: string;
  names?: { kind: string; table: string; column: string };
}

export type Exposure = 'all' | { closedTo: readonly Surface[]; reason: string };

export interface CopyRule {
  snapshots: 'copy' | 'not-applicable';
  sharedItems: 'link' | 'not-applicable';
  reason?: string;
}

export interface ActivityRecorder {
  change(line: ChangeLine): void;
  event(event: BusinessEventInput): void;
  readonly entryId: string;
  undoOf(entryId: string): void;
  keep(): void;
  standing(line: ChangeLine, entryId: string, events?: readonly BusinessEventInput[]): void;
  needed(right: { module: string; action: RoleAction; subAccountId: string | null }): void;
  readonly recorded: boolean;
}

export interface OperationInfo {
  id: string;
  replayed: boolean;
  derived: boolean;
  note?: string;
  entryId?: string;
}

export type CallResult =
  | { ok: true; data: unknown; operation: OperationInfo | null }
  | { ok: false; error: ToolErrorBody };

export interface NestedCallOptions {
  visitorFieldKeys?: readonly string[];
  key?: string;
  approvalId?: string;
  subAccountId?: string;
  asOwnAction?: true;
  sensitive?: { kind: SensitiveKind; reason: string };
  ourPrices?: true;
  ownRight?: true;
  underGrant?: string;
  codeScopes?: readonly string[];
}

export interface ToolCaller {
  call(name: string, input: unknown, options?: NestedCallOptions): Promise<CallResult>;
}

export type OutsideAgain = 'reads' | 'kept-answers' | 'checks-first';

export interface OutsideNever {
  never: string;
}

export interface OutsideOptions {
  limitSeconds?: number;
  again: OutsideAgain | OutsideNever;
}

export interface IngressRequest {
  body: string | null;
  headers: Readonly<Record<string, string>>;
  now?: number;
}

export interface VerifiedEvent {
  connectionId: string;
  accountId: string;
  subAccountId: string | null;
  eventId: string;
}

export interface SignedIngress<I = unknown, O = unknown> {
  verify(input: I, request: IngressRequest): Promise<VerifiedEvent | null>;
  replayed?(saved: O): O;
  quota?(input: I, request: IngressRequest): IngressQuota | null;
  afterRegionLoss?(input: I): 'keep' | 'refetch' | 'live';
  address?: {
    path: string;
    input(params: Readonly<Record<string, string>>, body: unknown): unknown;
    exists?(params: Readonly<Record<string, string>>): Promise<boolean>;
  };
}

export interface IngressQuota {
  key: string;
  calls: number;
  seconds: number;
  atOnce?: number;
}

export interface PublicToken {
  kind: string;
  value: string;
}

export interface VisitorEntry<I = unknown> {
  turnstile?: boolean;
  token(input: I): PublicToken | null;
  host?: true;
  portalHost?: true;
  formOn?: string;
  mayCall?: readonly string[];
  ownObject?: true;
  proves?: 'one-time-code';
  allowedHosts?(input: I, context: ToolContext): Promise<readonly string[]>;
}

export interface ToolContext {
  readonly visitorFieldKeys?: readonly string[];
  tenant: TenantContext;
  surface: Surface;
  now(): number;
  operationId: string | null;
  costEstimate: CostEstimate | null;
  db: ClientBase | null;
  activity: ActivityRecorder;
  visibility: RecordVisibility;
  visibilityIn(subAccountId: string): Promise<RecordVisibility>;
  sightOf?(principal: { kind: PrincipalKind; id: string; onBehalfOf?: string }, tool: string): Promise<RecordVisibility>;
  checkFor?(ask: CheckFor): Promise<CheckedFor>;
  callable?(tools: readonly string[]): Promise<ReadonlySet<string>>;
  reaches?(subAccountId: string): Promise<boolean>;
  report?(problem: unknown): void;
  visibilityAcross?(subAccountIds: readonly string[]): Promise<Map<string, RecordVisibility>>;
  grantId?: string;
  mayDo?(module: string, action: RoleAction): Promise<boolean>;
  mayTake?(module: string, action: RoleAction): Promise<boolean>;
  mayDoAll?(rights: readonly { module: string; action: RoleAction }[]): Promise<boolean[]>;
  keep(write: (db: ClientBase) => Promise<void>): void;
  approved?: boolean;
  approvalId?: string;
  throughCode?: string;
  tools: ToolCaller;
  enterCreatedAccount?(accountId: string): Promise<void>;
  enterSignedInUser?(ticketSha256: string): Promise<{ userId: string; brandId: string; authRequest: string }>;
  authorizeAs?(tool: string): Promise<void>;
  authorizeChange?(tools: readonly string[]): Promise<void>;
  claimIn?(db: ClientBase): Promise<void>;
  outside<T>(work: (tools: ToolCaller) => Promise<T>, options?: OutsideOptions): Promise<T>;
  readonly workWentOut?: boolean;
  reserve(ask: ReserveRequest): Promise<HeldReservation | null>;
  costs(cost: CostEstimate): Promise<void>;
  spendsOn(hold: { id: string; subAccountId?: string | null }, soFar: CostEstimate, options?: { spent?: boolean; next?: CostEstimate }): Promise<void>;
  shownPrices?(asks: readonly { item: string; units: number }[], ours: readonly ({ amountMicros: number; currency: string } | null)[]): Promise<({ amountMicros: number; currency: string } | null)[]>;
  ourPrices?: true;
  reservation?: HeldReservation | null;
  via?: readonly string[];
  chosen?: true;
  clientAddress?: string | null;
  clientPlace?: ClientPlace | null;
  visitorPage?: { hostname: string; response: string | null };
  clientAgent?: string | null;
  attempts: Attempts;
}

export class NeedsPerson extends Error {
  readonly kind: SensitiveKind;
  readonly count: number | undefined;
  readonly cost: CostEstimate | undefined;
  readonly later: boolean;
  constructor(kind: SensitiveKind, message: string, count?: number, cost?: CostEstimate, later = false) {
    super(message);
    this.name = 'NeedsPerson';
    this.kind = kind;
    this.count = count;
    this.cost = cost;
    this.later = later;
  }
}

export interface ToolDefinition<I extends z.ZodObject = z.ZodObject, O extends z.ZodObject = z.ZodObject> {
  name: string;
  endsAccess?: { journaled: string } | { none: string };
  title: string;
  description: string;
  input: I;
  output: O;
  scope: ToolScope;
  fromSubAccount?: string;
  refusesByContract?: { code: 'forbidden' | 'invalid_input' };
  runsAs?: RunsAs;
  stands?: { kind: string; keeps: readonly string[] };
  tables: readonly string[];
  actionClass: ActionClass;
  undo: UndoRule;
  caps: Readonly<Record<string, number>>;
  spends: Spends<z.output<I>>;
  permission: { module: string; action: RoleAction };
  needs?: readonly ToolNeed<z.output<I>>[];
  principals: readonly PrincipalKind[];
  sensitive: Sensitivity<z.output<I>>;
  owner?: true;
  consent: boolean;
  exposure: Exposure;
  copy: CopyRule;
  examples: readonly z.input<I>[];
  mcp?: { core?: boolean };
  askedAs?: readonly string[];
  ingress?: SignedIngress<z.output<I>, z.output<O>>;
  history?: true;
  shownOnce?: readonly string[];
  notShownOnce?: readonly string[];
  changesSignIn?: string;
  answersCredential?: string | false;
  ownCodeCredential?(input: z.output<I>): string;
  bearer?: { paths: readonly string[]; right: Exclude<RoleAction, 'view'> };
  appOwn?: true;
  callerOwn?: true;
  anyRole?: true;
  listsPlaces?: true;
  reportsOnPlaces?: true;
  forAgencies?: true;
  operatorOwn?: true;
  portalPart?: string;
  purges?: true;
  settles?: true;
  visitor?: VisitorEntry<z.output<I>>;
  attemptLimits?: readonly AttemptLimit[];
  nestedIn?: readonly string[];
  limitedObject?(input: z.output<I>, context: ToolContext): string | null | Promise<string | null>;
  answerReplay?(saved: z.output<O>, context: ToolContext, input: z.output<I>): Promise<z.input<O>>;
  nestedAuthority?: boolean;
  includes?: readonly string[];
  snapshot?: true;
  calls?: readonly string[] | 'any';
  forCode?(input: z.output<I>): string;
  platformCalls?: readonly string[];
  onEvents?: readonly string[];
  checkedBy?: string;
  accountIds?: readonly (keyof z.output<I> & string)[];
  accountShared?: readonly (keyof z.output<I> & string)[];
  performs?(input: z.output<I>): readonly PerformedAction[];
  handler(input: z.output<I>, context: ToolContext): Promise<z.input<O>>;
}

export interface ToolNeed<I> {
  action: RoleAction;
  module?: string;
  for: string;
  when?(input: I): boolean;
}

export interface PerformedAction {
  tool: string;
  input: unknown;
}

export type AnyTool = ToolDefinition;

export const OPERATOR_OWN_MODULES: readonly string[] = ['operator-access', 'operations'];

export function defineTool<I extends z.ZodObject, O extends z.ZodObject>(
  definition: ToolDefinition<I, O>,
): ToolDefinition<I, O> {
  return definition;
}

export function kept<T>(context: ToolContext, output: T): T {
  context.activity.keep();
  return output;
}

export function changes(tool: AnyTool): boolean {
  return tool.actionClass !== 'read';
}

export function isSensitive(tool: AnyTool, input: unknown): boolean {
  if (tool.sensitive === false) return false;
  return tool.sensitive.appliesTo ? tool.sensitive.appliesTo(input as never) : true;
}

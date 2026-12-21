// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

export type { AnyTool, IngressRequest, SignedIngress, ToolCaller, RunsAs, VerifiedEvent, RoleAction, Surface, ToolContext, ToolDefinition } from './define-tool.ts';
export { NeedsPerson, ROLE_ACTIONS, defineTool, isSensitive, kept, OPERATOR_OWN_MODULES } from './define-tool.ts';
export { rightInWords } from './right-words.ts';
export { answersAsMissing } from './hidden.ts';
export type { AccountStanding, ErrorCode, KeyEnded, ToolErrorBody } from './errors.ts';
export { createTurnstile, type Turnstile } from './turnstile.ts';
export { ToolError, UNAUTHENTICATED, httpStatus } from './errors.ts';
export { SIGNED_TIMESTAMP_TOLERANCE_MS, hmacIngress, signDelivery, signatureMatches, twilioSignatureMatches } from './ingress.ts';
export { uuidv7 } from './ids.ts';
export { claimsPart, readClaims, signClaims } from './signed.ts';
export { toolLinkPath } from './links.ts';
export { searchTools } from './search.ts';
export { appLink, fixPage, fixProblem, isAppPage } from './attention.ts';
export { refusedForOrigin } from './origins.ts';
export { UsageRecord, recordUsage } from './usage.ts';
export { bigWholeNumber, queryBoolean, wholeNumber } from './input-rules.ts';
export type { Registry } from './registry.ts';
export { indexTools } from './registry.ts';
export type { PrincipalKind, TenantContext } from './shared-shapes.ts';
export type { RecordVisibility } from './visibility.ts';
export { SEES_EVERYTHING, SEES_NOTHING, isRecordVisible } from './visibility.ts';

export * from '../runtime/index.ts';
export type { CliManifest } from './generators/cli.ts';
export { cliManifest } from './generators/cli.ts';
export { generateClientSource, typeText } from './generators/client.ts';
export type { JsonSchema } from './generators/json-schema.ts';
export { inputJsonSchema } from './generators/json-schema.ts';
export { SAID_ONCE, mcpName } from './generators/mcp.ts';
export { OPERATION_ID_HEADER, SUB_ACCOUNT_HEADER, VISITOR_SESSION_HEADER, restRoute } from './generators/rest.ts';

export { NoteStore, createNotesTools } from './sample/notes.ts';

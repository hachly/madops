// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import type { SystemEmailOverrides } from '@mados/shared';
import type { AnyTool, Runtime } from '@mados/tools';
import type { Pool } from 'pg';
import type { ImportSources } from './sources/port.ts';
import { type OwnProviderService } from './tools/own-providers.ts';
import { type RelayToolsOptions } from './tools/relay.ts';
import type { RelayLink } from './relay-link.ts';
import { type MailSender, type OutgoingEmail } from './worker.ts';
import { type ScriptFramesOptions } from './script-frames.ts';
import type { TenantDatabase } from '@mados/db';
import { type SearchIndexOptions } from '@mados/search';
import { type LivePublisher } from '@mados/live';
import type { AppClientService, PasswordService } from '@mados/identity';

export interface PlatformOptions {
  signupHosts?: readonly string[];
  installHost?: string | null;
  mcpHost?: string | null;
  parkedModules?: readonly string[];
  workspaceAppHost?: (place: { accountId: string; subAccountId: string }) => Promise<string | null>;
  pools: { migrator: Pool; app?: Pool };
  db?: TenantDatabase;
  now?: () => number;
  sendEmail: (email: OutgoingEmail) => Promise<unknown>;
  catalog?: () => readonly AnyTool[];
  scriptKey?: string;
  pollMs?: number;
  onError?: (error: unknown) => void;
  fetch?: (url: string, init: RequestInit) => Promise<Response>;
  linkKey?: string | Buffer;
  search?: { index: SearchIndexOptions; fresh?: boolean; idleMs?: number };
  ownProviders?: OwnProviderService;
  sipCarrierAccounts?: readonly string[];
  relay?: RelayLink;
  relaySignIn?: RelayToolsOptions['signIn'];
  relayOwnPayments?: RelayToolsOptions['openOwnPayments'];
  importSources?: ImportSources;
  sender?: (accountId: string, subAccountId: string | null, brandId?: string) => Promise<MailSender | null>;
  systemEmails?: (accountId: string, brandId: string) => Promise<SystemEmailOverrides>;
  fallbackDomain?: string;
  signupNotify?: string | null;
  passwords?: PasswordService;
  appClients?: AppClientService;
  live?: { publisher: LivePublisher; tokenSecret: string; url?: string | null; idleMs?: number };
  runtime?: () => Runtime;
  front?: (request: Request) => Promise<Response>;
  scriptFrames?: ScriptFramesOptions;
}
export { createGrantSeams, createSendLimitSource } from './seams.ts';
export { createAppSeams, type AppSeams } from './app-seams.ts';
export { createImportSource } from './imports.ts';
export { fakeImportSources, type FakeImportSources } from './sources/fake.ts';
export { EXAMPLE_SOURCE_KEY } from './tools/import-sources.ts';
export { webhookProvider } from './webhooks.ts';
export type { OwnProviderService } from './tools/own-providers.ts';
export { createRelayLink, either, readOwnPayments, takenRelayEvents, type RelayLink, type RelayLinkState } from './relay-link.ts';

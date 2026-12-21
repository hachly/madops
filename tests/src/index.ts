// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

export {
  boot,
  defaultTools,
  type BootOptions,
  type Harness,
  type PlacedVisitor,
  type PortalHost,
  type Session,
  type SessionOptions,
  type ToolDeps,
  type ToolFactory,
  type VisitorPlace,
} from './boot.ts';
export { loadGeneratedClient, type ClientFetch, type GeneratedClientModule } from './client.ts';
export { SETUP_TOKEN } from './modules/account.ts';
export {
  cloneTemplate,
  databaseTarget,
  dropDatabase,
  dropHarnessDatabases,
  endPool,
  serverUrl,
  templateTarget,
  type DatabaseTarget,
} from './database.ts';
export { cliDriver, mcpDriver, restDriver, type Driver, type DriverCallOptions, type DriverSurface, type Outcome } from './drivers.ts';
export {
  FakeProviderError,
  createFakeProviders,
  type Captured,
  type Charge,
  type EmailMessage,
  type FakeProviders,
  type SmsMessage,
} from './fakes.ts';
export {
  COMPUTER_TOOL,
  EU_REGIONS,
  FAKE_MODEL_PROVIDER,
  FAKE_SEARCH_PROVIDER,
  FakeAiError,
  MODEL_REGIONS,
  OWN_MODEL_PROVIDERS,
  REVIEWED_MCP_SERVERS,
  UNREVIEWED_MCP_URL,
  type BrowserAction,
  type BrowserPort,
  type BrowserProxy,
  type FakeBrowsers,
  type FakeMcp,
  type McpPort,
  type FakeModel,
  type FakeSearch,
  type ModelAnswer,
  type ModelCall,
  type ModelPort,
  type ModelReply,
  type ModelRequest,
  type SearchPort,
  EMBED_DIMENSIONS,
  fakeEmbedding,
} from './fakes-ai.ts';
export { ROOMS_PROVIDER, type FakeRoom, type FakeRooms, type RoomsPort } from './fakes-rooms.ts';
export { ROBOTS_REFUSE_ALL, type FakeSite, type FakeSites, type FixturePage } from './fakes-sites.ts';
export { standInApp } from './apps.ts';
export { createGrantStore, type GrantStore, type HarnessGrant } from './grants.ts';
export {
  composeOrder,
  defineHarnessModule,
  loadHarnessModules,
  type HarnessModule,
  type HarnessModuleDeps,
  type HarnessModuleParts,
  type HarnessRoute,
} from './modules/define.ts';
export { INSTALL_ACCOUNT, NEUTRAL_HOST, SEEDED_CARD, seedDatabase, seedFile, takeCardOff } from './seed.ts';
export { sensitiveStandIn } from './stand-ins.ts';
export { buildSeededDatabase, buildTemplate } from './template.ts';
export type { AccountInfo, BrandInfo, SubAccountInfo, UserInfo, World } from './world.ts';

// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import js from '@eslint/js';
import { defineConfig } from 'eslint/config';
import tseslint from 'typescript-eslint';
import boundaries from './tools/agent/eslint-boundaries.mjs';
import nullishMatch from './tools/agent/eslint-nullish.mjs';
import moneyThroughAsk from './tools/agent/eslint-money-through-ask.mjs';
import ownerDeclared from './tools/agent/eslint-owner-declared.mjs';
import signInDeclared from './tools/agent/eslint-sign-in-declared.mjs';
import sameValue from './tools/agent/eslint-same-value.mjs';
import internalAgents from './tools/agent/eslint-internal-agents.mjs';
import dialThroughGate from './tools/agent/eslint-dial-through-gate.mjs';
import carrierOutside from './tools/agent/eslint-carrier-outside.mjs';
import consentInputs from './tools/agent/eslint-consent-inputs.mjs';
import recordVisibility from './tools/agent/eslint-record-visibility.mjs';
import reachOnce from './tools/agent/eslint-reach-once.mjs';
import outsideAgain from './tools/agent/eslint-outside-again.mjs';
import dbAfterOutside from './tools/agent/eslint-db-after-outside.mjs';
import rowSnapshot from './tools/agent/eslint-row-snapshot.mjs';
import boundedDate from './tools/agent/eslint-bounded-date.mjs';
import design from './packages/ui/src/lint/plugin.ts';

const mados = { ...boundaries, rules: { ...boundaries.rules, 'nullish-match': nullishMatch, 'owner-declared': ownerDeclared, 'sign-in-declared': signInDeclared, 'money-through-ask': moneyThroughAsk, 'same-value': sameValue, 'internal-agents': internalAgents, 'dial-through-gate': dialThroughGate, 'carrier-outside': carrierOutside, 'one-transaction': carrierOutside, 'consent-inputs': consentInputs, 'record-visibility': recordVisibility, 'reach-once': reachOnce, 'outside-again': outsideAgain, 'db-after-outside': dbAfterOutside, 'row-snapshot': rowSnapshot, 'bounded-date': boundedDate } };

const MONEY_NOT_PROVIDER = {
  'packages/modules/wallet/src/follower.ts': "w.charge records usage in the Wallet's own ledger; no provider is asked",
};

const COERCE_BOOLEAN = {
  selector: "CallExpression[callee.property.name='boolean'][callee.object.property.name='coerce']",
  message: 'z.coerce.boolean() reads "false" as true: use queryBoolean() from @mados/tools, or z.boolean(); the runtime reads "true", "false", "1" and "0".',
};

const CLOCK_MESSAGE =
  "Not the process clock in product code: read context.now() (the call's clock), the module's own now from its composition, or the database's (now() in SQL, databaseNow() from @mados/db); performance.now() for a pace of this process.";
const PROCESS_CLOCK = [
  { selector: "CallExpression[callee.type='MemberExpression'][callee.object.name='Date'][callee.property.name='now']", message: CLOCK_MESSAGE },
  { selector: "NewExpression[callee.name='Date'][arguments.length=0]", message: CLOCK_MESSAGE },
  { selector: "CallExpression[callee.name='Date']", message: CLOCK_MESSAGE },
];

const FETCH_MESSAGE =
  "Not the global fetch in product code: a tenant's, an App's or a visitor's address goes through reachOut (@mados/code-runtime, the guarded reach). An endpoint we configure ourselves takes an injectable fetch, and its file is listed in eslint.config.mjs's FETCH_ALLOWED with why.";
const FETCH_ALLOWED = {
  'packages/platform/tools/src/turnstile.ts': "Cloudflare Turnstile's fixed Siteverify endpoint, with an injectable transport",
  'packages/platform/twilio/src/fx.ts': "the European Central Bank's fixed daily exchange-rate feed (www.ecb.europa.eu), with an injectable fetch",
  'apps/voice-worker/src/events.ts': 'our own API, at the address the worker is configured with',
  'apps/voice-worker/src/engines/planner.ts': "Vertex's generateContent for our own project, and Cloud Run's metadata server for its token",
  'apps/voice-worker/src/engines/llm-capture.ts': "the brain's own requests to Vertex or the Gemini API, which the Google plugin sends through it: a route with no response headers within its deadline is given up, and with PIPELINE_LLM_CAPTURE on one that hangs is logged",
  'apps/voice-worker/src/engines/fish-live.ts': "Fish Audio's agent API (api.fish.audio), with our own key, to open each call's session",
  'apps/voice-worker/src/engines/status.ts': "Fish Audio's credit (api.fish.audio), with our own key, so the Test call tab greys out the Fish engines when it has none",
  'apps/voice-worker/src/engines/elevenlabs-voices.ts': "ElevenLabs' voices API (api.elevenlabs.io), with our own key, and the worker's own main process on localhost, for the voices an agent can pick and a call's check of its voice",
  'packages/modules/ai/src/adapters.ts': "the model providers' fixed endpoints (Vertex AI, OpenAI, Anthropic)",
  'packages/platform/db/src/secrets.ts': "Secret Manager, Cloud KMS and the machine's metadata server",
  'packages/platform/identity/src/zitadel/client.ts': 'our own Zitadel instance, at its configured address',
  'packages/platform/identity/src/zitadel/passthrough.ts': 'our own Zitadel instance, at its configured address',
  'packages/platform/identity/src/zitadel/keys.ts': 'our own Zitadel instance, at its configured address',
  'packages/platform/journal/src/store.ts': "the recovery journal's Cloud Storage bucket and the machine's metadata server",
  'packages/platform/journal/src/inbound.ts': "the recovery region's Pub/Sub topic for raw inbound events, an endpoint of ours",
  'packages/platform/journal/src/objects.ts': "the cell's media bucket in Cloud Storage, an endpoint of ours (a single-tenant restore's soft delete)",
  'packages/platform/search/src/meili.ts': 'our own Meilisearch server, at its configured address',
};

const DATE_SETTER_MESSAGE =
  'Month and year arithmetic overflows short months and 29 February: use addMonths or monthsAfter from @mados/shared (local-time.ts).';
const DATE_SETTERS = { selector: "CallExpression[callee.type='MemberExpression'][callee.property.name=/^set(UTC)?(Month|FullYear)$/]", message: DATE_SETTER_MESSAGE };

const SPREAD_MESSAGE =
  "Spreading an array into a call's arguments overflows the stack on large arrays (a tenant's Records): loop (for (const x of xs) out.push(x)), or reduce for Math.max and Math.min.";
const SPREAD_CALLS = [
  { selector: "CallExpression[callee.type='MemberExpression'][callee.property.name=/^(push|unshift)$/] > SpreadElement", message: SPREAD_MESSAGE },
  { selector: "CallExpression[callee.object.name='Math'][callee.property.name=/^(max|min)$/] > SpreadElement", message: SPREAD_MESSAGE },
];

const AGENT_LISTS = {
  'packages/shared/src/tenancy.ts': 'the one list, INTERNAL_AGENTS, and the helpers asking it',
};

const OWN_SIGHT_RULES = {
  'packages/modules/phone/src/common.ts': 'a call tied to no Contact is no Record: a User sees it when they made or took it',
};

const SAME_VALUE_OPEN = {
  'packages/modules/ai/src/voice/tools.ts': "its module's owner",
  'packages/modules/brands/src/store.ts': "its module's owner",
  'packages/modules/platform/src/worker.ts': "its module's owner",
};

const NOT_ROWS = {};

export default defineConfig(
  {
    ignores: ['**/node_modules/', '**/.check/', '**/.turbo/', '**/dist/', '**/coverage/', '.verify/', 'packages/platform/code-runtime/sandbox/', '**/*.scratch.test.ts', '**/*.scratch.test.tsx', 'apps/web/public/'],
  },
  js.configs.recommended,
  tseslint.configs.recommendedTypeChecked,
  {
    languageOptions: {
      parserOptions: {
        projectService: true,
        tsconfigRootDir: import.meta.dirname,
      },
    },
    plugins: { mados },
    rules: {
      'no-undef': 'off',
      'no-empty': ['error', { allowEmptyCatch: true }],
      'mados/boundaries': 'error',
      'mados/nullish-match': 'error',
      'mados/owner-declared': 'error',
      'mados/sign-in-declared': 'error',
      '@typescript-eslint/consistent-type-imports': 'error',
      '@typescript-eslint/no-floating-promises': 'error',
      'no-restricted-syntax': ['error', COERCE_BOOLEAN],
    },
  },
  {
    files: ['packages/**/src/**/*.{ts,tsx,mjs}'],
    ignores: ['**/*.test.ts', '**/*.scratch.test.ts'],
    rules: {
      'no-restricted-syntax': ['error', COERCE_BOOLEAN, ...PROCESS_CLOCK, DATE_SETTERS, ...SPREAD_CALLS],
    },
  },
  {
    files: ['apps/*/src/**/*.{ts,tsx,mjs}', 'packages/**/src/**/*.{ts,tsx,mjs}'],
    ignores: ['**/*.test.ts', '**/*.scratch.test.ts'],
    rules: {
      'mados/bounded-date': 'error',
    },
  },
  {
    files: ['apps/**/src/**/*.{ts,tsx,mjs}', 'packages/**/src/**/*.{ts,tsx,mjs}', 'packages/platform/tools/runtime/**/*.ts'],
    ignores: ['**/*.test.ts', '**/*.test.tsx', '**/*.scratch.test.ts', '**/*.scratch.test.tsx'],
    rules: {
      'mados/reach-once': 'error',
    },
  },
  {
    files: ['apps/*/src/**/*.{ts,tsx,mjs}', 'packages/**/src/**/*.{ts,tsx,mjs}'],
    ignores: ['**/*.test.ts', '**/*.test.tsx', '**/*.scratch.test.ts', '**/*.scratch.test.tsx', '**/*.generated.ts', 'apps/web/**', 'packages/ui/**'],
    rules: {
      'mados/outside-again': 'error',
      'mados/db-after-outside': 'error',
    },
  },
  {
    files: ['apps/**/src/**/*.{ts,tsx,mjs}'],
    ignores: ['**/*.test.ts', '**/*.test.tsx', '**/*.scratch.test.ts', '**/*.scratch.test.tsx'],
    rules: {
      'no-restricted-syntax': ['error', COERCE_BOOLEAN, ...SPREAD_CALLS],
    },
  },
  {
    files: ['apps/*/src/**/*.{ts,tsx,mjs}', 'packages/**/src/**/*.{ts,tsx,mjs}'],
    ignores: ['**/*.test.ts', '**/*.scratch.test.ts', '**/*.generated.ts', 'apps/web/**', 'packages/ui/**', ...Object.keys(FETCH_ALLOWED)],
    rules: {
      'no-restricted-globals': ['error', { name: 'fetch', message: FETCH_MESSAGE }],
      'no-restricted-properties': ['error', { object: 'globalThis', property: 'fetch', message: FETCH_MESSAGE }, { object: 'window', property: 'fetch', message: FETCH_MESSAGE }],
    },
  },
  {
    files: ['apps/*/src/**/*.{ts,tsx,mjs}', 'packages/**/src/**/*.{ts,tsx,mjs}'],
    ignores: ['**/*.test.ts', '**/*.scratch.test.ts', '**/*.generated.ts', 'apps/web/**', 'packages/ui/**', ...Object.keys(MONEY_NOT_PROVIDER)],
    rules: {
      'mados/money-through-ask': 'error',
    },
  },
  {
    files: ['apps/*/src/**/*.{ts,tsx,mjs}', 'packages/**/src/**/*.{ts,tsx,mjs}'],
    ignores: ['**/*.test.ts', '**/*.scratch.test.ts', '**/*.generated.ts', ...Object.keys(AGENT_LISTS)],
    rules: {
      'mados/internal-agents': 'error',
    },
  },
  {
    files: ['apps/*/src/**/*.{ts,tsx,mjs}', 'packages/**/src/**/*.{ts,tsx,mjs}'],
    ignores: ['**/*.test.ts', '**/*.scratch.test.ts', '**/*.generated.ts'],
    rules: {
      'mados/dial-through-gate': 'error',
    },
  },
  {
    files: ['packages/modules/*/src/tools/**/*.ts'],
    ignores: ['**/*.test.ts', '**/*.scratch.test.ts', '**/*.generated.ts'],
    rules: {
      'mados/one-transaction': ['error', { objects: ['db'], methods: ['withTenant', 'withTenantClient'], what: 'a second transaction on the pool' }],
    },
  },
  {
    files: ['packages/modules/phone/src/**/*.ts'],
    ignores: ['**/*.test.ts', '**/*.scratch.test.ts', '**/*.generated.ts'],
    rules: {
      'mados/carrier-outside': 'error',
    },
  },
  {
    files: ['packages/modules/marketing/src/**/*.ts'],
    ignores: ['**/*.test.ts', '**/*.scratch.test.ts', '**/*.generated.ts', 'packages/modules/marketing/src/networks/**'],
    rules: {
      'mados/carrier-outside': [
        'error',
        {
          what: 'the network',
          objects: ['network', 'site', 'port', 'listings', 'provider', 'feeds'],
          methods: ['connect', 'revoke', 'reviews', 'reply', 'deleteReply', 'report', 'get', 'update', 'remove', 'posts', 'publicAccount', 'find', 'read', 'publish', 'setStatus', 'ads', 'clicks', 'createAudience', 'replaceAudience', 'lookalike', 'sendConversion', 'leads'],
        },
      ],
    },
  },
  {
    files: ['apps/*/src/**/*.{ts,tsx,mjs}', 'packages/**/src/**/*.{ts,tsx,mjs}'],
    ignores: ['**/*.test.ts', '**/*.scratch.test.ts', '**/*.generated.ts', 'apps/web/**', 'packages/ui/**', 'packages/modules/contacts/**'],
    rules: {
      'mados/consent-inputs': 'error',
    },
  },
  {
    files: ['apps/*/src/**/*.{ts,tsx,mjs}', 'packages/**/src/**/*.{ts,tsx,mjs}'],
    ignores: ['**/*.test.ts', '**/*.scratch.test.ts', '**/*.generated.ts', 'apps/web/**', 'packages/ui/**', 'packages/platform/tools/**', 'packages/platform/record-core/**', 'packages/platform/roles/**', ...Object.keys(OWN_SIGHT_RULES)],
    rules: {
      'mados/record-visibility': 'error',
    },
  },
  {
    files: ['packages/**/src/**/*.{ts,tsx,mjs}'],
    ignores: ['**/*.test.ts', '**/*.scratch.test.ts', '**/*.generated.ts', 'packages/ui/**', ...Object.keys(NOT_ROWS)],
    rules: {
      'mados/row-snapshot': 'error',
    },
  },
  {
    files: ['packages/**/src/**/*.{ts,tsx,mjs}'],
    ignores: ['**/*.test.ts', '**/*.scratch.test.ts', '**/*.generated.ts', 'packages/ui/**', ...Object.keys(SAME_VALUE_OPEN)],
    rules: {
      'mados/same-value': 'error',
    },
  },
  {
    files: ['apps/web/src/**/*.{ts,tsx}', 'packages/ui/src/**/*.{ts,tsx}'],
    ignores: ['**/*.test.ts', '**/*.generated.ts', 'packages/ui/src/lint/**', 'packages/ui/src/tokens/**', 'packages/ui/src/styles/**'],
    plugins: { design },
    rules: {
      'design/no-raw-styles': 'error',
      'design/no-literal-text': 'error',
    },
  },
  {
    files: ['packages/ui/src/gallery/**'],
    rules: { 'design/no-literal-text': 'off' },
  },
  {
    files: ['tools/agent/**/*.{mjs,cjs}'],
    rules: {
      '@typescript-eslint/no-unsafe-assignment': 'off',
      '@typescript-eslint/no-unsafe-member-access': 'off',
      '@typescript-eslint/no-unsafe-argument': 'off',
      '@typescript-eslint/no-unsafe-call': 'off',
      '@typescript-eslint/no-unsafe-return': 'off',
    },
  },
  {
    files: ['tools/agent/**/*.cjs'],
    languageOptions: { sourceType: 'commonjs' },
    rules: { '@typescript-eslint/no-require-imports': 'off' },
  },
);

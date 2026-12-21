// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { type ModelChoice } from './gateway.ts';
export { type ModelPort, type ModelRequest, type SearchPort } from './ports.ts';
export { AGENT_OWN_TOOLS, createLiveAgentSource } from './agents/principal.ts';
export { vertexGroundedSearch } from './grounded-search.ts';
export { MODEL_SEAM, forModels, ownKeyModelPort, relayModelPort, vertexModelPort } from './adapters.ts';
export { type RoomsPort } from './voice/ports.ts';
export { sipKeys } from './voice/sip-carrier.ts';
export { ROOMS_RECEIVE } from './voice/tools.ts';
export { ROOMS_SEAM, relayRoomsEvents, relayRoomsPort } from './voice/relay.ts';

export const DEFAULT_MODELS: ModelChoice = {
  text: 'gemini-3.8-flash',
  image: 'gemini-nano-banana-2.1',
  transcribe: 'gemini-3.8-flash',
  speech: 'gemini-2.5-flash-preview-tts',
  embed: 'text-embedding-005',
  video: 'veo-3.1-generate-001',
};

export const DEFAULT_PRO_MODEL = 'gemini-4-argon';

// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

export const AI_FEATURES = ['assistant', 'live-agents', 'workflow-steps', 'routines', 'drafting', 'call-summaries', 'web-search'] as const;
export type AiFeature = (typeof AI_FEATURES)[number];

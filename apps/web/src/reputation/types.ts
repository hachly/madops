// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import type { ToolOutput } from '../api/tools.generated.ts';

export type Review = ToolOutput<'reviews.list'>['reviews'][number];
export type ReviewSource = ToolOutput<'review-sources.list'>['sources'][number];
export type ReviewRequest = ToolOutput<'review-requests.list'>['requests'][number];
export type RequestSettings = ToolOutput<'review-requests.settings.get'>;
export type ChannelSettings = RequestSettings['sms'];
export type Channel = ReviewRequest['channel'];

export const REVIEW_READS = ['reviews.list', 'reviews.get', 'reviews.summary.get', 'reputation.overview.get'] as const;
export const REQUEST_READS = ['review-requests.list', 'reviews.list', 'reputation.overview.get'] as const;
export const SOURCE_READS = ['review-sources.list', 'review-sources.get', 'review-requests.settings.get', 'review-pages.get', 'reputation.overview.get'] as const;

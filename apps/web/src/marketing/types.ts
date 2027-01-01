// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

export const CAMPAIGN_TYPES = ['social', 'email', 'ad', 'profile-post'] as const;
export type CampaignType = (typeof CAMPAIGN_TYPES)[number];

export type CampaignStatus = 'draft' | 'waiting-approval' | 'scheduled' | 'publishing' | 'published' | 'partly-published' | 'failed' | 'sending' | 'sent' | 'paused' | 'cancelled' | 'removed';
export const STATUS_FILTERS = ['draft', 'waiting-approval', 'scheduled', 'sent', 'failed'] as const;
export type ApprovalState = 'none' | 'requested' | 'approved' | 'rejected';

export type SentTo = { count: number; of: number } | null;

export interface CalendarItem {
  id: string;
  type: CampaignType;
  name: string;
  status: CampaignStatus;
  at: string;
  scheduledAt: string | null;
  endsAt: string | null;
  accountIds: string[];
  tags: string[];
  approval: ApprovalState;
  outside: boolean;
  summary: string;
  sentTo: SentTo;
  seriesId?: string | null;
}

export interface ReviewLink {
  id: string;
  email: string;
  status: 'active' | 'revoked';
  expiresAt: string;
  expired: boolean;
}

export interface ApprovalRequest {
  requestId: string;
  status: 'waiting' | 'approved' | 'rejected' | 'withdrawn';
  contentVersion: number;
  approverIds: string[];
  message: string;
  requestedBy: string;
  requestedAt: string;
  decidedBy: string | null;
  decider: string | null;
  decidedAt: string | null;
  comment: string | null;
  reviewLinks: ReviewLink[];
  clientReviewEmail?: string | null;
  staffReview?: { userId: string; name: string; at: string; comment: string; recommendation: 'approve' | 'reject'; contentVersion: number } | null;
}

export interface SocialAccount {
  id: string;
  network: string;
  networkLabel: string;
  kind: 'page' | 'profile' | 'business-profile' | 'short-video';
  name: string;
  status: 'connected' | 'needs-reconnect' | 'disconnected';
  statusReason: string | null;
  ownCredentials: boolean;
  connectedAt: string;
}

export interface AccountGroup {
  id: string;
  name: string;
  accountIds: string[];
}

export interface PostRules {
  maxText: number;
  maxImages: number;
  maxVideos: number;
  maxVideoSeconds: number | null;
  maxBytes: number | null;
  needsMedia: boolean;
  firstComment: boolean;
}

export interface PostMedia {
  fileId: string | null;
  url: string;
  kind: 'image' | 'video';
  seconds: number | null;
  bytes: number | null;
  name: string;
}

export interface PostVersion {
  text?: string;
  media?: PostMedia[];
  firstComment?: string | null;
  options?: Record<string, string | number | boolean | null>;
}

export interface PostTarget {
  accountId: string;
  status: 'pending' | 'queued' | 'waiting-reconnect' | 'published' | 'failed' | 'unknown' | 'removed' | 'cancelled';
  reason: string | null;
  url: string | null;
  publishedAt: string | null;
}

export interface SocialPost {
  id: string;
  status: CampaignStatus;
  scheduledAt: string | null;
  accountIds: string[];
  editableAccountIds: string[] | null;
  text: string;
  media: PostMedia[];
  link: string | null;
  firstComment: string | null;
  versions: Record<string, PostVersion>;
  notes: string;
  tags: string[];
  approval: ApprovalState;
  approvalComment: string | null;
  contentVersion: number;
  outside: boolean;
  seriesId: string | null;
  targets: PostTarget[];
  figures: Record<string, number>;
  publishedAt: string | null;
  createdAt: string;
  updatedAt: string;
  approvalRequest?: ApprovalRequest | null;
}

export const NOT_GONE: readonly CampaignStatus[] = ['draft', 'waiting-approval', 'scheduled', 'failed'];

export const CAMPAIGN_READS = ['campaigns.list', 'campaigns.get', 'social.posts.list', 'social.posts.get', 'email-campaigns.get', 'ads.get', 'ads.list'] as const;

export type Tone = 'neutral' | 'accent' | 'danger' | 'warning' | 'success';

export const STATUS_TONE: Record<string, Tone> = {
  draft: 'neutral',
  'waiting-approval': 'warning',
  scheduled: 'accent',
  publishing: 'accent',
  sending: 'accent',
  published: 'success',
  sent: 'success',
  'partly-published': 'warning',
  failed: 'danger',
  paused: 'neutral',
  cancelled: 'neutral',
  removed: 'neutral',
  connected: 'success',
  'needs-reconnect': 'danger',
  disconnected: 'neutral',
  pending: 'neutral',
  queued: 'accent',
  'waiting-reconnect': 'warning',
  unknown: 'warning',
  active: 'success',
  revoked: 'neutral',
  requested: 'warning',
  approved: 'success',
  rejected: 'danger',
};

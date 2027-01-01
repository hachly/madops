// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import type { ToolOutput } from '../api/tools.generated.ts';
import type { Money } from '../money/common.tsx';
import type { PlanVisits } from '../shared/visits.tsx';

export const LESSON_KINDS = ['text', 'video', 'audio', 'file', 'page', 'quiz', 'assignment'] as const;
export type LessonKind = (typeof LESSON_KINDS)[number];

export type ReleaseNeeds = 'complete' | 'quiz-passed' | 'assignment-approved';
export type Release = { kind: 'immediate' } | { kind: 'date'; at: string } | { kind: 'days'; days: number } | { kind: 'after-previous' } | { kind: 'after-lesson'; lessonId: string; needs: ReleaseNeeds };

export type Quiz = NonNullable<ToolOutput<'memberships.assessments.update'>['quiz']>;
export type Question = Quiz['questions'][number];

export interface Lesson {
  id: string;
  moduleId: string;
  name: string;
  position: number;
  kind: LessonKind;
  body: string;
  videoId: string | null;
  fileIds: string[];
  pageId: string | null;
  release: Release;
  quiz: Quiz | null;
  assignment: { instructions: string } | null;
}

export interface CourseModule {
  id: string;
  name: string;
  position: number;
  release: Release;
  lessons: Lesson[];
}

export interface Course {
  id: string;
  name: string;
  description: string;
  coverUrl: string | null;
  status: 'draft' | 'published';
  comments: boolean;
  autoAdvance: boolean;
  certificateTemplateId: string | null;
  modules: CourseModule[];
  lessonCount: number;
  deletedAt: string | null;
  version: number;
}

export const ITEM_KINDS = ['course', 'community', 'channel', 'page', 'event', 'file'] as const;
export type ItemKind = (typeof ITEM_KINDS)[number];
export interface OfferItem {
  kind: ItemKind;
  id: string;
}

export interface Plan {
  id: string;
  offerId: string;
  name: string;
  amount: Money;
  recurring: { interval: 'day' | 'week' | 'month' | 'year'; every: number; payments?: number | undefined } | null;
  trialDays: number;
  visits: PlanVisits | null;
  status: 'on-sale' | 'withdrawn';
  priceId: string | null;
}

export interface Offer {
  id: string;
  name: string;
  description: string;
  status: 'draft' | 'published';
  items: OfferItem[];
  paid: boolean;
  plans: Plan[];
  opensAt: string | null;
  closesAt: string | null;
  accessDays: number | null;
  hidden: boolean;
  oncePerPerson: boolean;
  paymentAccountId: string | null;
  upsellOfferId: string | null;
  physical: boolean;
  mature: boolean;
  version: number;
}

export type MemberStatus = 'invited' | 'active' | 'removed' | 'deleted';
export interface Member {
  contactId: string;
  name: string | null;
  status: MemberStatus;
  invitedAt: string | null;
  joinedAt: string | null;
  removedAt: string | null;
}

export type EntitlementSource = 'hand' | 'purchase' | 'workflow' | 'import' | 'store' | 'level' | 'app';
export type EntitlementStatus = 'active' | 'paused' | 'scheduled' | 'expired' | 'revoked' | 'refunded' | 'removed' | 'deleted' | 'cancelled';
export interface Entitlement {
  id: string;
  contactId: string;
  offerId: string | null;
  offerName: string | null;
  item: OfferItem | null;
  source: EntitlementSource;
  grantedBy: { kind: string; id: string; onBehalfOf?: string } | null;
  status: EntitlementStatus;
  startsAt: string;
  endsAt: string | null;
  endedAt: string | null;
  paid: boolean;
  subscriptionId: string | null;
}

export interface Channel {
  id: string;
  communityId: string;
  name: string;
  description: string;
  kind: 'open' | 'private' | 'announcement';
  premium: boolean;
  memberIds: string[];
  position: number;
}

export type ModerationRule = { id: string; kind: 'words'; words: string[]; on: boolean } | { id: string; kind: 'links-from-new-members'; days: number; on: boolean };
export interface WelcomeStep {
  id: string;
  label: string;
  kind: 'introduce' | 'post' | 'lesson' | 'event' | 'custom';
  lessonId: string | null;
}

export interface JoinQuestion {
  key: string;
  label: string;
  type: 'text' | 'choice' | 'checkbox';
  required?: boolean;
  multiline?: boolean;
  options?: string[];
}

export interface Community {
  id: string;
  name: string;
  description: string;
  coverUrl: string | null;
  joinPolicy: 'invite' | 'request' | 'open';
  questions: string[];
  fields: JoinQuestion[];
  listed: boolean;
  allowDms: boolean;
  terms: string;
  ownerId: string | null;
  hostIds: string[];
  mature: boolean;
  rules: ModerationRule[];
  welcome: { on: boolean; message: string; hostId: string | null; steps: WelcomeStep[] };
  channels: Channel[];
  version: number;
}

export interface MemberPage {
  id: string;
  name: string;
  projectId: string;
  pageId: string;
  offerIds: string[];
  status: 'draft' | 'published';
  url: string | null;
  publishedAt: string | null;
}

export interface Video {
  id: string;
  name: string;
  status: 'uploading' | 'processing' | 'ready' | 'failed';
  failure: string | null;
  sizeBytes: number;
  durationSeconds: number | null;
  renditions: { name: string; height: number; width: number; bandwidth: number }[];
  hasThumbnail: boolean;
  captions: { language: string; label: string; status: 'draft' | 'published'; source: 'upload' | 'generated' }[];
  createdAt: string;
  deletedAt: string | null;
}

export interface Attempt {
  id: string;
  contactId: string;
  courseId: string;
  lessonId: string;
  kind: 'quiz' | 'assignment';
  attempt: number;
  scorePercent: number | null;
  passed: boolean | null;
  status: 'marked' | 'submitted' | 'approved' | 'rejected';
  comment: string | null;
  retakesLeft: number | null;
  reviewedAt: string | null;
  createdAt: string;
  submission: { text: string | null; fileIds: string[]; answers: Record<string, number | number[]> | null };
}

export interface Portal {
  portalId: string;
  slug: string;
  url: string | null;
  enabled: boolean;
  published: boolean;
  publishedAt: string | null;
  name: string | null;
  parts: Record<PortalPart, boolean>;
  emails: { invite: { subject: string; body: string }; signIn: { subject: string; body: string } };
  domain: string | null;
  membersMayCancel: boolean;
  uploads: { folderId: string | null; limitMb: number };
  calendarIds: string[];
  assistantAgentId: string | null;
  assistantWidgetKey: string | null;
  homePageId: string | null;
  version: number;
}

export const PORTAL_PARTS = ['courses', 'communities', 'pages', 'events', 'invoices', 'files', 'bookings', 'tickets', 'catalogue'] as const;
export type PortalPart = (typeof PORTAL_PARTS)[number];

export const COURSE_READS = ['memberships.courses.list', 'memberships.courses.get'] as const;
export const OFFER_READS = ['memberships.offers.list', 'memberships.offers.get', 'memberships.entitlements.list', 'memberships.members.list', 'memberships.portal.get'] as const;
export const MEMBER_READS = ['memberships.members.list', 'memberships.members.get', 'memberships.entitlements.list', 'memberships.progress.get'] as const;

// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import type { Condition, FormField } from '@mados/shared/form-fields';

export type { FormField };

export interface FormDesign {
  layout?: 'one-page' | 'one-at-a-time';
  title?: string | null;
  intro?: string;
  logo?: string;
  cover?: string;
  background?: string;
  width?: number;
  card?: boolean;
  columns?: 1 | 2;
  inputStyle?: 'box' | 'line';
  labels?: 'top' | 'left' | 'hidden';
  spacing?: number;
  tokens?: Record<string, string>;
  fonts?: { family: string; url: string; weight?: string; style?: 'normal' | 'italic' }[];
}

export interface ScoreRange {
  from: number;
  to: number;
  result: string;
  title?: string;
  colour?: string;
  button?: { text: string; url: string };
}

export interface Scoring {
  mode: 'points' | 'right-wrong' | 'category';
  ranges: ScoreRange[];
  categories: string[];
  saveTo: string | null;
}

export interface Form {
  id: string;
  projectId: string;
  kind: 'form' | 'survey' | 'quiz';
  name: string;
  status: 'draft' | 'published' | 'closed';
  fields: FormField[];
  notify: string[] | null;
  emailTo: string[];
  contactless: boolean;
  paymentAccountId: string | null;
  themeId: string | null;
  css: string;
  url: string | null;
  opensAt: string | null;
  closesAt: string | null;
  closedMessage: string | null;
  submitText: string | null;
  after: { message: string } | { url: string } | null;
  slides: { id: string; jumpTo: { when: Condition | null; slide: string }[] }[];
  scoring: Scoring | null;
  design: FormDesign | null;
  previewUrl: string;
  version: number;
  changed: boolean;
  warnings: { field: string | null; message: string }[];
}

export interface Submission {
  id: string;
  formId: string;
  contactId: string | null;
  answers: Record<string, unknown>;
  pageUrl: string | null;
  source: { referrer: string | null; utm: Record<string, string>; click: { id: string; kind: string } | null };
  status: 'finished' | 'partial' | 'spam';
  orderId: string | null;
  unused: { key: string | null; reason: string }[];
  at: string;
}

export const EMBED_MODES = ['inline', 'popup-click', 'popup-timer', 'popup-exit', 'sticky-bar'] as const;
export type EmbedMode = (typeof EMBED_MODES)[number];

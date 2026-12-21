// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import type { TemplateCard, TemplateType } from '@mados/shared/templates';
import {
  BadgeCheck,
  Blocks,
  ClipboardList,
  CircleHelp,
  Camera,
  FileSignature,
  FileText,
  FolderKanban,
  Funnel,
  Globe,
  LayoutDashboard,
  LayoutTemplate,
  ListChecks,
  Mail,
  Megaphone,
  MessageCircle,
  Newspaper,
  Package,
  Quote,
  ReceiptText,
  Shapes,
  Store,
  TextQuote,
  Video,
  Workflow,
  type LucideIcon,
} from 'lucide-react';
import type { ComponentType, ReactNode } from 'react';
import type { AppContextValue } from '../../app-context.tsx';
import type { MessageKey } from '../../i18n/translator.ts';
import { useAdExtras } from './kinds/ad.tsx';
import { DOCUMENT_PREVIEW } from './kinds/document.tsx';
import { EMAIL_LAYOUT_PREVIEW, EMAIL_LAYOUT_THUMB, EMAIL_PREVIEW, EMAIL_THUMB } from './kinds/email.tsx';

export interface TemplateFacet {
  key: string;
  label: string;
  options: readonly { value: string; label: string; count: number }[];
}

export interface TemplateSort {
  key: string;
  label: string;
  compare: (a: TemplateCard, b: TemplateCard) => number;
}

export interface TemplateColumn {
  key: string;
  label: string;
  cell: (card: TemplateCard) => ReactNode;
  end?: boolean;
}

export interface TemplateExtras {
  categories?: readonly { name: string; count: number }[];
  facets?: readonly TemplateFacet[];
  facetValue?: (card: TemplateCard, key: string) => string | null;
  sorts?: readonly TemplateSort[];
  art?: (card: TemplateCard) => ReactNode;
  favourite?: { is: (card: TemplateCard) => boolean; toggle: (card: TemplateCard) => void };
  meta?: (card: TemplateCard) => ReactNode;
  columns?: readonly TemplateColumn[];
}

export type PreviewDevice = 'desktop' | 'tablet' | 'phone';
export const PREVIEW_WIDTHS: Readonly<Record<PreviewDevice, string>> = { desktop: 'w-full', tablet: 'w-full max-w-3xl', phone: 'w-full max-w-sm' };

export interface TemplateKindPreview {
  has: (card: TemplateCard) => boolean;
  devices: readonly PreviewDevice[];
  Body: ComponentType<{ card: TemplateCard; device: PreviewDevice }>;
}

export interface TemplateKindThumb {
  has: (card: TemplateCard) => boolean;
  Body: ComponentType<{ card: TemplateCard; fallback: ReactNode }>;
}

export type TemplateContext = Readonly<Record<string, string>>;

export interface TemplateKind {
  icon: LucideIcon;
  scope: 'sub-account' | 'either';
  group: 'sites' | 'marketing' | 'messaging' | 'work';
  home: { at: 'sub-account'; path: string } | { at: 'agency'; path: string };
  useExtras?: (enabled: boolean, context: TemplateContext) => TemplateExtras | null;
  Preview?: TemplateKindPreview;
  Thumb?: TemplateKindThumb;
  category?: { of: (card: TemplateCard) => string | null; words: (category: string) => MessageKey };
  words?: Partial<Record<'title' | 'column' | 'all' | 'search' | 'noMatch' | 'empty', MessageKey>>;
}

export const TEMPLATE_KINDS: Readonly<Record<TemplateType, TemplateKind>> = {
  funnel: { icon: Funnel, scope: 'sub-account', group: 'sites', home: { at: 'sub-account', path: 'sites' } },
  website: { icon: Globe, scope: 'sub-account', group: 'sites', home: { at: 'sub-account', path: 'sites' } },
  store: { icon: Store, scope: 'sub-account', group: 'sites', home: { at: 'sub-account', path: 'sites' } },
  webinar: { icon: Video, scope: 'sub-account', group: 'sites', home: { at: 'sub-account', path: 'sites' } },
  blog: { icon: Newspaper, scope: 'sub-account', group: 'sites', home: { at: 'sub-account', path: 'sites' } },
  form: { icon: ClipboardList, scope: 'sub-account', group: 'sites', home: { at: 'sub-account', path: 'sites' } },
  survey: { icon: ListChecks, scope: 'sub-account', group: 'sites', home: { at: 'sub-account', path: 'sites' } },
  quiz: { icon: CircleHelp, scope: 'sub-account', group: 'sites', home: { at: 'sub-account', path: 'sites' } },
  'page-starter': { icon: LayoutTemplate, scope: 'sub-account', group: 'sites', home: { at: 'sub-account', path: 'sites' }, Preview: EMAIL_LAYOUT_PREVIEW, Thumb: EMAIL_LAYOUT_THUMB },
  email: { icon: Mail, scope: 'sub-account', group: 'marketing', home: { at: 'sub-account', path: 'email-templates' }, Preview: EMAIL_PREVIEW, Thumb: EMAIL_THUMB },
  social: { icon: Camera, scope: 'sub-account', group: 'marketing', home: { at: 'sub-account', path: 'marketing' } },
  ad: { icon: Megaphone, scope: 'sub-account', group: 'marketing', home: { at: 'sub-account', path: 'marketing/ads' }, useExtras: useAdExtras },
  'review-widget': { icon: Quote, scope: 'sub-account', group: 'marketing', home: { at: 'sub-account', path: 'reputation' } },
  whatsapp: { icon: MessageCircle, scope: 'sub-account', group: 'messaging', home: { at: 'sub-account', path: 'settings/channels' } },
  snippet: { icon: TextQuote, scope: 'sub-account', group: 'messaging', home: { at: 'sub-account', path: 'conversations/snippets' } },
  document: { icon: FileSignature, scope: 'sub-account', group: 'work', home: { at: 'sub-account', path: 'payments' }, Preview: DOCUMENT_PREVIEW },
  invoice: { icon: ReceiptText, scope: 'sub-account', group: 'work', home: { at: 'sub-account', path: 'payments' } },
  estimate: { icon: FileText, scope: 'sub-account', group: 'work', home: { at: 'sub-account', path: 'payments' } },
  project: { icon: FolderKanban, scope: 'sub-account', group: 'work', home: { at: 'sub-account', path: 'tasks' } },
  workflow: {
    icon: Workflow,
    scope: 'either',
    group: 'work',
    home: { at: 'sub-account', path: 'automation' },
    category: { of: (card) => (card.category === null ? null : card.category.replace(/^informational:/, '')), words: (category) => `automation.list.category.${category}` as MessageKey },
  },
  dashboard: { icon: LayoutDashboard, scope: 'either', group: 'work', home: { at: 'sub-account', path: 'reporting' } },
  certificate: { icon: BadgeCheck, scope: 'sub-account', group: 'work', home: { at: 'sub-account', path: 'memberships/certificates' } },
  'custom-object': { icon: Shapes, scope: 'sub-account', group: 'work', home: { at: 'sub-account', path: 'settings/objects' } },
  'snapshot-starter': {
    icon: Package,
    scope: 'either',
    group: 'work',
    home: { at: 'agency', path: 'snapshots' },
    words: {
      title: 'templates.snapshot.title',
      column: 'templates.snapshot.column',
      all: 'templates.snapshot.all', search: 'templates.snapshot.search', noMatch: 'templates.snapshot.noMatch',
      empty: 'templates.snapshot.empty',
    },
  },
};

export const typeWords = (type: TemplateType): MessageKey => `templates.type.${type}` as MessageKey;

export const libraryTitle = (type: TemplateType, t: AppContextValue['t']): string => {
  const own = TEMPLATE_KINDS[type].words?.title;
  return own ? t(own) : t('templates.library.titleOf', { type: t(typeWords(type)) });
};

export const typeNoun = (type: TemplateType): MessageKey => `templates.noun.${type}` as MessageKey;

export const TEMPLATE_GROUPS = ['sites', 'marketing', 'messaging', 'work'] as const;
export const groupWords = (group: TemplateKind['group']): MessageKey => `templates.group.${group}` as MessageKey;

export const fallbackIcon: LucideIcon = Blocks;

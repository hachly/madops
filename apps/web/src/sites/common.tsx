// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { Badge, Icon } from '@mados/ui';
import { Link } from '@tanstack/react-router';
import { ArrowLeft, ClipboardList, CircleHelp, Funnel, Globe, ListChecks, MessageCircle, Newspaper, QrCode, Store, Video, type LucideIcon } from 'lucide-react';
import type { ReactNode } from 'react';
import { useApp } from '../app-context.tsx';
import type { MessageKey } from '../i18n/translator.ts';
import type { ListType } from './types.ts';

export const TYPE_ICONS: Readonly<Record<ListType, LucideIcon>> = {
  website: Globe,
  funnel: Funnel,
  store: Store,
  webinar: Video,
  blog: Newspaper,
  form: ClipboardList,
  survey: ListChecks,
  quiz: CircleHelp,
  'chat-widget': MessageCircle,
  'qr-code': QrCode,
};

export const typesKey = (type: ListType) => `sites.types.${type}` as MessageKey;
export const typeKey = (type: ListType) => `sites.type.${type}` as MessageKey;

export const PROJECT_READS = ['sites.projects.list', 'sites.projects.get', 'sites.versions.list', 'sites.trash.empty.preview', 'sites.blog.posts.list', 'sites.blog.posts.get', 'sites.blog.feed.get'] as const;

export function StatusBadge({ status }: { status: 'draft' | 'published' | 'active' | 'off' | 'closed' }) {
  const { t } = useApp();
  const tone = status === 'published' || status === 'active' ? 'success' : status === 'closed' ? 'warning' : 'neutral';
  return (
    <Badge tone={tone} data-testid="project-status">
      {t(`sites.status.${status}` as MessageKey)}
    </Badge>
  );
}

export function BackToList({ subAccountId, type }: { subAccountId: string; type?: ListType }) {
  const { t } = useApp();
  return (
    <Link to="/s/$subAccountId/sites" params={{ subAccountId }} search={type ? { type } : {}} className="inline-flex items-center gap-1 text-small text-text-muted hover:text-text" data-testid="back-to-sites">
      <Icon icon={ArrowLeft} size="xs" className="rtl:-scale-x-100" />
      {t('sites.project.back')}
    </Link>
  );
}

export function PartButton({ current, onClick, testId, children }: { current: boolean; onClick: () => void; testId: string; children: ReactNode }) {
  return (
    <button
      type="button"
      aria-current={current ? 'page' : undefined}
      onClick={onClick}
      data-testid={testId}
      className={current ? 'flex w-full items-center gap-2 rounded-md bg-selected px-2 py-1.5 text-text' : 'flex w-full items-center gap-2 rounded-md px-2 py-1.5 text-text-secondary hover:bg-hover hover:text-text'}
    >
      {children}
    </button>
  );
}

export function PartHeader({ title }: { title: string }) {
  return <h2 className="text-title-sm text-text">{title}</h2>;
}

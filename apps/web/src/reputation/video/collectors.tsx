// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { Avatar, Badge, Button, Icon, Input, Menu, MenuContent, MenuItem, MenuTrigger, Skeleton, cn } from '@mados/ui';
import { useNavigate, useParams } from '@tanstack/react-router';
import { Copy, CopyPlus, Ellipsis, Eye, Search, Share2, Trash2, Video } from 'lucide-react';
import { useState } from 'react';
import { useToolQuery } from '../../api/api-context.tsx';
import { useApp } from '../../app-context.tsx';
import type { MessageKey } from '../../i18n/translator.ts';
import { useAct } from '../../money/common.tsx';
import { usePeople } from '../../shared/people.tsx';
import { useToast } from '../../shell/toasts.tsx';
import { Teaching } from '../parts.tsx';
import { COLLECTOR_READS, type Collector } from './types.ts';

export function useCreateCollector(): () => Promise<void> {
  const { t } = useApp();
  const act = useAct();
  const navigate = useNavigate();
  const { subAccountId } = useParams({ strict: false });
  return async () => {
    if (!subAccountId) return;
    const made = await act({ tool: 'testimonials.collectors.create', input: { name: t('reputation.video.newCollectorName') }, done: () => t('reputation.video.created'), refresh: COLLECTOR_READS });
    if (made) await navigate({ to: '/s/$subAccountId/reputation/video-testimonials/collectors/$collectorId', params: { subAccountId, collectorId: made.id } });
  };
}

export function useOpenCollector(): (id: string) => void {
  const navigate = useNavigate();
  const { subAccountId } = useParams({ strict: false });
  return (id) => {
    if (subAccountId) void navigate({ to: '/s/$subAccountId/reputation/video-testimonials/collectors/$collectorId', params: { subAccountId, collectorId: id } });
  };
}

export function CollectorsView({ onShare, onResponses, onCreate }: { onShare: (id: string) => void; onResponses: (id: string) => void; onCreate: () => void }) {
  const { t } = useApp();
  const [q, setQ] = useState('');
  const list = useToolQuery('testimonials.collectors.list', {});
  const shown = (list.data?.collectors ?? []).filter((c) => c.name.toLowerCase().includes(q.trim().toLowerCase()));
  return (
    <div className="flex flex-col gap-4" data-testid="video-collectors">
      <div className="flex justify-end">
        <div className="relative max-md:w-full">
          <Icon icon={Search} size="sm" className="pointer-events-none absolute start-3 top-1/2 -translate-y-1/2 text-text-muted" />
          <Input className="w-56 ps-9 max-md:w-full" type="search" placeholder={t('reputation.video.collectors.search')} aria-label={t('reputation.video.collectors.search')} value={q} onChange={(e) => setQ(e.target.value)} data-testid="collectors-search" />
        </div>
      </div>
      {list.data === undefined ? (
        <CardsLoading />
      ) : list.data.collectors.length === 0 ? (
        <div>
          <Teaching
            icon={Video}
            title={t('reputation.video.collectors.empty')}
            action={
              <Button variant="primary" onClick={onCreate} data-testid="collectors-create">
                {t('reputation.video.createCollector')}
              </Button>
            }
            testId="collectors-empty"
          />
        </div>
      ) : shown.length === 0 ? (
        <p className="py-10 text-center text-body text-text-muted">{t('reputation.video.collectors.noMatch')}</p>
      ) : (
        <CollectorGrid collectors={shown} onShare={onShare} onResponses={onResponses} />
      )}
    </div>
  );
}

export function CardsLoading() {
  return (
    <div className="grid gap-4 sm:grid-cols-2 lg:grid-cols-3 2xl:grid-cols-4" aria-busy="true">
      <Skeleton className="h-70 w-full" />
      <Skeleton className="h-70 w-full" />
      <Skeleton className="h-70 w-full" />
    </div>
  );
}

export function CollectorGrid({ collectors, onShare, onResponses }: { collectors: readonly Collector[]; onShare: (id: string) => void; onResponses: (id: string) => void }) {
  return (
    <div className="grid gap-4 sm:grid-cols-2 lg:grid-cols-3 2xl:grid-cols-4">
      {collectors.map((c) => (
        <CollectorCard key={c.id} collector={c} onShare={() => onShare(c.id)} onResponses={() => onResponses(c.id)} />
      ))}
    </div>
  );
}

const TONE: Record<Collector['recent'][number]['status'], 'success' | 'danger' | 'warning'> = { approved: 'success', rejected: 'danger', withdrawn: 'danger', 'waiting-review': 'warning' };

function CollectorCard({ collector: c, onShare, onResponses }: { collector: Collector; onShare: () => void; onResponses: () => void }) {
  const { t, format } = useApp();
  const act = useAct();
  const toast = useToast();
  const open = useOpenCollector();
  const people = usePeople();
  const maker = c.createdByUserId ? people.byId(c.createdByUserId) : undefined;
  const copy = () =>
    void navigator.clipboard.writeText(c.url).then(
      () => toast({ message: t('reputation.video.collectors.copied') }),
      () => toast({ message: c.url }),
    );
  return (
    <article className="flex h-70 min-w-0 flex-col rounded-lg border border-border bg-surface" data-testid={`collector-${c.id}`}>
      <header className="mx-4 flex items-center gap-3 border-b border-border py-4">
        <span className="inline-flex size-7 shrink-0 items-center justify-center rounded-full bg-surface-subtle text-text-secondary">
          <Icon icon={Video} size="sm" />
        </span>
        <button type="button" className="flex min-w-0 flex-1 flex-col text-start" onClick={() => open(c.id)} data-testid="collector-open-builder">
          <span className="truncate text-body-medium text-text hover:underline">{c.name}</span>
          {c.responses > 0 ? <span className="text-caption text-text-secondary">{t('reputation.video.collectors.responses', { count: c.responses })}</span> : null}
        </button>
        {c.status === 'draft' ? <Badge>{t('reputation.video.collectors.draft')}</Badge> : null}
      </header>
      <div className="min-h-0 flex-1 overflow-hidden px-4 py-3">
        {c.recent.length === 0 ? (
          <p className="flex h-full items-center justify-center text-small text-text-secondary">{t('reputation.video.collectors.noResponses')}</p>
        ) : (
          <ul className="flex flex-col gap-2">
            {c.recent.map((r) => (
              <li key={r.id} className="flex items-center gap-2">
                <Avatar name={r.author || '?'} size={22} />
                <span className="min-w-0 flex-1 truncate text-small text-text">{r.author || t('reputation.video.responses.someone')}</span>
                <Badge tone={TONE[r.status]}>{t(`reputation.testimonials.status.${r.status}` as MessageKey)}</Badge>
              </li>
            ))}
          </ul>
        )}
      </div>
      <footer className="mx-4 flex items-center gap-2 border-t border-border py-3">
        {maker ? <Avatar name={maker.name} size={28} /> : null}
        <span className="min-w-0 flex-1 truncate text-small text-text-secondary">{format.date(new Date(c.createdAt))}</span>
        <Button variant="ghost" size="icon-sm" aria-label={t('reputation.video.collectors.share')} onClick={onShare} disabled={c.status === 'draft'} data-testid="collector-share">
          <Icon icon={Share2} size="sm" />
        </Button>
        <Menu>
          <MenuTrigger asChild>
            <Button variant="ghost" size="icon-sm" aria-label={t('reputation.video.collectors.more')} data-testid="collector-menu">
              <Icon icon={Ellipsis} size="sm" className="rotate-90" />
            </Button>
          </MenuTrigger>
          <MenuContent>
            <MenuItem onSelect={copy} data-testid="collector-copy">
              <Icon icon={Copy} size="sm" />
              {t('reputation.video.collectors.copyLink')}
            </MenuItem>
            <MenuItem onSelect={onResponses} data-testid="collector-responses">
              <Icon icon={Eye} size="sm" />
              {t('reputation.video.collectors.viewResponses')}
            </MenuItem>
            <MenuItem onSelect={() => void act({ tool: 'testimonials.collectors.clone', input: { id: c.id }, done: () => t('reputation.video.collectors.cloned'), refresh: COLLECTOR_READS })} data-testid="collector-clone">
              <Icon icon={CopyPlus} size="sm" />
              {t('reputation.video.collectors.clone')}
            </MenuItem>
            <MenuItem className={cn('text-danger')} onSelect={() => void act({ tool: 'testimonials.collectors.delete', input: { id: c.id }, done: () => t('reputation.video.collectors.deleted'), refresh: COLLECTOR_READS })} data-testid="collector-delete">
              <Icon icon={Trash2} size="sm" />
              {t('reputation.video.collectors.delete')}
            </MenuItem>
          </MenuContent>
        </Menu>
      </footer>
    </article>
  );
}

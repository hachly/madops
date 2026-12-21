// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { Badge, Button, Card, Icon, Input, Mono, Select, SelectContent, SelectItem, SelectTrigger, SelectValue, Table, TableBody, TableCell, TableHead, TableHeader, TableRow } from '@mados/ui';
import { useNavigate, useParams, useSearch } from '@tanstack/react-router';
import { Inbox, Link2, Search, Send } from 'lucide-react';
import { useState } from 'react';
import { useToolQuery } from '../api/api-context.tsx';
import { useApp } from '../app-context.tsx';
import type { MessageKey } from '../i18n/translator.ts';
import { ContactLabel, ReadState } from '../money/common.tsx';
import { AskDialog } from './ask-dialog.tsx';
import { PageTitle, SoftButton, TabLink, TabPage } from './parts.tsx';
import { REQUEST_STATUSES, type ReputationSearch } from './search.ts';

const ALL = 'all';

export function RequestsTab() {
  const { t } = useApp();
  const { subAccountId } = useParams({ strict: false });
  const navigate = useNavigate();
  const search: ReputationSearch = useSearch({ strict: false });
  const [asking, setAsking] = useState(false);
  const [typed, setTyped] = useState(search.q ?? '');
  const set = (change: { [K in 'status' | 'via' | 'q']?: ReputationSearch[K] | undefined }) => {
    const next = Object.fromEntries(Object.entries({ ...search, ...change }).filter(([, v]) => v !== undefined)) as ReputationSearch;
    if (subAccountId) void navigate({ to: '/s/$subAccountId/reputation/$tab', params: { subAccountId, tab: 'requests' }, search: next });
  };
  const ask = (
    <Button variant="primary" onClick={() => setAsking(true)} data-testid="review-ask">
      <Icon icon={Send} size="sm" />
      {t('reputation.ask')}
    </Button>
  );
  return (
    <TabPage testId="reputation-requests">
      <PageTitle
        title={t('reputation.tab.requests')}
        actions={
          <>
            <SoftButton asChild>
              <TabLink tab="settings" search={{ section: 'review-link' }} testId="configure-review-link">
                <Icon icon={Link2} size="sm" />
                {t('reputation.requests.configure')}
              </TabLink>
            </SoftButton>
            {ask}
          </>
        }
      />
      <div className="flex flex-wrap items-center gap-2" role="toolbar" aria-label={t('marketing.filters')}>
        <form
          role="search"
          className="relative w-80 max-md:w-full"
          onSubmit={(e) => {
            e.preventDefault();
            set({ q: typed.trim() || undefined });
          }}
        >
          <Icon icon={Search} size="sm" className="pointer-events-none absolute start-2 top-1/2 -translate-y-1/2 text-text-muted" />
          <Input className="ps-8" aria-label={t('reputation.requests.search')} placeholder={t('reputation.requests.search')} value={typed} onChange={(e) => setTyped(e.target.value)} data-testid="requests-search" />
        </form>
        <Select value={search.status ?? ALL} onValueChange={(v) => set({ status: REQUEST_STATUSES.find((s) => s === v) })}>
          <SelectTrigger className="ms-auto w-40" aria-label={t('marketing.col.status')} data-testid="requests-status">
            <SelectValue />
          </SelectTrigger>
          <SelectContent>
            <SelectItem value={ALL}>{t('reputation.requests.anyStatus')}</SelectItem>
            {REQUEST_STATUSES.map((s) => (
              <SelectItem key={s} value={s}>
                {t(`reputation.requests.status.${s}` as MessageKey)}
              </SelectItem>
            ))}
          </SelectContent>
        </Select>
        <Select value={search.via ?? ALL} onValueChange={(v) => set({ via: v === 'sms' || v === 'email' || v === 'whatsapp' ? v : undefined })}>
          <SelectTrigger className="w-40" aria-label={t('reputation.requests.via')} data-testid="requests-via">
            <SelectValue />
          </SelectTrigger>
          <SelectContent>
            <SelectItem value={ALL}>{t('reputation.requests.anyChannel')}</SelectItem>
            {(['sms', 'email', 'whatsapp'] as const).map((c) => (
              <SelectItem key={c} value={c}>
                {t(`reputation.channel.${c}` as MessageKey)}
              </SelectItem>
            ))}
          </SelectContent>
        </Select>
      </div>
      <RequestList search={search} onAsk={() => setAsking(true)} />
      <AskDialog open={asking} onClose={() => setAsking(false)} />
    </TabPage>
  );
}

function RequestList({ search, onAsk }: { search: ReputationSearch; onAsk: () => void }) {
  const { t, format } = useApp();
  const [limit, setLimit] = useState(50);
  const status = search.status;
  const list = useToolQuery('review-requests.list', { limit, ...(status === 'sent' || status === 'blocked' ? { status } : status ? { progress: status } : {}), ...(search.via ? { channel: search.via } : {}), ...(search.q ? { query: search.q } : {}) });
  const filtered = search.status !== undefined || search.via !== undefined || search.q !== undefined;
  const when = (iso: string | null) => (iso ? <Mono>{format.dateTime(new Date(iso))}</Mono> : <span className="text-text-muted">—</span>);
  return (
    <ReadState
      query={list}
      empty={(d) => d.requests.length === 0}
      icon={Inbox}
      emptyTitle={filtered ? t('reputation.requests.noneMatch') : t('reputation.requests.empty')}
      {...(filtered
        ? {}
        : {
            emptyAction: (
              <Button variant="primary" onClick={onAsk} data-testid="requests-empty-ask">
                {t('reputation.ask')}
              </Button>
            ),
          })}
      testId="requests"
    >
      {(d) => (
        <Card>
          <Table data-testid="requests-table">
            <TableHeader>
              <TableRow>
                <TableHead>{t('reputation.contact')}</TableHead>
                <TableHead>{t('reputation.requests.via')}</TableHead>
                <TableHead>{t('marketing.col.status')}</TableHead>
                <TableHead>{t('reputation.sentAt')}</TableHead>
                <TableHead>{t('reputation.requests.opened')}</TableHead>
                <TableHead>{t('reputation.clicked')}</TableHead>
                <TableHead>{t('reputation.ledToReview')}</TableHead>
              </TableRow>
            </TableHeader>
            <TableBody>
              {d.requests.map((r) => (
                <TableRow key={r.id} data-testid="request-row">
                  <TableCell>
                    <span className="flex min-w-0 flex-col">
                      <span className="truncate text-body-medium text-text">{r.contact ? (r.contact.name ?? r.contact.email ?? r.contact.phone ?? t('shared.record.unnamed')) : <ContactLabel id={r.contactId} row={undefined} loading={false} />}</span>
                      {r.contact?.email || r.contact?.phone ? <span className="truncate text-small text-text-muted">{r.contact.email ?? r.contact.phone}</span> : null}
                    </span>
                  </TableCell>
                  <TableCell>{t(`reputation.channel.${r.channel}` as MessageKey)}</TableCell>
                  <TableCell>
                    <Badge tone={r.status === 'sent' ? 'success' : 'warning'}>{t(`reputation.request.${r.status}` as MessageKey)}</Badge>
                    {r.statusDetail ? <span className="ps-2 text-small text-text-muted">{r.statusDetail}</span> : null}
                  </TableCell>
                  <TableCell>{when(r.sentAt)}</TableCell>
                  <TableCell>{when(r.openedAt)}</TableCell>
                  <TableCell>{when(r.clickedAt)}</TableCell>
                  <TableCell>{r.reviewId ? t('reputation.yes') : <span className="text-text-muted">—</span>}</TableCell>
                </TableRow>
              ))}
            </TableBody>
          </Table>
          {d.cursor ? (
            <div className="flex justify-center border-t border-border p-2">
              <Button size="sm" onClick={() => setLimit((n) => Math.min(200, n + 50))} disabled={limit >= 200} data-testid="requests-more">
                {t('reputation.more')}
              </Button>
            </div>
          ) : null}
        </Card>
      )}
    </ReadState>
  );
}

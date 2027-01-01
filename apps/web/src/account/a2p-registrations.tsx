// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { Button, EmptyState, Select, SelectContent, SelectItem, SelectTrigger, SelectValue, Table, TableBody, TableCell, TableHead, TableHeader, TableRow } from '@mados/ui';
import { BadgeCheck } from 'lucide-react';
import { useState } from 'react';
import { useToolQuery } from '../api/api-context.tsx';
import { useApp } from '../app-context.tsx';
import type { MessageKey } from '../i18n/translator.ts';
import { useCaseText } from '../messaging/settings/a2p-campaigns.tsx';
import { StatusBadge, statusText } from '../messaging/settings/phone-status.tsx';
import { ReadError, SectionHeader } from '../settings/access.tsx';
import { AppLink, Loaded, SkeletonRows } from './parts.tsx';
import { ProviderText } from '../shared/provider-text.tsx';

const STATUSES = ['draft', 'pending', 'in-review', 'awaiting-code', 'approved', 'rejected', 'suspended', 'expired', 'deleting', 'deleted'] as const;
type Status = (typeof STATUSES)[number];

interface Reviewed {
  id: string;
  status: Status;
  rejectionReason: string | null;
}

interface Registration {
  kind: 'brand' | 'campaign';
  subAccount: { id: string; name: string };
  brand: (Reviewed & { legalName: string }) | null;
  campaign: (Reviewed & { useCase: string; description: string }) | null;
}

interface Page {
  registrations: Registration[];
  cursor: string | null;
}

const TOOL = 'a2p-registrations.list';
const COLUMNS = 6;
const inputOf = (status: Status | 'all', cursor: string | null) => ({ limit: 100, ...(status === 'all' ? {} : { status }), ...(cursor === null ? {} : { cursor }) });

export function A2pRegistrationsSection() {
  const { t } = useApp();
  const [status, setStatus] = useState<Status | 'all'>('all');
  const first = useToolQuery(TOOL, inputOf(status, null));
  return (
    <div className="flex flex-col gap-4" data-testid="settings-a2p-registrations">
      <SectionHeader
        title={t('settings.section.a2p-registrations')}
        actions={
          <Select value={status} onValueChange={(v) => setStatus(v as Status | 'all')}>
            <SelectTrigger className="w-52" aria-label={t('a2pRegistrations.filter')} data-testid="a2p-registrations-status">
              <SelectValue />
            </SelectTrigger>
            <SelectContent>
              <SelectItem value="all">{t('a2pRegistrations.all')}</SelectItem>
              {STATUSES.map((s) => (
                <SelectItem key={s} value={s}>
                  {t(statusText(s))}
                </SelectItem>
              ))}
            </SelectContent>
          </Select>
        }
      />
      <Loaded query={first}>
        {(data) =>
          data.registrations.length === 0 ? (
            <EmptyState icon={BadgeCheck} title={t('a2pRegistrations.empty')} />
          ) : (
            <Table data-testid="a2p-registrations">
              <TableHeader>
                <TableRow>
                  <TableHead>{t('a2pRegistrations.subAccount')}</TableHead>
                  <TableHead>{t('a2pRegistrations.kind')}</TableHead>
                  <TableHead>{t('a2pRegistrations.name')}</TableHead>
                  <TableHead>{t('a2pRegistrations.status')}</TableHead>
                  <TableHead>{t('a2pRegistrations.reason')}</TableHead>
                  <TableHead />
                </TableRow>
              </TableHeader>
              <TableBody>
                <Rows key={status} page={data} status={status} />
              </TableBody>
            </Table>
          )
        }
      </Loaded>
    </div>
  );
}

function Rows({ page, status }: { page: Page; status: Status | 'all' }) {
  const { t } = useApp();
  const [more, setMore] = useState(false);
  return (
    <>
      {page.registrations.map((r) => {
        const item = r.brand ?? r.campaign;
        if (!item) return null;
        const name = r.brand ? r.brand.legalName : r.campaign?.useCase ? t(useCaseText(r.campaign.useCase)) : (r.campaign?.description ?? '');
        return (
          <TableRow key={`${r.kind}-${item.id}`} data-testid="a2p-registration" data-kind={r.kind} data-status={item.status}>
            <TableCell className="font-medium">{r.subAccount.name}</TableCell>
            <TableCell>{t(`a2pRegistrations.kind.${r.kind}` as MessageKey)}</TableCell>
            <TableCell>{name}</TableCell>
            <TableCell>
              <StatusBadge status={item.status} />
            </TableCell>
            <TableCell className="whitespace-normal text-danger">{item.rejectionReason === null ? null : <ProviderText message={item.rejectionReason} />}</TableCell>
            <TableCell>
              <AppLink href={`/s/${r.subAccount.id}/settings/phone-registration`} className="text-text hover:underline" aria-label={t('a2pRegistrations.openIn', { name: r.subAccount.name })}>
                {t('a2pRegistrations.open')}
              </AppLink>
            </TableCell>
          </TableRow>
        );
      })}
      {page.cursor === null ? null : more ? (
        <NextRows cursor={page.cursor} status={status} />
      ) : (
        <TableRow>
          <TableCell colSpan={COLUMNS}>
            <Button size="sm" variant="ghost" onClick={() => setMore(true)} data-testid="a2p-registrations-more">
              {t('a2pRegistrations.more')}
            </Button>
          </TableCell>
        </TableRow>
      )}
    </>
  );
}

function NextRows({ cursor, status }: { cursor: string; status: Status | 'all' }) {
  const next = useToolQuery(TOOL, inputOf(status, cursor));
  if (next.data) return <Rows page={next.data} status={status} />;
  return (
    <TableRow>
      <TableCell colSpan={COLUMNS}>{next.error ? <ReadError error={next.error} onRetry={() => void next.refresh()} /> : <SkeletonRows rows={2} />}</TableCell>
    </TableRow>
  );
}

// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { Badge, Mono, Select, SelectContent, SelectItem, SelectTrigger, SelectValue, Table, TableBody, TableCell, TableHead, TableHeader } from '@mados/ui';
import { useState, type ReactNode } from 'react';
import { useApp } from '../app-context.tsx';
import type { MessageKey } from '../i18n/translator.ts';
import { CopyValue } from './section.tsx';

export interface DnsRecordRow {
  type: string;
  name: string;
  value: string;
  status?: ReactNode;
  note?: string | null;
}

const TWO_PART_SUFFIXES = new Set(['co.uk', 'org.uk', 'me.uk', 'ltd.uk', 'plc.uk', 'ac.uk', 'com.au', 'net.au', 'org.au', 'co.nz', 'org.nz', 'co.za', 'com.br', 'com.mx', 'co.in', 'co.jp', 'com.sg', 'com.hk', 'co.il', 'com.tr', 'com.ar', 'co.kr']);

export function zoneOf(host: string): string {
  const labels = host.toLowerCase().replace(/\.$/, '').split('.');
  const take = labels.length > 2 && TWO_PART_SUFFIXES.has(labels.slice(-2).join('.')) ? 3 : 2;
  return labels.slice(-take).join('.');
}

export function hostPart(name: string, zone: string): string {
  const full = name.toLowerCase().replace(/\.$/, '');
  if (full === zone) return '@';
  return full.endsWith(`.${zone}`) ? full.slice(0, -(zone.length + 1)) : full;
}

const PROVIDERS = ['other', 'cloudflare', 'godaddy', 'namecheap', 'squarespace', 'route53'] as const;
type Provider = (typeof PROVIDERS)[number];

export function DnsRecords({ domain, records, testId = 'dns-records' }: { domain: string; records: readonly DnsRecordRow[]; testId?: string }) {
  const { t } = useApp();
  const [provider, setProvider] = useState<Provider>('other');
  const zone = zoneOf(domain);
  const statuses = records.some((r) => r.status !== undefined);
  return (
    <div className="flex flex-col gap-3" data-testid={testId}>
      <div className="flex flex-col gap-2 text-small text-text-muted sm:flex-row sm:items-center sm:justify-between">
        <p>{t('dns.where', { zone })}</p>
        <Select value={provider} onValueChange={(v) => setProvider(PROVIDERS.find((p) => p === v) ?? 'other')}>
          <SelectTrigger className="w-full sm:w-56" aria-label={t('dns.provider')} data-testid={`${testId}-provider`}>
            <SelectValue />
          </SelectTrigger>
          <SelectContent>
            {PROVIDERS.map((p) => (
              <SelectItem key={p} value={p}>
                {t(`dns.provider.${p}` as MessageKey)}
              </SelectItem>
            ))}
          </SelectContent>
        </Select>
      </div>
      {provider === 'other' ? null : (
        <p className="rounded-md bg-surface-subtle px-3 py-2 text-small text-text-secondary" data-testid={`${testId}-hint`}>
          {t(`dns.hint.${provider}` as MessageKey, { zone })}
        </p>
      )}
      <ul className="flex flex-col gap-2 md:hidden" aria-label={t('dns.records')}>
        {records.map((r) => (
          <li key={`${r.type}-${r.name}`} className="flex flex-col gap-1 rounded-md border border-border p-3" data-testid="dns-record-card">
            <Mono className="text-mono-meta">{r.type}</Mono>
            {r.status === undefined ? null : <div>{r.status}</div>}
            <span className="text-caption text-text-muted">{t('dns.host')}</span>
            <CopyValue wrap value={hostPart(r.name, zone)} copyLabel={t('dns.copyHost')} copiedLabel={t('dns.copied')} />
            <span className="text-caption text-text-muted">{t('dns.fullName', { name: r.name })}</span>
            <span className="text-caption text-text-muted">{t('dns.value')}</span>
            <CopyValue wrap value={r.value} copyLabel={t('dns.copyValue')} copiedLabel={t('dns.copied')} />
            {r.note ? <span className="text-caption text-warning">{r.note}</span> : null}
          </li>
        ))}
      </ul>
      <div className="max-md:hidden">
        <Table aria-label={t('dns.records')}>
          <TableHeader>
            <tr>
              <TableHead>{t('dns.type')}</TableHead>
              <TableHead>{t('dns.host')}</TableHead>
              <TableHead>{t('dns.value')}</TableHead>
              {statuses ? <TableHead>{t('dns.status')}</TableHead> : null}
            </tr>
          </TableHeader>
          <TableBody>
            {records.map((r) => (
              <tr key={`${r.type}-${r.name}`} className="align-top" data-testid="dns-record">
                <TableCell className="py-2">
                  <Mono className="text-mono-meta">{r.type}</Mono>
                </TableCell>
                <TableCell className="min-w-40 max-w-none py-2 whitespace-normal">
                  <CopyValue wrap value={hostPart(r.name, zone)} copyLabel={t('dns.copyHost')} copiedLabel={t('dns.copied')} data-testid="dns-host" />
                  <span className="block text-caption text-text-muted">{t('dns.fullName', { name: r.name })}</span>
                </TableCell>
                <TableCell className="min-w-56 max-w-none py-2 whitespace-normal">
                  <CopyValue wrap value={r.value} copyLabel={t('dns.copyValue')} copiedLabel={t('dns.copied')} data-testid="dns-value" />
                  {r.note ? <span className="block text-caption text-warning" data-testid="dns-note">{r.note}</span> : null}
                </TableCell>
                {statuses ? <TableCell className="min-w-32 max-w-72 py-2 whitespace-normal">{r.status}</TableCell> : null}
              </tr>
            ))}
          </TableBody>
        </Table>
      </div>
    </div>
  );
}

export function FoundBadge({ found }: { found: boolean | null }) {
  const { t } = useApp();
  if (found === null) return <Badge>{t('dns.notChecked')}</Badge>;
  return <Badge tone={found ? 'success' : 'warning'}>{t(found ? 'dns.found' : 'dns.notFound')}</Badge>;
}

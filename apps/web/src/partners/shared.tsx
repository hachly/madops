// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { Badge, Button, Card, Input, Notice, Table, TableBody, TableCell, TableHead, TableHeader, TableRow, Textarea } from '@mados/ui';
import { Check, Copy, Download, Search } from 'lucide-react';
import { useState, type ComponentProps, type ReactNode } from 'react';
import { useApp } from '../app-context.tsx';
import { asCsv } from './model.ts';
import { saveBlob } from '../money/common.tsx';

export function textField(form: FormData, key: string) {
  const value = form.get(key);
  return typeof value === 'string' ? value : '';
}

export function Field({ label, ...props }: ComponentProps<'input'> & { label: string }) {
  return (
    <label className="flex min-w-0 flex-col gap-1 text-small-medium text-text-secondary">
      {label}
      <Input aria-label={label} {...props} />
    </label>
  );
}

export function Notes({ label, ...props }: ComponentProps<'textarea'> & { label: string }) {
  return (
    <label className="flex min-w-0 flex-col gap-1 text-small-medium text-text-secondary md:col-span-2">
      {label}
      <Textarea aria-label={label} {...props} />
    </label>
  );
}

export function Pick({ label, children, ...props }: ComponentProps<'select'> & { label: string }) {
  return (
    <label className="flex min-w-0 flex-col gap-1 text-small-medium text-text-secondary">
      {label}
      <select
        aria-label={label}
        className="h-control w-full rounded-md border border-border-strong bg-surface px-2 text-body text-text disabled:opacity-50"
        {...props}
      >
        {children}
      </select>
    </label>
  );
}

export function Toggle({ label, ...props }: ComponentProps<'input'> & { label: string }) {
  return (
    <label className="flex cursor-pointer items-center gap-2 text-body text-text">
      <input type="checkbox" className="size-4 accent-accent" {...props} />
      {label}
    </label>
  );
}

const sentence = (text: string) => text.charAt(0).toUpperCase() + text.slice(1);

export function Status({ value }: { value: string }) {
  const status = value.toLowerCase();
  const tone = ['active', 'signed', 'approved', 'paid', 'paying'].includes(status)
    ? 'success'
    : ['terminated', 'rejected', 'reversed', 'failed'].includes(status)
      ? 'danger'
      : ['pending', 'suspended', 'held', 'under review'].includes(status)
        ? 'warning'
        : 'neutral';
  return (
    <Badge tone={tone}>{sentence(value.replaceAll('_', ' '))}</Badge>
  );
}

export function CopyButton({ value }: { value: string }) {
  const { t } = useApp();
  const [copied, setCopied] = useState<string | null>(null);
  const [failed, setFailed] = useState(false);
  return (
    <>
      <Button
        size="sm"
        disabled={!value}
        onClick={() => {
          setFailed(false);
          if (!navigator.clipboard) {
            setFailed(true);
            return;
          }
          void navigator.clipboard
            .writeText(value)
            .then(() => {
              setCopied(value);
              window.setTimeout(() => setCopied(null), 1800);
            })
            .catch(() => setFailed(true));
        }}
      >
        {value === copied ? (
          <>
            <Check className="size-4" />
            {t('partner.copied')}
          </>
        ) : (
          <>
            <Copy className="size-4" />
            {t('partner.copy')}
          </>
        )}
      </Button>
      {failed && <Notice tone="danger" title={t('partner.copyFailed')} />}
    </>
  );
}

export function safeUrl(value?: string | null) {
  if (!value) return undefined;
  try {
    const url = new URL(value);
    return url.protocol === 'https:' || (url.origin === window.location.origin && url.protocol === 'http:') ? url.href : undefined;
  } catch {
    return undefined;
  }
}

export function CopyLink({ url, label }: { url: string; label: string }) {
  const href = safeUrl(url);
  return (
    <div className="flex min-w-0 items-center gap-3">
      <div className="min-w-0 flex-1">
        <p className="text-small text-text-muted">{label}</p>
        <a className="block truncate text-body-medium text-text-accent hover:underline" title={url} href={href} target="_blank" rel="noopener noreferrer">
          {url}
        </a>
      </div>
      {href && <CopyButton value={url} />}
    </div>
  );
}

export type Row = { key: string; cells: (string | number)[]; status?: string; actions?: ReactNode };

export function Grid({
  title,
  columns,
  rows,
  empty,
  download,
  extra,
}: {
  title: string;
  columns: string[];
  rows: Row[];
  empty?: string;
  download?: string;
  extra?: ReactNode;
}) {
  const { t } = useApp();
  const [query, setQuery] = useState('');
  const [page, setPage] = useState(0);
  const status = rows.some((r) => r.status);
  const actions = rows.some((r) => Boolean(r.actions));
  const matches = rows.filter((r) => [...r.cells, r.status].join(' ').toLowerCase().includes(query.trim().toLowerCase()));
  const size = 20;
  const pages = Math.ceil(matches.length / size);
  const current = Math.min(page, Math.max(0, pages - 1));
  const header = status ? [...columns, t('partner.status')] : columns;
  const downloadCsv = () => {
    const csv = asCsv([header, ...matches.map((r) => (status ? [...r.cells, r.status ?? ''] : r.cells))]);
    saveBlob(new Blob([csv], { type: 'text/csv;charset=utf-8' }), download + '.csv');
  };
  return (
    <Card
      title={title}
      actions={
        <>
          {extra}
          {download && matches.length > 0 && (
            <Button size="sm" onClick={downloadCsv}>
              <Download className="size-4" />
              {t('partner.csv')}
            </Button>
          )}
        </>
      }
    >
      {(rows.length > 5 || query) && (
        <div className="flex items-center gap-2 border-y border-border px-4 py-2">
          <Search className="size-4 text-text-muted" />
          <Input
            type="search"
            className="max-w-80"
            aria-label={t('partner.filter')}
            placeholder={t('partner.filter')}
            value={query}
            onChange={(e) => {
              setPage(0);
              setQuery(e.target.value);
            }}
          />
        </div>
      )}
      {matches.length ? (
        <div className="overflow-x-auto">
          <Table aria-label={title}>
            <TableHeader>
              <tr>
                {header.map((h, i) => (
                  <TableHead key={i}>{h}</TableHead>
                ))}
                {actions && (
                  <TableHead>
                    <span className="sr-only">{t('partner.actions')}</span>
                  </TableHead>
                )}
              </tr>
            </TableHeader>
            <TableBody>
              {matches.slice(current * size, (current + 1) * size).map((r) => (
                <TableRow key={r.key}>
                  {r.cells.map((c, i) => (
                    <TableCell className="tabular-nums" title={String(c)} key={i}>
                      {c || c === 0 ? c : '—'}
                    </TableCell>
                  ))}
                  {status && <TableCell>{r.status && <Status value={r.status} />}</TableCell>}
                  {actions && (
                    <TableCell className="max-w-none">
                      <div className="flex items-center justify-end gap-2">{r.actions}</div>
                    </TableCell>
                  )}
                </TableRow>
              ))}
            </TableBody>
          </Table>
        </div>
      ) : (
        <p className="px-4 pb-4 pt-2 text-body text-text-secondary">{query ? t('partner.nothing') : (empty ?? t('partner.empty'))}</p>
      )}
      {pages > 1 && (
        <div className="flex items-center justify-end gap-2 p-3">
          <Button size="sm" disabled={!current} onClick={() => setPage(current - 1)}>
            {t('partner.previous')}
          </Button>
          {current + 1} / {pages}
          <Button size="sm" disabled={current + 1 === pages} onClick={() => setPage(current + 1)}>
            {t('partner.next')}
          </Button>
        </div>
      )}
    </Card>
  );
}

export const fields = 'grid grid-cols-1 gap-3 p-4 md:grid-cols-2';
export const line = 'flex flex-wrap items-center gap-3 md:col-span-2';
export const stack = 'flex min-w-0 flex-col gap-4';

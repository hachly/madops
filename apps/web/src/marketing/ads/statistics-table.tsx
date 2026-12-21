// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { Button, Icon, Input, Menu, MenuContent, MenuItem, MenuTrigger, Table, TableBody, TableCell, TableHead, TableHeader, TableRow, cn } from '@mados/ui';
import { Check, ChevronLeft, ChevronRight, Columns3, Download, Search } from 'lucide-react';
import { useState, type ReactNode } from 'react';
import { useApp } from '../../app-context.tsx';
import type { MessageKey } from '../../i18n/translator.ts';
import { DeliveryChip, type AdFigures } from './common.tsx';
import { downloadCsv, figureCell, useFigureText, useFigureWords, type FigureKey } from './campaigns-parts.tsx';

export interface StatColumn<R> {
  key: string;
  label: string;
  cell: (row: R) => ReactNode;
  csv: (row: R) => string;
  numeric?: boolean;
  csvOnly?: boolean;
}

const TABLE_FIGURES: readonly FigureKey[] = ['clicks', 'cpc', 'ctr', 'leads', 'costPerLead', 'results', 'impressions', 'spend', 'cpm', 'conversions', 'costPerConversion'];

export function useFigureColumns<R extends { delivery: string; currency: string; figures: AdFigures }>(): StatColumn<R>[] {
  const { t } = useApp();
  const words = useFigureWords();
  const text = useFigureText();
  const status: StatColumn<R> = { key: 'status', label: t('ads.statistics.col.status'), cell: (r) => <DeliveryChip delivery={r.delivery} />, csv: (r) => t(`marketing.ads.delivery.${r.delivery}` as MessageKey) };
  const figures = TABLE_FIGURES.map(
    (key): StatColumn<R> => ({ key, label: words.label(key), numeric: true, cell: (r) => text(r.figures, r.currency, key), csv: (r) => figureCell(r.figures, key) }),
  );
  const currency: StatColumn<R> = { key: 'currency', label: t('ads.statistics.col.currency'), csvOnly: true, cell: () => null, csv: (r) => r.currency };
  return [status, ...figures, currency];
}

const PAGE = 10;

export function StatTable<R extends { id: string }>({
  rows,
  name,
  columns,
  lead,
  search,
  fileName,
  emptyText,
  testId,
}: {
  rows: readonly R[];
  name: StatColumn<R>;
  columns: readonly StatColumn<R>[];
  lead?: ReactNode;
  search?: { value: string; onChange: (value: string) => void; placeholder: string };
  fileName: string;
  emptyText: string;
  testId: string;
}) {
  const { t, format } = useApp();
  const [hidden, setHidden] = useState<ReadonlySet<string>>(new Set());
  const [page, setPage] = useState(0);
  const shown = columns.filter((c) => !c.csvOnly && !hidden.has(c.key));
  const exported = columns.filter((c) => c.csvOnly || !hidden.has(c.key));
  const pages = Math.max(1, Math.ceil(rows.length / PAGE));
  const at = Math.min(page, pages - 1);
  const slice = rows.slice(at * PAGE, at * PAGE + PAGE);
  const toggle = (key: string) =>
    setHidden((was) => {
      const next = new Set(was);
      if (!next.delete(key)) next.add(key);
      return next;
    });
  const exportRows = () =>
    downloadCsv(
      fileName,
      [name.label, ...exported.map((c) => c.label)],
      rows.map((r) => [name.csv(r), ...exported.map((c) => c.csv(r))]),
    );
  return (
    <div className="flex flex-col gap-3" data-testid={testId}>
      <div className="flex flex-wrap items-center justify-between gap-3">
        <div className="min-w-0">{lead}</div>
        <div className="flex flex-wrap items-center gap-2">
          {search ? (
            <div className="relative w-full sm:w-60">
              <Icon icon={Search} size="sm" className="pointer-events-none absolute start-2.5 top-1/2 -translate-y-1/2 text-text-muted" />
              <Input
                type="search"
                className="ps-8"
                value={search.value}
                placeholder={search.placeholder}
                aria-label={search.placeholder}
                onChange={(e) => {
                  setPage(0);
                  search.onChange(e.target.value);
                }}
                data-testid={`${testId}-search`}
              />
            </div>
          ) : null}
          <Button onClick={exportRows} disabled={rows.length === 0} data-testid={`${testId}-export`}>
            <Icon icon={Download} size="sm" />
            {t('ads.statistics.export')}
          </Button>
          <Menu>
            <MenuTrigger asChild>
              <Button data-testid={`${testId}-columns`}>
                <Icon icon={Columns3} size="sm" />
                {t('ads.statistics.columns')}
              </Button>
            </MenuTrigger>
            <MenuContent className="max-h-96 min-w-56 overflow-y-auto">
              {columns
                .filter((c) => !c.csvOnly)
                .map((c) => (
                  <MenuItem
                    key={c.key}
                    onSelect={(e) => {
                      e.preventDefault();
                      toggle(c.key);
                    }}
                    data-testid={`${testId}-column-${c.key}`}
                    data-shown={!hidden.has(c.key)}
                  >
                    <span className={cn('inline-flex size-4 items-center justify-center rounded-xs border', hidden.has(c.key) ? 'border-border-control' : 'border-accent bg-accent text-accent-text')}>
                      {hidden.has(c.key) ? null : <Icon icon={Check} size="xs" strong />}
                    </span>
                    {c.label}
                  </MenuItem>
                ))}
            </MenuContent>
          </Menu>
        </div>
      </div>
      <div className="overflow-x-auto">
        <Table data-testid={`${testId}-table`}>
          <TableHeader>
            <TableRow className="hover:bg-surface-subtle">
              <TableHead className="min-w-48">{name.label}</TableHead>
              {shown.map((c) => (
                <TableHead key={c.key} className={cn(c.numeric && 'text-end')}>
                  {c.label}
                </TableHead>
              ))}
            </TableRow>
          </TableHeader>
          <TableBody>
            {slice.length === 0 ? (
              <TableRow className="hover:bg-surface">
                <TableCell colSpan={shown.length + 1} className="h-24 text-center text-body text-text-muted" data-testid={`${testId}-empty`}>
                  {emptyText}
                </TableCell>
              </TableRow>
            ) : (
              slice.map((r) => (
                <TableRow key={r.id} data-testid={`${testId}-row`} data-id={r.id}>
                  <TableCell className="max-w-80">{name.cell(r)}</TableCell>
                  {shown.map((c) => (
                    <TableCell key={c.key} className={cn(c.numeric && 'text-end tabular-nums')}>
                      {c.cell(r)}
                    </TableCell>
                  ))}
                </TableRow>
              ))
            )}
          </TableBody>
        </Table>
      </div>
      {rows.length > PAGE ? (
        <div className="flex items-center justify-end gap-2 text-small text-text-muted">
          <span data-testid={`${testId}-range`}>{t('ads.statistics.range', { first: format.number(at * PAGE + 1), last: format.number(Math.min(rows.length, at * PAGE + PAGE)), count: format.number(rows.length) })}</span>
          <Button size="icon-sm" variant="ghost" aria-label={t('ads.statistics.previous')} disabled={at === 0} onClick={() => setPage(at - 1)} data-testid={`${testId}-previous`}>
            <Icon icon={ChevronLeft} size="sm" className="rtl:-scale-x-100" />
          </Button>
          <Button size="icon-sm" variant="ghost" aria-label={t('ads.statistics.next')} disabled={at >= pages - 1} onClick={() => setPage(at + 1)} data-testid={`${testId}-next`}>
            <Icon icon={ChevronRight} size="sm" className="rtl:-scale-x-100" />
          </Button>
        </div>
      ) : null}
    </div>
  );
}

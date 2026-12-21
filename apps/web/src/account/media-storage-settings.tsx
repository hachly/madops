// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { Button, EmptyState, Icon, Input, Table, TableBody, TableCell, TableHead, TableHeader, TableRow } from '@mados/ui';
import { HardDrive, Search } from 'lucide-react';
import { useDeferredValue, useState } from 'react';
import { useToolQuery } from '../api/api-context.tsx';
import type { ToolOutput } from '../api/tools.generated.ts';
import { useApp } from '../app-context.tsx';
import { useSize } from '../money/media/library.tsx';
import { ReadError, SectionHeader } from '../settings/access.tsx';
import { Loaded, SkeletonRows } from './parts.tsx';

const TOOL = 'media.usage.summary';
const COLUMNS = 5;
const SEARCH_MAX = 255;
type Sort = { by: 'size' | 'name'; direction: 'asc' | 'desc' };
type Page = ToolOutput<typeof TOOL>;
type Held = Page['totals']['files'];

const inputOf = (q: string, sort: Sort, cursor: string | null) => ({ limit: 100, sort: sort.by, direction: sort.direction, ...(q === '' ? {} : { q }), ...(cursor === null ? {} : { cursor }) });

export function MediaStorageSection() {
  const { t } = useApp();
  const size = useSize();
  const [typed, setTyped] = useState('');
  const q = useDeferredValue(typed.trim().slice(0, SEARCH_MAX));
  const [sort, setSort] = useState<Sort>({ by: 'size', direction: 'desc' });
  const first = useToolQuery(TOOL, inputOf(q, sort, null));
  const sortBy = (by: Sort['by']) => setSort((s) => (s.by === by ? { by, direction: s.direction === 'asc' ? 'desc' : 'asc' } : { by, direction: by === 'size' ? 'desc' : 'asc' }));
  const sortOf = (by: Sort['by']) => (sort.by === by ? sort.direction : 'none');
  return (
    <div className="flex flex-col gap-4" data-testid="settings-media-storage">
      <SectionHeader
        title={t('settings.section.media-storage')}
        actions={
          <div className="relative w-60" role="search">
            <Icon icon={Search} size="sm" className="pointer-events-none absolute start-2.5 top-1/2 -translate-y-1/2 text-text-muted" />
            <Input type="search" className="ps-8" aria-label={t('mediaStorage.search')} placeholder={t('mediaStorage.search')} value={typed} onChange={(e) => setTyped(e.target.value)} data-testid="media-storage-search" />
          </div>
        }
      />
      <Loaded query={first}>
        {(data) => (
          <>
            <p className="text-body text-text-secondary" data-testid="media-storage-totals">
              {t('mediaStorage.totals', {
                total: size(data.totals.bytes),
                files: size(data.totals.files.bytes),
                versions: size(data.totals.olderVersions.bytes),
                trash: size(data.totals.trash.bytes),
                count: data.count,
              })}
            </p>
            {data.subAccounts.length === 0 ? (
              <EmptyState icon={HardDrive} title={q === '' ? t('mediaStorage.empty') : t('mediaStorage.searchEmpty')} />
            ) : (
              <Table data-testid="media-storage">
                <TableHeader>
                  <TableRow>
                    <TableHead sort={sortOf('name')} onSort={() => sortBy('name')}>
                      {t('mediaStorage.subAccount')}
                    </TableHead>
                    <TableHead>{t('mediaStorage.files')}</TableHead>
                    <TableHead>{t('mediaStorage.versions')}</TableHead>
                    <TableHead>{t('mediaStorage.trash')}</TableHead>
                    <TableHead sort={sortOf('size')} onSort={() => sortBy('size')}>
                      {t('mediaStorage.total')}
                    </TableHead>
                  </TableRow>
                </TableHeader>
                <TableBody>
                  <Rows key={`${q}|${sort.by}|${sort.direction}`} page={data} q={q} sort={sort} />
                </TableBody>
              </Table>
            )}
          </>
        )}
      </Loaded>
    </div>
  );
}

function HeldCell({ held, testId }: { held: Held; testId: string }) {
  const { t, format } = useApp();
  const size = useSize();
  return (
    <TableCell data-testid={testId} data-bytes={held.bytes} data-count={held.count}>
      {t('mediaStorage.held', { size: size(held.bytes), count: format.number(held.count) })}
    </TableCell>
  );
}

function Rows({ page, q, sort }: { page: Page; q: string; sort: Sort }) {
  const { t } = useApp();
  const size = useSize();
  const [more, setMore] = useState(false);
  return (
    <>
      {page.subAccounts.map((s) => (
        <TableRow key={s.subAccountId} data-testid="media-storage-row" data-sub-account={s.subAccountId} data-bytes={s.bytes}>
          <TableCell className="font-medium">{s.name}</TableCell>
          <HeldCell held={s.files} testId="media-storage-files" />
          <HeldCell held={s.olderVersions} testId="media-storage-versions" />
          <HeldCell held={s.trash} testId="media-storage-trash" />
          <TableCell className="font-medium" data-testid="media-storage-total">
            {size(s.bytes)}
          </TableCell>
        </TableRow>
      ))}
      {page.cursor === null ? null : more ? (
        <NextRows cursor={page.cursor} q={q} sort={sort} />
      ) : (
        <TableRow>
          <TableCell colSpan={COLUMNS}>
            <Button size="sm" variant="ghost" onClick={() => setMore(true)} data-testid="media-storage-more">
              {t('mediaStorage.more')}
            </Button>
          </TableCell>
        </TableRow>
      )}
    </>
  );
}

function NextRows({ cursor, q, sort }: { cursor: string; q: string; sort: Sort }) {
  const next = useToolQuery(TOOL, inputOf(q, sort, cursor));
  if (next.data) return <Rows page={next.data} q={q} sort={sort} />;
  return (
    <TableRow>
      <TableCell colSpan={COLUMNS}>{next.error ? <ReadError error={next.error} onRetry={() => void next.refresh()} /> : <SkeletonRows rows={2} />}</TableCell>
    </TableRow>
  );
}

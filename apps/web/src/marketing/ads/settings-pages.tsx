// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { Button, EmptyState, Table, TableBody, TableCell, TableHead, TableHeader, TableRow, Tag } from '@mados/ui';
import { FileText } from 'lucide-react';
import { useApp } from '../../app-context.tsx';
import { useSettingsChange } from '../../settings/access.tsx';
import { AdIf, type AdAccountRow } from './common.tsx';
import { PartCard, SETTINGS_READS, TableBox } from './settings-common.tsx';

export function PagesPart({ accounts }: { accounts: readonly AdAccountRow[] }) {
  const { t, format } = useApp();
  const { change } = useSettingsChange();
  const pages = accounts.flatMap((a) => a.pages.map((p) => ({ ...p, account: a })));
  return (
    <PartCard icon={FileText} title={t('ads.settings.pages.title')} testId="ads-settings-pages">
      {pages.length === 0 ? (
        <EmptyState icon={FileText} title={t('ads.settings.pages.empty')} className="py-12" />
      ) : (
        <TableBox>
          <Table aria-label={t('ads.settings.pages.title')}>
            <TableHeader>
              <TableRow>
                <TableHead>{t('ads.settings.col.page')}</TableHead>
                <TableHead>{t('ads.settings.col.account')}</TableHead>
                <TableHead>{t('ads.settings.col.connected')}</TableHead>
                <TableHead className="w-40">
                  <span className="sr-only">{t('ads.settings.col.actions')}</span>
                </TableHead>
              </TableRow>
            </TableHeader>
            <TableBody>
              {pages.map((p) => {
                const isDefault = p.account.defaultPageRef === p.ref;
                return (
                  <TableRow key={`${p.account.id}:${p.ref}`} data-testid={`ads-settings-page-${p.name}`}>
                    <TableCell>
                      <span className="flex min-w-0 items-center gap-2">
                        <span className="truncate text-body-medium text-text">{p.name}</span>
                        {isDefault ? (
                          <Tag colour="blue" data-testid="ads-settings-page-default">
                            {t('ads.settings.pages.default')}
                          </Tag>
                        ) : null}
                      </span>
                    </TableCell>
                    <TableCell>{p.account.name}</TableCell>
                    <TableCell>{format.date(new Date(p.account.connectedAt))}</TableCell>
                    <TableCell className="text-end">
                      {isDefault || p.account.status === 'disconnected' ? null : (
                        <AdIf tool="ad-accounts.update">
                        <Button
                          size="sm"
                          variant="ghost"
                          onClick={() =>
                            void change({ tool: 'ad-accounts.update', input: { id: p.account.id, defaultPageRef: p.ref }, manage: true, done: () => t('ads.settings.pages.made', { page: p.name, account: p.account.name }), refresh: [...SETTINGS_READS] })
                          }
                          data-testid={`ads-settings-page-make-default-${p.name}`}
                        >
                          {t('ads.settings.pages.makeDefault')}
                        </Button>
                        </AdIf>
                      )}
                    </TableCell>
                  </TableRow>
                );
              })}
            </TableBody>
          </Table>
        </TableBox>
      )}
    </PartCard>
  );
}

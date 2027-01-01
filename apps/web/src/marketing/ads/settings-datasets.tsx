// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { Button, Checkbox, EmptyState, Mono, Notice, Table, TableBody, TableCell, TableHead, TableHeader, TableRow, Tag } from '@mados/ui';
import { Database } from 'lucide-react';
import { useState } from 'react';
import { useToolQuery } from '../../api/api-context.tsx';
import type { ToolInput } from '../../api/tools.generated.ts';
import { useApp } from '../../app-context.tsx';
import type { MessageKey } from '../../i18n/translator.ts';
import { ContactName } from '../../money/common.tsx';
import { useSettingsChange } from '../../settings/access.tsx';
import { AdIf, type AdAccountRow } from './common.tsx';
import { AccountChooser, PartCard, SETTINGS_READS, TableBox } from './settings-common.tsx';

const EVENTS = ['form-lead', 'booking', 'opportunity-won', 'payment'] as const;

export function DatasetsPart({ label, accounts }: { label: string; accounts: readonly AdAccountRow[] }) {
  const { t } = useApp();
  const [chosen, setChosen] = useState<string>(accounts[0]?.id ?? '');
  const account = accounts.find((a) => a.id === chosen) ?? accounts[0];
  return (
    <PartCard
      icon={Database}
      title={t('ads.settings.datasets.title')}
      testId="ads-settings-datasets"
      actions={<AccountChooser accounts={accounts} value={account?.id ?? ''} onChange={setChosen} testId="ads-settings-datasets-account" />}
    >
      {account ? (
        <>
          <Datasets key={account.id} account={account} label={label} />
          <Conversions key={`conversions-${account.id}`} account={account} />
        </>
      ) : (
        <EmptyState icon={Database} title={t('ads.settings.datasets.noAccount')} className="py-12" />
      )}
    </PartCard>
  );
}

function Datasets({ account, label }: { account: AdAccountRow; label: string }) {
  const { t } = useApp();
  const { change } = useSettingsChange();
  const read = useToolQuery('ad-accounts.datasets', account.status === 'disconnected' ? null : { id: account.id });
  if (account.status === 'disconnected') return <Notice title={t('ads.settings.datasets.disconnected', { name: account.name })} />;
  if (read.error && read.data === undefined)
    return (
      <Notice
        tone="danger"
        title={t('ads.settings.datasets.readError')}
        description={read.error.message}
        action={
          <Button size="sm" onClick={() => void read.refresh()} data-testid="ads-settings-datasets-retry">
            {t('ads.settings.retry')}
          </Button>
        }
        data-testid="ads-settings-datasets-error"
      />
    );
  if (read.data === undefined) return <p className="text-body text-text-muted">{t('ads.settings.datasets.asking', { network: label })}</p>;
  const { datasets, newName } = read.data;
  const choose = (datasetRef: string, dataset: string) =>
    void change({ tool: 'ad-accounts.update', input: { id: account.id, datasetRef }, manage: true, done: () => t('ads.settings.datasets.chosen', { dataset }), refresh: [...SETTINGS_READS] });
  const make = newName ? (
    <AdIf tool="ad-accounts.update">
      <Button size="sm" onClick={() => choose('new', newName)} data-testid="ads-settings-dataset-make">
        {t('ads.settings.datasets.make', { name: newName })}
      </Button>
    </AdIf>
  ) : null;
  if (datasets.length === 0)
    return (
      <EmptyState
        icon={Database}
        title={t('ads.settings.datasets.empty')}
        description={t(newName ? 'ads.settings.datasets.emptyMake' : 'ads.settings.datasets.emptyElsewhere', { network: label })}
        action={make}
        className="py-12"
        data-testid="ads-settings-datasets-empty"
      />
    );
  return (
    <>
    {account.datasetRef === null ? <Notice tone="warning" title={t('ads.settings.datasets.noneChosen')} action={make} data-testid="ads-settings-datasets-none" /> : null}
    <TableBox>
      <Table aria-label={t('ads.settings.datasets.title')}>
        <TableHeader>
          <TableRow>
            <TableHead>{t('ads.settings.col.dataset')}</TableHead>
            <TableHead>{t('ads.settings.col.kind')}</TableHead>
            <TableHead>{t('ads.settings.col.datasetId')}</TableHead>
            <TableHead className="w-56">{t('ads.settings.col.conversions')}</TableHead>
          </TableRow>
        </TableHeader>
        <TableBody>
          {datasets.map((d) => (
            <TableRow key={d.ref} data-testid={`ads-settings-dataset-${d.name}`}>
              <TableCell className="text-body-medium text-text">{d.name}</TableCell>
              <TableCell>{d.kind ? <Tag>{d.kind}</Tag> : '—'}</TableCell>
              <TableCell>
                <Mono>{d.ref}</Mono>
              </TableCell>
              <TableCell>
                {d.ref === account.datasetRef ? (
                  <Tag colour="green" data-testid="ads-settings-dataset-current">
                    {t('ads.settings.datasets.current')}
                  </Tag>
                ) : (
                  <AdIf tool="ad-accounts.update">
                  <Button size="sm" variant="ghost" onClick={() => choose(d.ref, d.name)} data-testid={`ads-settings-dataset-choose-${d.name}`}>
                    {t('ads.settings.datasets.choose')}
                  </Button>
                  </AdIf>
                )}
              </TableCell>
            </TableRow>
          ))}
        </TableBody>
      </Table>
    </TableBox>
    </>
  );
}

function Conversions({ account }: { account: AdAccountRow }) {
  const { t, format } = useApp();
  const { change } = useSettingsChange();
  const sent = useToolQuery('ad-conversions.list', { adAccountId: account.id, limit: 10 });
  const [events, setEvents] = useState<ToolInput<'ad-conversions.configure'>['events']>([]);
  return (
    <fieldset className="flex flex-col gap-3 border-t border-border pt-4" data-testid="ads-settings-conversions">
      <legend className="sr-only">{t('ads.settings.conversions.title')}</legend>
      <h3 className="text-body-strong text-text">{t('ads.settings.conversions.title')}</h3>
      <div className="flex flex-wrap gap-4">
        {EVENTS.map((e) => (
          <label key={e} className="flex items-center gap-2 text-body">
            <Checkbox checked={events.includes(e)} onCheckedChange={(c) => setEvents((now) => (c === true ? [...now, e] : now.filter((x) => x !== e)))} data-testid={`ads-settings-conversion-${e}`} />
            {t(`marketing.adAccounts.event.${e}` as MessageKey)}
          </label>
        ))}
      </div>
      <AdIf tool="ad-conversions.configure">
        <Button
          size="sm"
          className="self-start"
          onClick={() =>
            void change({
              tool: 'ad-conversions.configure',
              input: { adAccountId: account.id, events },
              manage: true,
              apply: (saved) => setEvents(saved.events),
              done: () => t('ads.settings.conversions.saved'),
              refresh: [...SETTINGS_READS],
            })
          }
          data-testid="ads-settings-conversions-save"
        >
          {t('ads.settings.conversions.save')}
        </Button>
      </AdIf>
      {sent.data?.conversions.length ? (
        <TableBox>
          <Table aria-label={t('ads.settings.conversions.latest')}>
            <TableHeader>
              <TableRow>
                <TableHead>{t('ads.settings.col.event')}</TableHead>
                <TableHead>{t('ads.settings.col.contact')}</TableHead>
                <TableHead>{t('ads.settings.col.status')}</TableHead>
                <TableHead>{t('ads.settings.col.when')}</TableHead>
              </TableRow>
            </TableHeader>
            <TableBody>
              {sent.data.conversions.map((c) => {
                const warned = c.status === 'sent' && (c.received === 0 || c.messages.length > 0);
                return (
                  <TableRow key={c.id}>
                    <TableCell>{c.name}</TableCell>
                    <TableCell>
                      <ContactName id={c.contactId} />
                    </TableCell>
                    <TableCell className={warned ? 'py-2 whitespace-normal' : undefined} data-testid="ads-settings-conversion-status">
                      {warned ? <span className="text-warning">{t('ads.settings.conversions.status.warning')}</span> : t(`ads.settings.conversions.status.${c.status}` as MessageKey)}
                      {c.reason ? <span className="ps-2 text-small text-text-muted">{c.reason}</span> : null}
                      {c.received === 0 ? <span className="block text-small text-text-muted">{t('ads.settings.conversions.noneReceived')}</span> : null}
                      {c.messages.map((m, i) => (
                        <span key={i} className="block text-small text-text-muted">
                          {m}
                        </span>
                      ))}
                      {warned && c.trace ? (
                        <span className="block text-small text-text-muted">
                          {t('ads.settings.conversions.trace')} <Mono>{c.trace}</Mono>
                        </span>
                      ) : null}
                    </TableCell>
                    <TableCell>
                      <Mono>{format.dateTime(new Date(c.happenedAt))}</Mono>
                    </TableCell>
                  </TableRow>
                );
              })}
            </TableBody>
          </Table>
        </TableBox>
      ) : null}
    </fieldset>
  );
}

// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { Badge, Button, EmptyState, Input, Notice, Select, SelectContent, SelectItem, SelectTrigger, SelectValue, Stat, Switch, Table, TableBody, TableCell, TableHead, TableHeader, TableRow, Tabs, TabsContent, TabsList, TabsTrigger, Textarea } from '@mados/ui';
import { Download, PhoneCall } from 'lucide-react';
import { useState } from 'react';
import { useApi, useToolQuery } from '../api/api-context.tsx';
import type { ToolInput, ToolOutput } from '../api/tools.generated.ts';
import type { ToolCallError } from '../api/tools.ts';
import { useApp } from '../app-context.tsx';
import type { MessageKey } from '../i18n/translator.ts';
import { saveBlob } from '../money/common.tsx';
import { SectionHeader, useSettingsChange } from '../settings/access.tsx';
import { SettingsCard, SettingsSection } from '../settings/section.tsx';
import { useToast } from '../shell/toasts.tsx';
import { AppLink, errorOf, Loaded } from './parts.tsx';

const TABS = ['overview', 'sub-accounts', 'defaults', 'warnings'] as const;
type Tab = (typeof TABS)[number];
const A2P = ['none', 'draft', 'pending', 'approved', 'rejected'] as const;
type A2p = (typeof A2P)[number];

type Row = ToolOutput<'phone.clients.list'>['rows'][number];
type Filters = ToolInput<'phone.clients.export'>;

const READS = ['phone.overview.get', 'phone.clients.list', 'phone.client-defaults.get', 'phone.warnings.get'];

export function PhoneIntegrationSection() {
  const { t } = useApp();
  const [tab, setTab] = useState<Tab>('overview');
  return (
    <SettingsSection data-testid="settings-phone-integration">
      <SectionHeader title={t('settings.section.phone-integration')} />
      <Tabs value={tab} onValueChange={(next) => setTab(TABS.find((id) => id === next) ?? 'overview')}>
        <TabsList aria-label={t('phoneIntegration.tabs')}>
          {TABS.map((id) => (
            <TabsTrigger key={id} value={id} data-testid={`phone-integration-tab-${id}`}>
              {t(`phoneIntegration.tab.${id}` as MessageKey)}
            </TabsTrigger>
          ))}
        </TabsList>
        <TabsContent value="overview">
          <Overview onFilter={() => setTab('sub-accounts')} />
        </TabsContent>
        <TabsContent value="sub-accounts">
          <SubAccounts />
        </TabsContent>
        <TabsContent value="defaults">
          <Defaults />
        </TabsContent>
        <TabsContent value="warnings">
          <Warnings />
        </TabsContent>
      </Tabs>
    </SettingsSection>
  );
}

const percent = (value: number | null, none: string) => (value === null ? none : `${value}%`);

function Overview({ onFilter }: { onFilter: () => void }) {
  const { t, format } = useApp();
  const textsHint = (texts: ToolOutput<'phone.overview.get'>['texts']) => {
    if (texts === null || texts.sent + texts.notSent === 0) return t('phoneIntegration.last30Days');
    const counts = { delivered: format.number(texts.delivered), total: format.number(texts.sent + texts.notSent), notSent: format.number(texts.notSent) };
    return t(texts.notSent > 0 ? 'phoneIntegration.textsDeliveredNotSent' : 'phoneIntegration.textsDeliveredOf', counts);
  };
  const overview = useToolQuery('phone.overview.get', {});
  return (
    <Loaded query={overview} rows={4}>
      {(o) => (
        <div className="flex flex-col gap-4" data-testid="phone-overview">
          <div className="grid grid-cols-2 gap-3 md:grid-cols-4">
            <Stat label={t('phoneIntegration.activeNumbers')} value={format.number(o.activeNumbers)} hint={t('phoneIntegration.acrossSubAccounts', { count: format.number(o.subAccounts) })} />
            <Stat label={t('phoneIntegration.deliveryRate')} value={o.texts === null ? t('phoneIntegration.unknown') : percent(o.texts.deliveryRate, t('phoneIntegration.noTexts'))} hint={textsHint(o.texts)} />
            <Stat label={t('phoneIntegration.portsInProgress')} value={format.number(o.portsInProgress)} />
            <Stat label={t('phoneIntegration.completionRate')} value={percent(o.calls.completionRate, t('phoneIntegration.noCalls'))} hint={t('phoneIntegration.last30Days')} />
          </div>
          <div className="flex flex-wrap gap-3">
            <AppLink href="/agency/settings/a2p-registrations" className="text-text hover:underline" data-testid="phone-overview-a2p">
              {t('phoneIntegration.linkA2p')}
            </AppLink>
            <button type="button" className="text-text hover:underline" onClick={onFilter} data-testid="phone-overview-table">
              {t('phoneIntegration.linkTable')}
            </button>
          </div>
          {o.issues.length === 0 ? (
            <EmptyState icon={PhoneCall} title={t('phoneIntegration.noIssues')} />
          ) : (
            <Table data-testid="phone-issues">
              <TableHeader>
                <TableRow>
                  <TableHead>{t('phoneIntegration.subAccount')}</TableHead>
                  <TableHead>{t('phoneIntegration.issue')}</TableHead>
                  <TableHead />
                </TableRow>
              </TableHeader>
              <TableBody>
                {o.issues.map((issue) => (
                  <TableRow key={`${issue.subAccount.id}-${issue.kind}`} data-testid="phone-issue" data-kind={issue.kind} data-level={issue.level}>
                    <TableCell className="font-medium">{issue.subAccount.name}</TableCell>
                    <TableCell className="whitespace-normal">
                      <span className="flex flex-col gap-0.5">
                        <span>
                          {t(`phoneIntegration.issue.${issue.kind}` as MessageKey)} {issue.level === 'attention' ? null : <Badge>{t(`phoneIntegration.level.${issue.level}` as MessageKey)}</Badge>}
                        </span>
                        <span className="text-small text-text-muted">{issue.detail}</span>
                      </span>
                    </TableCell>
                    <TableCell>
                      <AppLink href={issue.fixUrl} className="text-text hover:underline" aria-label={t('phoneIntegration.fixIn', { name: issue.subAccount.name })}>
                        {t('phoneIntegration.fix')}
                      </AppLink>
                    </TableCell>
                  </TableRow>
                ))}
              </TableBody>
            </Table>
          )}
        </div>
      )}
    </Loaded>
  );
}

function OnOff({ value, onChange, label, testId }: { value: boolean | undefined; onChange: (next: boolean | undefined) => void; label: string; testId: string }) {
  const { t } = useApp();
  return (
    <Select value={value === undefined ? 'all' : value ? 'on' : 'off'} onValueChange={(v) => onChange(v === 'all' ? undefined : v === 'on')}>
      <SelectTrigger className="w-40" aria-label={label} data-testid={testId}>
        <SelectValue />
      </SelectTrigger>
      <SelectContent>
        <SelectItem value="all">{label}</SelectItem>
        <SelectItem value="on">{t('phoneIntegration.on')}</SelectItem>
        <SelectItem value="off">{t('phoneIntegration.off')}</SelectItem>
      </SelectContent>
    </Select>
  );
}

function SubAccounts() {
  const { t, format } = useApp();
  const api = useApi();
  const toast = useToast();
  const { change } = useSettingsChange();
  const [q, setQ] = useState('');
  const [a2p, setA2p] = useState<A2p | 'all'>('all');
  const [lookups, setLookups] = useState<boolean | undefined>(undefined);
  const [issues, setIssues] = useState<boolean | undefined>(undefined);
  const [cursor, setCursor] = useState<string | null>(null);
  const filters: Filters = { ...(q.trim() === '' ? {} : { q: q.trim() }), ...(a2p === 'all' ? {} : { a2p }), ...(lookups === undefined ? {} : { lookups }), ...(issues === undefined ? {} : { issues }) };
  const list = useToolQuery('phone.clients.list', { ...filters, limit: 50, ...(cursor === null ? {} : { cursor }) });
  const [exporting, setExporting] = useState(false);
  const exportCsv = async () => {
    setExporting(true);
    try {
      const { data } = await api.change('phone.clients.export', filters);
      saveBlob(new Blob([data.csv], { type: 'text/csv' }), data.fileName);
      toast({ message: t('phoneIntegration.exported', { count: format.number(data.count) }) });
    } catch (caught) {
      toast({ message: errorOf(caught).message, tone: 'danger' });
    } finally {
      setExporting(false);
    }
  };
  const switchOne = (row: Row, input: { lookups?: boolean; recording?: boolean }) =>
    void change({
      tool: 'phone.clients.update',
      input: { clientId: row.subAccount.id, ...input },
      refresh: READS,
      done: () => t('phoneIntegration.switched', { name: row.subAccount.name }),
    });
  const refilter = (apply: () => void) => {
    apply();
    setCursor(null);
  };
  return (
    <div className="flex flex-col gap-4" data-testid="phone-clients">
      <div className="flex flex-wrap items-center gap-2">
        <Input className="w-60" value={q} onChange={(e) => refilter(() => setQ(e.target.value))} placeholder={t('phoneIntegration.search')} aria-label={t('phoneIntegration.search')} data-testid="phone-clients-search" />
        <Select value={a2p} onValueChange={(v) => refilter(() => setA2p(v as A2p | 'all'))}>
          <SelectTrigger className="w-44" aria-label={t('phoneIntegration.a2p')} data-testid="phone-clients-a2p">
            <SelectValue />
          </SelectTrigger>
          <SelectContent>
            <SelectItem value="all">{t('phoneIntegration.a2pAll')}</SelectItem>
            {A2P.map((s) => (
              <SelectItem key={s} value={s}>
                {t(`phoneIntegration.a2p.${s}` as MessageKey)}
              </SelectItem>
            ))}
          </SelectContent>
        </Select>
        <OnOff value={lookups} onChange={(v) => refilter(() => setLookups(v))} label={t('phoneIntegration.lookups')} testId="phone-clients-lookups" />
        <OnOff value={issues} onChange={(v) => refilter(() => setIssues(v))} label={t('phoneIntegration.toFix')} testId="phone-clients-issues" />
        <Button variant="secondary" onClick={() => void exportCsv()} disabled={exporting} data-testid="phone-clients-export">
          <Download aria-hidden />
          {t('phoneIntegration.export')}
        </Button>
      </div>
      <Loaded query={list} rows={6}>
        {(data) =>
          data.rows.length === 0 ? (
            <EmptyState icon={PhoneCall} title={t('phoneIntegration.noRows')} />
          ) : (
            <>
              <Table data-testid="phone-clients-table">
                <TableHeader>
                  <TableRow>
                    <TableHead>{t('phoneIntegration.subAccount')}</TableHead>
                    <TableHead>{t('phoneIntegration.numbers')}</TableHead>
                    <TableHead>{t('phoneIntegration.a2p')}</TableHead>
                    <TableHead>{t('phoneIntegration.lookups')}</TableHead>
                    <TableHead>{t('phoneIntegration.recording')}</TableHead>
                    <TableHead>{t('phoneIntegration.rebilling')}</TableHead>
                    <TableHead>{t('phoneIntegration.errorRate')}</TableHead>
                    <TableHead>{t('phoneIntegration.optOutRate')}</TableHead>
                  </TableRow>
                </TableHeader>
                <TableBody>
                  {data.rows.map((row) => (
                    <TableRow key={row.subAccount.id} data-testid="phone-client" data-sub-account={row.subAccount.id} data-issues={row.issues.length}>
                      <TableCell className="font-medium">
                        <AppLink href={`/s/${row.subAccount.id}/settings/phone-numbers`} className="text-text hover:underline">
                          {row.subAccount.name}
                        </AppLink>
                      </TableCell>
                      <TableCell>{format.number(row.activeNumbers)}</TableCell>
                      <TableCell>{t(`phoneIntegration.a2p.${row.a2p}` as MessageKey)}</TableCell>
                      <TableCell>
                        <Switch checked={row.lookups} onCheckedChange={(on) => switchOne(row, { lookups: on })} aria-label={t('phoneIntegration.lookupsIn', { name: row.subAccount.name })} data-testid="phone-client-lookups" />
                      </TableCell>
                      <TableCell>
                        {row.recording === null ? (
                          <span className="text-text-muted">{t('phoneIntegration.noNumbers')}</span>
                        ) : (
                          <span className="flex items-center gap-2">
                            <Switch checked={row.recording === 'all'} onCheckedChange={(on) => switchOne(row, { recording: on })} aria-label={t('phoneIntegration.recordingIn', { name: row.subAccount.name })} data-testid="phone-client-recording" />
                            {row.recording === 'some' ? <span className="text-small text-text-muted">{t('phoneIntegration.recordingSome')}</span> : null}
                          </span>
                        )}
                      </TableCell>
                      <TableCell>
                        {row.rebilling === null ? (
                          <span className="text-text-muted">{t('phoneIntegration.unknown')}</span>
                        ) : (
                          <AppLink href={`/agency/sub-accounts/${row.subAccount.id}?tab=rebilling`} className="text-text hover:underline" data-testid="phone-client-rebilling">
                            {row.rebilling.texts || row.rebilling.calls || row.rebilling.numbers ? t('phoneIntegration.on') : t('phoneIntegration.off')}
                          </AppLink>
                        )}
                      </TableCell>
                      <TableCell>{row.texts === null ? t('phoneIntegration.unknown') : percent(row.texts.errorRate, t('phoneIntegration.tooFew'))}</TableCell>
                      <TableCell>{row.texts === null ? t('phoneIntegration.unknown') : percent(row.texts.optOutRate, t('phoneIntegration.tooFew'))}</TableCell>
                    </TableRow>
                  ))}
                </TableBody>
              </Table>
              <div className="flex items-center gap-2">
                <span className="text-small text-text-muted">{t('phoneIntegration.count', { count: format.number(data.count) })}</span>
                {cursor !== null ? (
                  <Button size="sm" variant="ghost" onClick={() => setCursor(null)} data-testid="phone-clients-first">
                    {t('phoneIntegration.first')}
                  </Button>
                ) : null}
                {data.cursor !== null ? (
                  <Button size="sm" variant="ghost" onClick={() => setCursor(data.cursor)} data-testid="phone-clients-next">
                    {t('phoneIntegration.next')}
                  </Button>
                ) : null}
              </div>
            </>
          )
        }
      </Loaded>
    </div>
  );
}

function Defaults() {
  const { t } = useApp();
  const { change } = useSettingsChange();
  const defaults = useToolQuery('phone.client-defaults.get', {});
  return (
    <Loaded query={defaults} rows={2}>
      {(d) => (
        <div className="flex flex-col gap-3" data-testid="phone-defaults">
          <SettingsCard>
            <label className="flex items-center justify-between gap-4 px-6 py-5">
              <span className="flex flex-col gap-0.5">
                <span className="text-body-medium text-text">{t('phoneIntegration.lookups')}</span>
                <span className="text-small text-text-muted">{t('phoneIntegration.lookupsHint')}</span>
              </span>
              <Switch
                checked={d.automaticLookups}
                data-testid="phone-defaults-lookups"
                aria-label={t('phoneIntegration.lookups')}
                onCheckedChange={(on) =>
                  void change({
                    tool: 'phone.client-defaults.update',
                    input: { automaticLookups: on },
                    refresh: READS,
                    done: () => (on ? t('phoneIntegration.defaultsOn') : t('phoneIntegration.defaultsOff')),
                  })
                }
              />
            </label>
          </SettingsCard>
        </div>
      )}
    </Loaded>
  );
}

type WarningSettings = ToolOutput<'phone.warnings.get'>;

function Warnings() {
  const warnings = useToolQuery('phone.warnings.get', {});
  return <Loaded query={warnings} rows={4}>{(w) => <WarningsForm key={JSON.stringify(w)} settings={w} />}</Loaded>;
}

const numberOr = (text: string, fallback: number) => {
  const n = Number(text);
  return text.trim() === '' || Number.isNaN(n) ? fallback : n;
};

function WarningsForm({ settings }: { settings: WarningSettings }) {
  const { t } = useApp();
  const { change } = useSettingsChange();
  const [errorWarning, setErrorWarning] = useState(String(settings.errorRate.warning));
  const [errorRestriction, setErrorRestriction] = useState(String(settings.errorRate.restriction));
  const [optOutWarning, setOptOutWarning] = useState(String(settings.optOutRate.warning));
  const [optOutRestriction, setOptOutRestriction] = useState(String(settings.optOutRate.restriction));
  const [recipients, setRecipients] = useState(settings.recipients.join('\n'));
  const [error, setError] = useState<ToolCallError | null>(null);
  const save = () => {
    setError(null);
    void change({
      tool: 'phone.warnings.update',
      input: {
        errorRate: { warning: numberOr(errorWarning, settings.errorRate.warning), restriction: numberOr(errorRestriction, settings.errorRate.restriction) },
        optOutRate: { warning: numberOr(optOutWarning, settings.optOutRate.warning), restriction: numberOr(optOutRestriction, settings.optOutRate.restriction) },
        recipients: recipients
          .split(/[\n,;]/)
          .map((r) => r.trim())
          .filter((r) => r !== ''),
      },
      refresh: READS,
      done: () => t('phoneIntegration.warningsSaved'),
      onError: (refused) => {
        setError(refused);
        return true;
      },
    });
  };
  const field = (label: string, value: string, set: (v: string) => void, testId: string) => (
    <label className="flex flex-col gap-1">
      <span className="text-small text-text-muted">{label}</span>
      <Input type="number" min={0} max={100} step={0.1} value={value} onChange={(e) => set(e.target.value)} data-testid={testId} />
    </label>
  );
  return (
    <div className="flex flex-col gap-4" data-testid="phone-warnings">
      <SettingsCard title={t('phoneIntegration.errorRate')}>
        <div className="grid grid-cols-2 gap-3 px-6 py-5">
          {field(t('phoneIntegration.warningLevel'), errorWarning, setErrorWarning, 'phone-warnings-error-warning')}
          {field(t('phoneIntegration.restrictionLevel'), errorRestriction, setErrorRestriction, 'phone-warnings-error-restriction')}
        </div>
      </SettingsCard>
      <SettingsCard title={t('phoneIntegration.optOutRate')}>
        <div className="grid grid-cols-2 gap-3 px-6 py-5">
          {field(t('phoneIntegration.warningLevel'), optOutWarning, setOptOutWarning, 'phone-warnings-opt-out-warning')}
          {field(t('phoneIntegration.restrictionLevel'), optOutRestriction, setOptOutRestriction, 'phone-warnings-opt-out-restriction')}
        </div>
      </SettingsCard>
      <SettingsCard title={t('phoneIntegration.recipients')} description={t('phoneIntegration.recipientsHint')}>
        <div className="px-6 py-5">
          <Textarea
            value={recipients}
            onChange={(e) => setRecipients(e.target.value)}
            aria-label={t('phoneIntegration.recipients')}
            data-testid="phone-warnings-recipients"
          />
        </div>
      </SettingsCard>
      {error ? <Notice tone="danger" title={t('account.refused')} description={error.message} /> : null}
      <div>
        <Button onClick={save} data-testid="phone-warnings-save">
          {t('phoneIntegration.save')}
        </Button>
      </div>
    </div>
  );
}

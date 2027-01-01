// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { isWalletStop } from '@mados/shared';
import {
  Badge,
  Button,
  Dialog,
  DialogContent,
  EmptyState,
  Icon,
  Mono,
  Notice,
  Select,
  SelectContent,
  SelectItem,
  SelectTrigger,
  SelectValue,
  Skeleton,
  Switch,
  Table,
  TableBody,
  TableCell,
  TableHead,
  TableHeader,
  TableRow,
  Textarea,
} from '@mados/ui';
import { useRouterState } from '@tanstack/react-router';
import { Bot, MailCheck, Play } from 'lucide-react';
import { useEffect, useState } from 'react';
import { useApi, useToolQuery } from '../../api/api-context.tsx';
import { errorOf } from '../../api/tools.ts';
import { useApp } from '../../app-context.tsx';
import { NotSentWords, SendAgainButton, TopUpLink } from '../../conversations/not-sent.tsx';
import { NOT_SENT } from '../../conversations/types.ts';
import type { MessageKey } from '../../i18n/translator.ts';
import { ReadError, ReadNotice, ReadOnlyNotice, SectionHeader, useSettingsAccess, useSettingsChange } from '../../settings/access.tsx';
import { SettingsCard, SettingsCardBody, SettingsField, SettingsSearch, SettingsSection, SettingsToggle } from '../../settings/section.tsx';
import { usePagedList } from '../../shared/pages.tsx';

type EmailStatus = 'queued' | 'sent' | 'delivered' | 'bounced' | 'complained' | 'blocked' | 'held' | 'failed';

interface Checked {
  address: string;
  result: 'valid' | 'invalid' | 'risky' | 'unknown';
  charged: boolean;
}

const TONE: Partial<Record<EmailStatus, 'success' | 'danger' | 'warning'>> = { delivered: 'success', bounced: 'danger', complained: 'danger', blocked: 'danger', failed: 'danger', queued: 'warning', held: 'warning' };

function useSettled(text: string): string {
  const [value, setValue] = useState(text);
  useEffect(() => {
    const timer = window.setTimeout(() => setValue(text.trim()), 300);
    return () => window.clearTimeout(timer);
  }, [text]);
  return value;
}

function Rate({ value, limit, paused }: { value: number; limit?: number; paused?: boolean }) {
  const { t, format } = useApp();
  const over = paused === true && limit !== undefined && value > limit;
  const percent = (n: number) => t('messaging.delivery.percent', { value: format.number(Math.round(n * 1000) / 10) });
  return (
    <Mono className={over ? 'text-mono-meta text-danger' : 'text-mono-meta text-text'}>
      {limit === undefined ? percent(value) : t('messaging.delivery.ofLimit', { value: percent(value), limit: percent(limit) })}
    </Mono>
  );
}

function Health({ readOnly }: { readOnly: boolean }) {
  const { t, format } = useApp();
  const { change } = useSettingsChange();
  const read = useToolQuery('email-health.get', {});
  const domains = read.data?.domains ?? [];
  const paused = domains.filter((d) => d.marketing === 'paused');
  return (
    <SettingsCard title={t('messaging.delivery.health')} data-testid="email-health">
      {read.error || !read.data || domains.length === 0 ? (
        <div className="px-6 py-4">
          {read.error ? <ReadError error={read.error} onRetry={() => void read.refresh()} /> : null}
          {!read.data && !read.error ? <Skeleton className="h-16 w-full" /> : null}
          {read.data && domains.length === 0 ? <p className="text-small text-text-muted">{t('messaging.delivery.noDomains')}</p> : null}
        </div>
      ) : null}
      {paused.length ? (
        <div className="flex flex-col gap-2 py-3">
          {paused.map((d) => (
            <Notice
              key={d.domainId ?? d.domain}
              tone="danger"
              title={t('messaging.delivery.pausedTitle', { domain: d.domain })}
              description={d.pausedReason ?? ''}
              action={
                <Button
                  size="sm"
                  disabled={readOnly}
                  onClick={() => void change({ tool: 'email-health.resume', input: d.domainId ? { domainId: d.domainId } : {}, done: () => t('messaging.delivery.resumed', { domain: d.domain }), refresh: ['email-health.get'] })}
                  data-testid="health-resume"
                >
                  <Icon icon={Play} size="sm" />
                  {t('messaging.delivery.resume')}
                </Button>
              }
            />
          ))}
        </div>
      ) : null}
      {domains.length ? (
          <Table aria-label={t('messaging.delivery.health')}>
            <TableHeader>
              <TableRow>
                <TableHead className="ps-6">{t('messaging.delivery.domain')}</TableHead>
                <TableHead>{t('messaging.delivery.sent')}</TableHead>
                <TableHead>{t('messaging.delivery.delivered')}</TableHead>
                <TableHead>{t('messaging.delivery.bounces')}</TableHead>
                <TableHead>{t('messaging.delivery.complaints')}</TableHead>
                <TableHead className="pe-6">{t('messaging.delivery.marketing')}</TableHead>
              </TableRow>
            </TableHeader>
            <TableBody>
              {domains.map((d) => (
                <TableRow key={d.domainId ?? d.domain} data-testid="health-domain">
                  <TableCell className="ps-6">
                    <Mono className="text-mono-meta text-text">{d.domain}</Mono>
                  </TableCell>
                  <TableCell>
                    <Mono className="text-mono-meta">{format.number(d.sent)}</Mono>
                  </TableCell>
                  <TableCell>
                    <Rate value={d.deliveryRate} />
                  </TableCell>
                  <TableCell>
                    <Rate value={d.bounceRate} limit={d.limits.bounceRate} paused={d.marketing === 'paused'} />
                  </TableCell>
                  <TableCell>
                    <Rate value={d.complaintRate} limit={d.limits.complaintRate} paused={d.marketing === 'paused'} />
                  </TableCell>
                  <TableCell className="pe-6">
                    <Badge tone={d.marketing === 'active' ? 'success' : 'danger'}>{t(d.marketing === 'active' ? 'messaging.delivery.active' : 'messaging.delivery.paused')}</Badge>
                  </TableCell>
                </TableRow>
              ))}
            </TableBody>
          </Table>
      ) : null}
    </SettingsCard>
  );
}

function EmailEvents({ id, onClose }: { id: string | null; onClose: () => void }) {
  const { t, format } = useApp();
  const read = useToolQuery('email-logs.get', id ? { id } : null);
  const email = read.data;
  const pathname = useRouterState({ select: (s) => s.location.pathname });
  const reason = email?.status === 'blocked' && isWalletStop(email.blockReason) ? email.blockReason : null;
  const notSent = reason === null ? undefined : NOT_SENT[reason];
  return (
    <Dialog open={id !== null} onOpenChange={(open) => (open ? undefined : onClose())}>
      <DialogContent title={email?.subject || t('messaging.delivery.email')} description={email ? t('messaging.delivery.fromTo', { from: email.from, to: email.to.join(', ') }) : ''} closeLabel={t('shell.close')}>
        {read.error ? <ReadNotice title={t('messaging.delivery.logError')} error={read.error} /> : null}
        {!email && !read.error ? <Skeleton className="h-24 w-full" /> : null}
        {email ? (
          <div className="flex flex-col gap-3" data-testid="email-events">
            <span className="flex flex-wrap items-center gap-2">
              <Badge tone={TONE[email.status] ?? 'neutral'}>{t(`messaging.delivery.status.${email.status}` as MessageKey)}</Badge>
              {email.statusDetail && reason === null ? <span className="text-small text-text-muted">{email.statusDetail}</span> : null}
            </span>
            {reason ? (
              <Notice
                tone="danger"
                title={t('conversations.state.blockedTitle')}
                description={reason === 'spending-cap' && email.statusDetail ? email.statusDetail : notSent ? <NotSentWords reason={reason} /> : email.statusDetail ?? ''}
                data-testid="email-wallet-stopped"
                action={
                  <span className="flex flex-wrap items-center gap-2">
                    <TopUpLink reason={reason} back={`${pathname}?${new URLSearchParams({ email: email.id }).toString()}`} testId="email-top-up" />
                    {email.messageId ? <SendAgainButton messageId={email.messageId} testId="email-send-again" /> : null}
                  </span>
                }
              />
            ) : null}
            {email.events.length === 0 ? (
              <p className="text-small text-text-muted">{t('messaging.delivery.noEvents')}</p>
            ) : (
              <ol className="flex flex-col gap-1">
                {email.events.map((e) => (
                  <li key={e.id} className="flex flex-wrap items-center gap-2 text-small">
                    <Mono className="text-mono-meta text-text-muted">{format.dateTime(new Date(e.at))}</Mono>
                    <span className="text-text">{t(`messaging.delivery.event.${e.type}` as MessageKey)}</span>
                    {e.automated ? (
                      <Badge>
                        <Icon icon={Bot} size="xs" />
                        {t('messaging.delivery.automated')}
                      </Badge>
                    ) : null}
                    {e.url ? <Mono className="truncate text-mono-meta text-text-muted">{e.url}</Mono> : null}
                  </li>
                ))}
              </ol>
            )}
          </div>
        ) : null}
      </DialogContent>
    </Dialog>
  );
}

function Log() {
  const { t, format } = useApp();
  const [text, setText] = useState('');
  const q = useSettled(text);
  const asked = useRouterState({ select: (s) => (s.location.search as Record<string, unknown>)['email'] });
  const [open, setOpen] = useState<string | null>(typeof asked === 'string' && asked !== '' ? asked : null);
  const list = usePagedList('email-logs.list', { limit: 50, ...(q ? { q } : {}) });
  const emails = list.data?.emails ?? [];
  return (
    <SettingsCard
      title={t('messaging.delivery.log')}
      data-testid="email-log"
      aside={<SettingsSearch label={t('messaging.delivery.search')} value={text} onChange={setText} data-testid="email-log-search" />}
    >
        {list.error ? (
          <div className="px-6 py-4">
            <ReadError error={list.error} onRetry={() => void list.refresh()} />
          </div>
        ) : null}
        {!list.data && !list.error ? <Skeleton className="m-6 h-24" /> : null}
        {list.data && emails.length === 0 ? <EmptyState icon={MailCheck} title={t('messaging.delivery.logEmpty')} /> : null}
        {emails.length ? (
          <Table aria-label={t('messaging.delivery.log')}>
            <TableHeader>
              <TableRow>
                <TableHead className="ps-6">{t('messaging.delivery.to')}</TableHead>
                <TableHead>{t('messaging.delivery.subject')}</TableHead>
                <TableHead>{t('messaging.delivery.state')}</TableHead>
                <TableHead className="pe-6">{t('messaging.delivery.when')}</TableHead>
              </TableRow>
            </TableHeader>
            <TableBody>
              {emails.map((email) => (
                <TableRow key={email.id} className="cursor-pointer" onClick={() => setOpen(email.id)} data-testid="email-log-row">
                  <TableCell className="ps-6">
                    <button type="button" className="max-w-56 truncate text-start text-body text-text hover:underline" onClick={() => setOpen(email.id)}>
                      {email.to.join(', ')}
                    </button>
                  </TableCell>
                  <TableCell>
                    <span className="block max-w-64 truncate text-body">{email.subject}</span>
                  </TableCell>
                  <TableCell>
                    <span className="flex flex-wrap items-center gap-1">
                      <Badge tone={TONE[email.status] ?? 'neutral'}>{t(`messaging.delivery.status.${email.status}` as MessageKey)}</Badge>
                      {email.openedAt ? <Badge>{t('messaging.delivery.event.opened')}</Badge> : null}
                      {email.clickedAt ? <Badge>{t('messaging.delivery.event.clicked')}</Badge> : null}
                    </span>
                  </TableCell>
                  <TableCell className="pe-6">
                    <Mono className="text-mono-meta text-text-secondary">{email.sentAt ?? email.dueAt ? format.dateTime(new Date(email.sentAt ?? email.dueAt ?? '')) : ''}</Mono>
                  </TableCell>
                </TableRow>
              ))}
            </TableBody>
          </Table>
        ) : null}
        {list.pager}
      <EmailEvents id={open} onClose={() => setOpen(null)} />
    </SettingsCard>
  );
}

function Suppressions({ readOnly }: { readOnly: boolean }) {
  const { t, format } = useApp();
  const { change } = useSettingsChange();
  const [text, setText] = useState('');
  const address = useSettled(text);
  const list = usePagedList('email-suppressions.list', { limit: 50, ...(address ? { address } : {}) });
  const rows = list.data?.suppressions ?? [];
  return (
    <SettingsCard
      title={t('messaging.delivery.suppressions')}
      data-testid="email-suppressions"
      aside={<SettingsSearch label={t('messaging.delivery.searchAddress')} value={text} onChange={setText} />}
    >
        {list.error ? (
          <div className="px-6 py-4">
            <ReadError error={list.error} onRetry={() => void list.refresh()} />
          </div>
        ) : null}
        {!list.data && !list.error ? <Skeleton className="m-6 h-16" /> : null}
        {list.data && rows.length === 0 ? <p className="px-6 py-4 text-small text-text-muted">{t('messaging.delivery.noSuppressions')}</p> : null}
        {rows.length ? (
          <Table aria-label={t('messaging.delivery.suppressions')}>
            <TableHeader>
              <TableRow>
                <TableHead className="ps-6">{t('messaging.delivery.address')}</TableHead>
                <TableHead>{t('messaging.delivery.reason')}</TableHead>
                <TableHead>{t('messaging.delivery.since')}</TableHead>
                <TableHead className="pe-6">
                  <span className="sr-only">{t('settings.actions')}</span>
                </TableHead>
              </TableRow>
            </TableHeader>
            <TableBody>
              {rows.map((s) => (
                <TableRow key={s.id} data-testid="suppression">
                  <TableCell className="ps-6">
                    {s.address === null ? <span className="text-text-muted">{t('messaging.delivery.elsewhere')}</span> : <Mono className="text-mono-meta text-text">{s.address}</Mono>}
                  </TableCell>
                  <TableCell>
                    <Badge tone={s.reason === 'bounce' ? 'warning' : 'danger'}>{t(`messaging.delivery.reason.${s.reason}` as MessageKey)}</Badge>
                  </TableCell>
                  <TableCell>
                    <Mono className="text-mono-meta text-text-secondary">{format.date(new Date(s.at))}</Mono>
                    {s.expiresAt ? <span className="block text-caption text-text-muted">{t('messaging.delivery.until', { date: format.date(new Date(s.expiresAt)) })}</span> : null}
                  </TableCell>
                  <TableCell className="pe-6 text-end">
                    {s.clearable ? (
                      <Button size="sm" variant="ghost" disabled={readOnly} onClick={() => void change({ tool: 'email-suppressions.clear', input: { id: s.id }, done: () => t('messaging.delivery.cleared', { address: s.address ?? '' }), refresh: ['email-suppressions.list'] })} data-testid="suppression-clear">
                        {t('messaging.delivery.clear')}
                      </Button>
                    ) : null}
                  </TableCell>
                </TableRow>
              ))}
            </TableBody>
          </Table>
        ) : null}
        {list.pager}
    </SettingsCard>
  );
}

interface ValidationSettings {
  enabled: boolean;
  risky: 'send' | 'skip';
  recheckAfterDays: number;
}

function Validation({ readOnly }: { readOnly: boolean }) {
  const { t } = useApp();
  const api = useApi();
  const { change } = useSettingsChange();
  const settings = useToolQuery('email-validation.settings.get', {});
  const set = (input: Partial<Pick<ValidationSettings, 'enabled' | 'risky'>>) =>
    void change({ tool: 'email-validation.settings.update', input, done: (s) => t(s.enabled ? 'messaging.delivery.validationOn' : 'messaging.delivery.validationOff'), refresh: ['email-validation.settings.get'] });
  const s = settings.data;
  const [text, setText] = useState('');
  const [busy, setBusy] = useState(false);
  const [problem, setProblem] = useState<string | null>(null);
  const [results, setResults] = useState<Checked[]>([]);
  const addresses = [...new Set(text.split(/[\s,;]+/).map((a) => a.trim()).filter(Boolean))];
  const run = async () => {
    setBusy(true);
    setProblem(null);
    try {
      const out = await api.call('email-validation.run', { addresses });
      setResults(out.results);
    } catch (error) {
      setProblem(errorOf(error).message);
    } finally {
      setBusy(false);
    }
  };
  return (
    <SettingsCard title={t('messaging.delivery.validation')} data-testid="email-validation">
      <SettingsCardBody>
        {settings.error ? (
          <div className="sm:col-span-2">
            <ReadError error={settings.error} onRetry={() => void settings.refresh()} />
          </div>
        ) : null}
        {s ? (
          <>
            <SettingsToggle
              htmlFor="validation-enabled"
              label={t('messaging.delivery.validationBulk')}
              hint={t('messaging.delivery.validationBulkHint')}
              control={<Switch id="validation-enabled" checked={s.enabled} disabled={readOnly} onCheckedChange={(enabled) => set({ enabled })} data-testid="validation-enabled" />}
            />
            {s.enabled ? (
              <SettingsField half label={t('messaging.delivery.validationRisky')} htmlFor="validation-risky">
                <Select value={s.risky} disabled={readOnly} onValueChange={(risky) => set({ risky: risky as 'send' | 'skip' })}>
                  <SelectTrigger id="validation-risky" data-testid="validation-risky">
                    <SelectValue />
                  </SelectTrigger>
                  <SelectContent>
                    <SelectItem value="send">{t('messaging.delivery.risky.send')}</SelectItem>
                    <SelectItem value="skip">{t('messaging.delivery.risky.skip')}</SelectItem>
                  </SelectContent>
                </Select>
              </SettingsField>
            ) : null}
          </>
        ) : settings.error ? null : (
          <Skeleton className="h-12 w-full sm:col-span-2" />
        )}
        <SettingsField label={t('messaging.delivery.validationAddresses')} htmlFor="validation-addresses">
          <Textarea id="validation-addresses" value={text} onChange={(e) => setText(e.target.value)} className="min-h-16" data-testid="validation-addresses" />
        </SettingsField>
        <div className="flex flex-col items-start gap-3 sm:col-span-2">
          <Button disabled={readOnly || busy || addresses.length === 0} onClick={() => void run()} data-testid="validation-run">
            <Icon icon={MailCheck} size="sm" />
            {t('messaging.delivery.validationRun', { count: addresses.length })}
          </Button>
          {problem ? <Notice tone="danger" className="w-full" title={t('messaging.delivery.validationRefused')} description={problem} /> : null}
          {results.length ? (
            <ul className="flex flex-col gap-1" data-testid="validation-results">
              {results.map((r) => (
                <li key={r.address} className="flex items-center gap-2 text-small">
                  <Mono className="text-mono-meta text-text">{r.address}</Mono>
                  <Badge tone={r.result === 'valid' ? 'success' : r.result === 'invalid' ? 'danger' : 'warning'}>{t(`messaging.delivery.result.${r.result}` as MessageKey)}</Badge>
                </li>
              ))}
            </ul>
          ) : null}
        </div>
      </SettingsCardBody>
    </SettingsCard>
  );
}

export function EmailDeliverySection() {
  const { t } = useApp();
  const { refused } = useSettingsAccess();
  const readOnly = refused !== null;
  return (
    <SettingsSection data-testid="settings-email-delivery">
      <SectionHeader title={t('settings.section.email-delivery')} />
      <ReadOnlyNotice />
      <Health readOnly={readOnly} />
      <Log />
      <Suppressions readOnly={readOnly} />
      <Validation readOnly={readOnly} />
    </SettingsSection>
  );
}

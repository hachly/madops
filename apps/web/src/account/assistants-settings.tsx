// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { Badge, Button, Dialog, DialogContent, EmptyState, FieldRow, Icon, Notice, Select, SelectContent, SelectItem, SelectTrigger, SelectValue, Switch } from '@mados/ui';
import { Bot, Plus, ShieldOff } from 'lucide-react';
import { useState, type ReactNode } from 'react';
import { useApi, useSession, useToolQuery } from '../api/api-context.tsx';
import type { ToolCallError } from '../api/tools.ts';
import { useApp } from '../app-context.tsx';
import type { MessageKey } from '../i18n/translator.ts';
import { SectionHeader, useSettingsChange } from '../settings/access.tsx';
import { CopyValue, SettingsCard, SettingsField, SettingsSection } from '../settings/section.tsx';
import { MoneyInput } from '../shared/money-input.tsx';
import { PersonName } from '../shared/people.tsx';
import { errorOf, FormDialog, Loaded, type Money } from './parts.tsx';

type SendLimit = 'inherit' | 'on' | 'off';
const SEND_LIMITS: readonly SendLimit[] = ['inherit', 'on', 'off'];
export type Approvals = 'at-once' | 'ask';

interface Grant {
  id: string;
  sponsorId: string;
  clientId: string;
  subAccountIds: string[];
  access: 'read-draft' | 'full';
  withoutTools: string[];
  spendingCap: Money | null;
  spent: Money;
  expiresAt: string | null;
  sendLimit: SendLimit;
  approvals: Approvals;
  status: 'active' | 'expired' | 'revoked' | 'ended';
  tools: string[] | null;
  accountScope: boolean;
}

const READS = ['grants.list', 'send-limits.get'] as const;
const STATUS_TONE = { active: 'success', expired: 'neutral', revoked: 'danger', ended: 'neutral' } as const;

const IN_APP = 'in-app-assistant';

function useClientName() {
  const { t } = useApp();
  return (clientId: string) => (clientId === IN_APP ? t('assistants.inApp') : clientId);
}

export function ConnectedAssistantsSection() {
  const { t } = useApp();
  const grants = useToolQuery('grants.list', {});
  const [ended, setEnded] = useState(false);
  const [capFor, setCapFor] = useState<Grant | null>(null);
  const [connecting, setConnecting] = useState(false);
  return (
    <SettingsSection width="form" data-testid="settings-connected-assistants">
      <SectionHeader
        title={t('settings.section.connected-assistants')}
        actions={
          <>
            <label className="flex items-center gap-2 text-small text-text-secondary">
              <Switch checked={ended} onCheckedChange={setEnded} aria-label={t('assistants.showEnded')} />
              {t('assistants.showEnded')}
            </label>
            <Button variant="primary" onClick={() => setConnecting(true)} data-testid="assistant-connect-open">
              <Icon icon={Plus} size="sm" />
              {t('assistants.connect')}
            </Button>
          </>
        }
      />
      <Loaded query={grants} rows={3}>
        {(data) => {
          const shown = data.grants.filter((g) => ended || g.status === 'active');
          return shown.length === 0 ? (
            <SettingsCard>
              <EmptyState icon={Bot} title={t('assistants.empty')} />
            </SettingsCard>
          ) : (
            <ul className="flex flex-col gap-6" data-testid="grants">
              {shown.map((g) => (
                <GrantCard key={g.id} grant={g} onCap={() => setCapFor(g)} />
              ))}
            </ul>
          );
        }}
      </Loaded>
      <CapDialog grant={capFor} onClose={() => setCapFor(null)} />
      {connecting ? <ConnectDialog onClose={() => setConnecting(false)} /> : null}
    </SettingsSection>
  );
}

function ConnectDialog({ onClose }: { onClose: () => void }) {
  const { t } = useApp();
  const how = useToolQuery('grants.connect.get', {});
  const [picked, setPicked] = useState<string>('claude');
  const app = how.data?.apps.find((a) => a.id === picked);
  const copy = { copyLabel: t('snapshots.copy'), copiedLabel: t('snapshots.sharedLink.copied') };
  return (
    <Dialog open onOpenChange={(next) => (next ? null : onClose())}>
      <DialogContent title={t('assistants.connect')} closeLabel={t('shell.close')} data-testid="assistant-connect">
        <Loaded query={how} rows={5}>
          {(data) => (
            <div className="flex flex-col gap-4">
              <SettingsField label={t('assistants.address')}>
                <CopyValue wrap value={data.address} {...copy} data-testid="assistant-connect-address" />
              </SettingsField>
              <FieldRow label={t('assistants.connectApp')} htmlFor="assistant-connect-app">
                <Select value={picked} onValueChange={setPicked}>
                  <SelectTrigger id="assistant-connect-app">
                    <SelectValue />
                  </SelectTrigger>
                  <SelectContent>
                    {data.apps.map((a) => (
                      <SelectItem key={a.id} value={a.id}>
                        {a.name}
                      </SelectItem>
                    ))}
                  </SelectContent>
                </Select>
              </FieldRow>
              <ol className="flex list-decimal flex-col gap-1.5 ps-5 text-body text-text" data-testid="assistant-connect-steps">
                {app?.steps.map((step) => (
                  <li key={step} className="wrap-anywhere">
                    {step}
                  </li>
                ))}
              </ol>
              {app?.command ? <CopyValue wrap value={app.command} {...copy} className="rounded-md bg-surface-subtle p-2" /> : null}
              {app?.config ? <CopyValue wrap value={app.config.text} {...copy} className="rounded-md bg-surface-subtle p-2 whitespace-pre-wrap" /> : null}
            </div>
          )}
        </Loaded>
      </DialogContent>
    </Dialog>
  );
}

function GrantCard({ grant: g, onCap }: { grant: Grant; onCap: () => void }) {
  const { t, format } = useApp();
  const { session } = useSession();
  const { change } = useSettingsChange();
  const clientName = useClientName();
  const names = new Map((session?.subAccounts ?? []).map((s) => [s.id, s.name]));
  const reach = g.accountScope ? t('assistants.wholeAccount') : g.subAccountIds.map((id) => names.get(id) ?? t('assistants.otherSubAccount')).join(', ');
  const active = g.status === 'active';
  const mine = g.sponsorId === session?.userId;
  const money = (m: Money) => format.micros(m.amountMicros, m.currency);
  const overCap = g.spendingCap !== null && g.spent.amountMicros >= g.spendingCap.amountMicros;
  const row = (label: string, value: ReactNode, testId?: string) => (
    <div className="flex flex-col gap-0.5 sm:flex-row sm:gap-3" {...(testId ? { 'data-testid': testId } : {})}>
      <dt className="w-36 shrink-0 text-small text-text-muted sm:pt-0.5">{label}</dt>
      <dd className="min-w-0 text-body text-text">{value}</dd>
    </div>
  );
  return (
    <li data-grant={clientName(g.clientId)}>
      <SettingsCard
        title={
          <span className="inline-flex flex-wrap items-center gap-2">
            <Icon icon={Bot} size="sm" className="text-text-muted" />
            <span className="break-all">{clientName(g.clientId)}</span>
            <Badge tone={STATUS_TONE[g.status]}>{t(`assistants.status.${g.status}` as MessageKey)}</Badge>
          </span>
        }
        aside={
          active ? (
            <Button
              size="sm"
              variant="ghost"
              onClick={() => void change({ tool: 'grants.revoke', input: { id: g.id }, refresh: READS, manage: false, done: () => t('assistants.revoked', { name: clientName(g.clientId) }) })}
              data-testid={`grant-revoke-${g.id}`}
            >
              <Icon icon={ShieldOff} size="sm" />
              {t('assistants.revoke')}
            </Button>
          ) : undefined
        }
      >
        <dl className="flex flex-col gap-3 px-6 py-4">
          {row(t('assistants.for'), <PersonName userId={g.sponsorId} />)}
          {row(t('assistants.reach'), reach)}
          {row(t('assistants.access'), g.tools ? t('assistants.namedTools', { count: format.number(g.tools.length) }) : g.access === 'full' ? t('assistants.full') : t('assistants.readDraft'))}
          {row(
            t(g.clientId === IN_APP ? 'assistants.itsWorkflows' : 'assistants.approvals'),
            <div className="flex flex-col gap-1">
              {active && mine ? (
                <div className="w-44">
                  <ApprovalsSelect
                    label={t('assistants.approvals')}
                    value={g.approvals}
                    onChange={(approvals) => void change({ tool: 'grants.update', input: { id: g.id, approvals }, refresh: READS, manage: false, done: () => t('assistants.saved') })}
                  />
                </div>
              ) : (
                t(g.approvals === 'ask' ? 'assistant.mode.ask' : 'assistant.mode.auto')
              )}
              <p className="text-small text-text-muted">{t(g.approvals === 'ask' ? 'assistants.askHint' : 'assistants.autoHint')}</p>
            </div>,
            'grant-approvals',
          )}
          {row(
            t('assistants.spending'),
            <span className="flex flex-wrap items-center gap-x-3 gap-y-1">
              <span className={overCap ? 'text-danger' : undefined}>
                {g.spendingCap ? t('assistants.spentOf', { spent: money(g.spent), cap: money(g.spendingCap) }) : t('assistants.spentNoCap', { spent: money(g.spent) })}
              </span>
              {active ? (
                <Button size="sm" variant="ghost" onClick={onCap} data-testid={`grant-cap-${g.id}`}>
                  {!g.spendingCap ? t('assistants.setCap') : mine ? t('assistants.changeCap') : t('assistants.lowerCap')}
                </Button>
              ) : null}
            </span>,
            'grant-spending',
          )}
          {row(t('assistants.expires'), g.expiresAt ? format.dateTime(new Date(g.expiresAt)) : t('assistants.never'))}
          {row(
            t('assistants.sendLimit'),
            active && mine ? (
              <div className="w-44">
                <Select
                  value={g.sendLimit}
                  onValueChange={(v) => {
                    const sendLimit = SEND_LIMITS.find((s) => s === v);
                    if (sendLimit) void change({ tool: 'grants.update', input: { id: g.id, sendLimit }, refresh: READS, manage: false, done: () => t('assistants.saved') });
                  }}
                >
                  <SelectTrigger aria-label={t('assistants.sendLimit')}>
                    <SelectValue />
                  </SelectTrigger>
                  <SelectContent>
                    <SelectItem value="inherit">{t('assistants.sendLimit.inherit')}</SelectItem>
                    <SelectItem value="on">{t('assistants.sendLimit.on')}</SelectItem>
                    <SelectItem value="off">{t('assistants.sendLimit.off')}</SelectItem>
                  </SelectContent>
                </Select>
              </div>
            ) : (
              t(`assistants.sendLimit.${g.sendLimit}` as MessageKey)
            ),
          )}
        </dl>
      </SettingsCard>
    </li>
  );
}

export function ApprovalsSelect({ value, onChange, label, id, disabled = false }: { value: Approvals; onChange: (next: Approvals) => void; label?: string; id?: string; disabled?: boolean }) {
  const { t } = useApp();
  return (
    <Select value={value} disabled={disabled} onValueChange={(next) => onChange(next === 'ask' ? 'ask' : 'at-once')}>
      <SelectTrigger id={id} aria-label={label}>
        <SelectValue />
      </SelectTrigger>
      <SelectContent>
        <SelectItem value="at-once">{t('assistant.mode.auto')}</SelectItem>
        <SelectItem value="ask">{t('assistant.mode.ask')}</SelectItem>
      </SelectContent>
    </Select>
  );
}

function CapDialog({ grant, onClose }: { grant: Grant | null; onClose: () => void }) {
  const { t, format } = useApp();
  const api = useApi();
  const { session } = useSession();
  const clientName = useClientName();
  const [cap, setCap] = useState<number | null>(null);
  const [seen, setSeen] = useState<Grant | null>(null);
  if (grant !== seen) {
    setSeen(grant);
    setCap(grant?.spendingCap?.amountMicros ?? null);
  }
  const currency = grant?.spendingCap?.currency ?? grant?.spent.currency ?? 'USD';
  const clearable = grant !== null && grant.sponsorId === session?.userId && grant.spendingCap !== null;
  return (
    <FormDialog
      open={grant !== null}
      onClose={onClose}
      testId="grant-cap"
      title={t('assistants.capTitle', { name: grant ? clientName(grant.clientId) : '' })}
      description={grant ? t('assistants.capDescription', { spent: format.micros(grant.spent.amountMicros, grant.spent.currency) }) : ''}
      submit={t('assistants.save')}
      disabled={cap === null && !clearable}
      fields={['spendingCap']}
      onSubmit={async () => {
        if (!grant || (cap === null && !clearable)) return null;
        try {
          await api.change('grants.update', { id: grant.id, spendingCap: cap === null ? null : { amountMicros: cap, currency } });
          api.cache.invalidate(...READS);
          return null;
        } catch (caught) {
          return errorOf(caught);
        }
      }}
    >
      {(error: ToolCallError | null) => (
        <FieldRow label={t('assistants.cap')} htmlFor="grant-cap-amount" error={error?.fieldMessage('spendingCap') ?? null}>
          <MoneyInput id="grant-cap-amount" value={cap} onChange={setCap} currency={currency} />
          {clearable ? <p className="pt-1 text-small text-text-muted">{t('assistants.capHint')}</p> : null}
        </FieldRow>
      )}
    </FormDialog>
  );
}

interface SendLimits {
  account: 'on' | 'off';
  subAccount: 'on' | 'off' | null;
  grant: 'on' | 'off' | null;
  effective: 'on' | 'off';
  note: string;
}

export function SendLimitSection() {
  const { t } = useApp();
  const api = useApi();
  const { change } = useSettingsChange();
  const limits = useToolQuery('send-limits.get', {});
  const [error, setError] = useState<ToolCallError | null>(null);
  const here = (l: SendLimits) => (api.accountScope ? l.account : (l.subAccount ?? 'off'));
  return (
    <SettingsSection width="form" data-testid="settings-send-limit">
      <SectionHeader title={t('settings.section.send-limit')} description={t('sendLimit.description')} />
      <Loaded query={limits} rows={2}>
        {(l) => (
          <>
            <SettingsCard>
              <label className="flex items-center justify-between gap-4 px-6 py-5">
                <span className="text-body-medium text-text">{api.accountScope ? t('sendLimit.account') : t('sendLimit.subAccount')}</span>
                <Switch
                  checked={here(l) === 'on'}
                  data-testid="send-limit-switch"
                  aria-label={api.accountScope ? t('sendLimit.account') : t('sendLimit.subAccount')}
                  onCheckedChange={(on) => {
                    setError(null);
                    void change({
                      tool: 'send-limits.set',
                      input: { limit: on ? 'on' : 'off' },
                      refresh: READS,
                      done: () => (on ? t('sendLimit.turnedOn') : t('sendLimit.turnedOff')),
                      onError: (refused) => {
                        setError(refused);
                        return true;
                      },
                    });
                  }}
                />
              </label>
            </SettingsCard>
            {error ? <Notice tone="danger" title={t('account.refused')} description={error.message} /> : null}
            {!api.accountScope && l.account === 'on' ? <Notice tone="info" title={t('sendLimit.accountOn')} data-testid="send-limit-account-on" /> : null}
          </>
        )}
      </Loaded>
    </SettingsSection>
  );
}

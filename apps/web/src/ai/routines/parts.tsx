// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { Badge, Input, Mono, Select, SelectContent, SelectItem, SelectTrigger, SelectValue } from '@mados/ui';
import { useRef, useState } from 'react';
import { ZoneNote } from '../../shared/date-input.tsx';
import { dayEnd } from '../../i18n/format.ts';
import { useToolQuery } from '../../api/api-context.tsx';
import type { ToolInput, ToolOutput } from '../../api/tools.generated.ts';
import { TOOL_TITLES } from '../../api/tools.generated.ts';
import { useApp } from '../../app-context.tsx';
import type { MessageKey } from '../../i18n/translator.ts';
import { useMoney, type Money } from '../../money/common.tsx';
import { ApprovalsSelect, type Approvals } from '../../account/assistants-settings.tsx';
import { useSearchQuery } from '../../shared/list-search.ts';
import { MoneyInput } from '../../shared/money-input.tsx';
import { useWalletPassChoices } from '../../shared/wallet-passes.ts';
import { CheckList, Field } from '../common.tsx';
import type { GrantStatus, SendLimit } from '../types.ts';

export interface GrantDraft {
  tools: string[];
  cap: number | null;
  expiresOn: string;
  sendLimit: SendLimit;
  approvals: Approvals;
}

export function grantInput(draft: GrantDraft, currency: string, timeZone: string): ToolInput<'routines.create'>['grant'] {
  const expiresAt = dayEnd(draft.expiresOn, timeZone);
  return {
    tools: draft.tools,
    ...(draft.cap !== null ? { spendingCap: { amountMicros: draft.cap, currency } } : {}),
    ...(expiresAt ? { expiresAt } : {}),
    sendLimit: draft.sendLimit,
    approvals: draft.approvals,
  };
}

const NONE: ToolOutput<'routines.tools.search'>['tools'] = [];

export function ToolPicker({ value, onChange, error }: { value: readonly string[]; onChange: (next: string[]) => void; error: string | null }) {
  const { t } = useApp();
  const [q, setQ] = useState('');
  const { query, update } = useSearchQuery();
  const words = query.trim();
  const answer = useToolQuery('routines.tools.search', words ? { query: words } : null);
  const last = useRef(NONE);
  if (answer.data) last.current = answer.data.tools;
  const usable = useWalletPassChoices(words ? last.current : NONE);
  const found = usable.filter((x) => !value.includes(x.name));
  const picked = value.map((name) => ({ id: name, label: TOOL_TITLES[name] ?? name, hint: <Mono className="text-mono-small">{name}</Mono> }));
  return (
    <Field label={t('ai.grant.tools')} error={error}>
      <CheckList idPrefix="grant-tool" value={value} onChange={onChange} options={picked} empty={t('ai.grant.noTools')} />
      <Input
        aria-label={t('ai.grant.findTools')}
        placeholder={t('ai.grant.findTools')}
        value={q}
        maxLength={200}
        onChange={(e) => {
          setQ(e.target.value);
          update(e.target.value);
        }}
        data-testid="grant-tool-search"
      />
      {found.length ? (
        <CheckList idPrefix="grant-found" value={[]} onChange={(next) => onChange([...value, ...next])} options={found.map((x) => ({ id: x.name, label: x.title, hint: <Mono className="text-mono-small">{x.name}</Mono> }))} />
      ) : words && usable.length === 0 && (answer.data || answer.error) ? (
        <p className="text-body text-text-muted">{answer.error ? answer.error.message : t('ai.list.noMatch')}</p>
      ) : null}
    </Field>
  );
}

const GRANT_TONE: Record<GrantStatus, 'success' | 'warning' | 'danger'> = { active: 'success', expired: 'warning', revoked: 'danger', ended: 'danger' };

export function GrantStatusBadge({ status }: { status: GrantStatus }) {
  const { t } = useApp();
  return <Badge tone={GRANT_TONE[status]}>{t(`ai.grant.status.${status}` as MessageKey)}</Badge>;
}

export function GrantFields({ draft, onChange, currency, problem }: { draft: GrantDraft; onChange: (next: GrantDraft) => void; currency: string; problem: (path: string) => string | null }) {
  const { t, prefs } = useApp();
  return (
    <div className="grid gap-3 sm:grid-cols-3">
      <Field label={t('ai.grant.cap')} htmlFor="grant-cap" hint={t('ai.grant.capHint')} error={problem('grant.spendingCap')}>
        <MoneyInput id="grant-cap" value={draft.cap} currency={currency} onChange={(cap) => onChange({ ...draft, cap })} />
      </Field>
      <Field label={t('ai.grant.expires')} htmlFor="grant-expires" hint={t('ai.grant.expiresHint')} error={problem('grant.expiresAt')}>
        <Input id="grant-expires" type="date" className="font-mono text-mono" value={draft.expiresOn} onChange={(e) => onChange({ ...draft, expiresOn: e.target.value })} />
        <ZoneNote zone={prefs.timeZone} at={dayEnd(draft.expiresOn, prefs.timeZone)} />
      </Field>
      <Field label={t('ai.grant.sendLimit')} htmlFor="grant-send-limit" hint={draft.sendLimit === 'inherit' ? null : t(`ai.grant.sendLimit.${draft.sendLimit}.hint` as MessageKey)}>
        <Select value={draft.sendLimit} onValueChange={(sendLimit) => onChange({ ...draft, sendLimit: sendLimit as SendLimit })}>
          <SelectTrigger id="grant-send-limit">
            <SelectValue />
          </SelectTrigger>
          <SelectContent>
            {(['inherit', 'on', 'off'] as const).map((s) => (
              <SelectItem key={s} value={s}>
                {t(`ai.grant.sendLimit.${s}` as MessageKey)}
              </SelectItem>
            ))}
          </SelectContent>
        </Select>
      </Field>
      <Field label={t('assistants.approvals')} htmlFor="grant-approvals" hint={t(draft.approvals === 'ask' ? 'assistants.askHint' : 'assistants.autoHint')}>
        <ApprovalsSelect id="grant-approvals" value={draft.approvals} onChange={(approvals) => onChange({ ...draft, approvals })} />
      </Field>
    </div>
  );
}

export function SpentLine({ spent, cap }: { spent: Money; cap: Money | null }) {
  const { t } = useApp();
  const money = useMoney();
  return <Mono className="text-mono-money">{cap ? t('ai.spentOfCap', { spent: money(spent), cap: money(cap) }) : t('ai.spentNoCap', { spent: money(spent) })}</Mono>;
}

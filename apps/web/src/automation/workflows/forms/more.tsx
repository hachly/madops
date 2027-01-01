// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { accountLabel } from '../../../messaging/phone/types.ts';
import { CurrencyPicker } from '../../../account/currency-picker.tsx';
import { roundMinor } from '@mados/shared/money';
import { Button, Checkbox, Icon, Input } from '@mados/ui';
import { Plus, Trash2 } from 'lucide-react';
import { useId } from 'react';
import { useToolQuery } from '../../../api/api-context.tsx';
import { useOwnCurrency } from '../../../api/boot.ts';
import { useApp } from '../../../app-context.tsx';
import { isCurrencyCode } from '../../../i18n/format.ts';
import type { MessageKey } from '../../../i18n/translator.ts';
import { fitsDocument, usePricedProduct } from '../../../money/payments/lines-editor.tsx';
import { MoneyInput } from '../../../shared/money-input.tsx';
import { AGENTS, ListedPicker, PRODUCTS } from '../../../shared/listed-picker.tsx';
import { useWholeList } from '../../../shared/pages.tsx';
import { PeoplePicker, PersonPicker } from '../../../shared/people.tsx';
import { stepChoiceWords } from '../graph.ts';
import { newKey } from '../steps.ts';
import type { Branch } from '../types.ts';
import { earlierSteps } from './conditions.tsx';
import { Choice, Field, ids, Named, num, NumberField, obj, str, SwitchRow, TextField, useStartCurrency, type FormProps } from './fields.tsx';
import { WhatsAppTemplate } from './send.tsx';
import { useKindItems } from './target.tsx';

function useAccounts(channel: string | null, ability?: string) {
  const list = useToolQuery('channel-accounts.list', channel ? { channel } : {}).data?.channelAccounts;
  return list?.filter((a) => !ability || a.abilities.includes(ability)).map((a) => ({ id: a.id, name: accountLabel(a) }));
}

const CHANNELS = ['sms', 'email', 'whatsapp', 'facebook', 'instagram', 'telegram', 'tiktok', 'live-chat'] as const;
const channelWords = (t: (key: MessageKey) => string) => (c: string) => t(`conversations.channel.${c}` as MessageKey);

function PathNames({ branches, set, readOnly, fixedIds = [] }: { branches: Branch[]; set: FormProps['set']; readOnly: boolean; fixedIds?: readonly string[] }) {
  const { t } = useApp();
  if (branches.length === 0) return null;
  return (
    <fieldset className="flex flex-col gap-2">
      <legend className="text-small-medium text-text">{t('automation.panel.more.paths')}</legend>
      {branches.map((b) => (
        <Input
          key={b.id}
          aria-label={t('automation.panel.branchName')}
          value={b.name ?? ''}
          placeholder={fixedIds.includes(b.id) ? t(`automation.panel.more.path.${b.id}` as MessageKey) || b.id : b.id}
          readOnly={readOnly}
          onChange={(e) => set({ branches: branches.map((x) => (x.id === b.id ? { ...x, name: e.target.value } : x)) })}
        />
      ))}
    </fieldset>
  );
}

export function ApprovalForm({ step, set, readOnly }: FormProps) {
  const { t } = useApp();
  return (
    <>
      <Field label={t('automation.panel.more.approvers')}>{(id) => <PeoplePicker id={id} label={t('automation.panel.more.approvers')} value={ids(step['approverIds'])} disabled={readOnly} onChange={(approverIds) => set({ approverIds }, false)} />}</Field>
      <TextField label={t('automation.panel.more.approvalSubject')} value={str(step['subject'])} readOnly={readOnly} onChange={(subject, soon) => set({ subject }, soon)} />
      <NumberField label={t('automation.panel.more.waitHours')} min={1} value={num(step['waitHours'])} readOnly={readOnly} onChange={(waitHours) => set({ waitHours })} />
      <Choice label={t('automation.panel.more.about')} value={str(step['about']) === 'post' ? 'post' : 'run'} options={['run', 'post'] as const} disabled={readOnly} words={(a) => t(`automation.panel.more.about.${a}` as MessageKey)} onChange={(a) => set({ about: a === 'run' ? undefined : a }, false)} />
    </>
  );
}

export function ReviewRequestForm({ step, set, readOnly }: FormProps) {
  const { t } = useApp();
  const sites = useToolQuery('review-sources.list', {}).data?.sources;
  const collectors = useToolQuery('testimonials.collectors.list', {}).data?.collectors;
  const channels = Array.isArray(step['channels']) ? ids(step['channels']) : step['channel'] ? [str(step['channel'])] : [];
  const siteId = str(step['sourceId']);
  const collectorId = str(step['collectorId']);
  const target = collectorId || (siteId ? `site:${siteId}` : '');
  const items = sites && collectors && [
    ...sites.filter((site) => site.status === 'connected').map((site) => ({ id: `site:${site.id}`, name: `${site.siteLabel} · ${site.name}` })),
    ...collectors.filter((collector) => collector.status === 'published').map((collector) => ({ id: collector.id, name: collector.name })),
  ];
  return (
    <>
      <fieldset className="flex flex-col gap-2">
        <legend className="text-small-medium text-text">{t('reputation.ask.channels')}</legend>
        <div className="flex flex-wrap gap-4">
          {(['sms', 'email', 'whatsapp'] as const).map((channel) => (
            <label key={channel} className="flex items-center gap-1 text-body text-text">
              <Checkbox checked={channels.includes(channel)} disabled={readOnly || (channels.length === 1 && channels[0] === channel)} onCheckedChange={(on) => {
                const next = on === true ? [...channels.filter((c) => c !== channel), channel] : channels.filter((c) => c !== channel);
                set({ channels: next, channel: undefined, channelAccountId: undefined }, false);
              }} />
              {t(`reputation.channel.${channel}` as MessageKey)}
            </label>
          ))}
        </div>
      </fieldset>
      <Named label={t('reputation.ask.link')} value={target} items={items} none={t('reputation.ask.reviewLink')} readOnly={readOnly} onChange={(link) => {
        const site = link?.startsWith('site:') === true;
        set({ sourceId: site ? link?.slice(5) : undefined, collectorId: site ? undefined : link }, false);
      }} />
    </>
  );
}

interface Item {
  productId?: string | undefined;
  name: string;
  unitPrice: { amountMicros: number; currency: string };
  quantity: number;
}

export function InvoiceForm({ step, set, readOnly }: FormProps) {
  const { t } = useApp();
  const start = useStartCurrency();
  const items = (Array.isArray(step['items']) ? step['items'] : []) as Item[];
  const currency = items[0]?.unitPrice.currency ?? start ?? '';
  const channels = ids(step['channels']);
  const priced = usePricedProduct();
  const sold = (product: Parameters<typeof priced>[0]) => (product.giftCard ? [] : priced(product, (price) => price.active && fitsDocument(price, currency)));
  const writeItems = (next: Item[], soon = false) => set({ items: next }, soon);
  const at = (i: number, change: Partial<Item>, soon = false) => writeItems(items.map((x, n) => (n === i ? { ...x, ...change } : x)), soon);
  return (
    <>
      <Choice label={t('automation.panel.more.document')} value={(['invoice', 'estimate', 'recurring-invoice'] as const).find((d) => d === step['document']) ?? 'invoice'} options={step['document'] === 'recurring-invoice' ? (['invoice', 'estimate', 'recurring-invoice'] as const) : (['invoice', 'estimate'] as const)} disabled={readOnly} words={(d) => t(`automation.panel.more.document.${d}` as MessageKey)} onChange={(document) => set({ document }, false)} />
      <fieldset className="flex flex-col gap-2" data-testid="invoice-items">
        <legend className="text-small-medium text-text">{t('automation.panel.more.items')}</legend>
        {items.map((item, i) => (
          <div key={i} className="flex flex-col gap-2 rounded-md border border-border bg-surface-subtle p-2">
            <div className="flex items-center gap-2">
              <ListedPicker
                of={PRODUCTS}
                label={t('automation.panel.more.product')}
                value={item.productId ?? null}
                none={t('automation.panel.more.customItem')}
                ways={sold}
                disabled={readOnly}
                onChange={(productId, product, way) => {
                  const picked = product && sold(product).find((x) => x.value === way);
                  at(i, { productId: productId ?? undefined, ...(picked ? { name: picked.name, unitPrice: picked.amount } : {}) });
                }}
              />
              {!readOnly ? (
                <Button size="icon-sm" variant="ghost" aria-label={t('automation.panel.more.removeItem')} onClick={() => writeItems(items.filter((_, n) => n !== i))}>
                  <Icon icon={Trash2} size="sm" />
                </Button>
              ) : null}
            </div>
            <Input aria-label={t('automation.panel.more.itemName')} placeholder={t('automation.panel.more.itemName')} value={item.name} readOnly={readOnly} onChange={(e) => at(i, { name: e.target.value }, true)} />
            <div className="grid grid-cols-2 gap-2">
              <MoneyInput label={t('automation.panel.more.unitPrice')} currency={item.unitPrice.currency} value={item.unitPrice.amountMicros} disabled={readOnly} onChange={(micros) => at(i, { unitPrice: { ...item.unitPrice, amountMicros: micros ?? 0 } })} />
              <Input type="number" min={1} aria-label={t('automation.panel.more.quantity')} value={item.quantity} readOnly={readOnly} onChange={(e) => at(i, { quantity: Math.max(1, Math.trunc(Number(e.target.value)) || 1) })} />
            </div>
          </div>
        ))}
        {!readOnly ? (
          <Button size="sm" variant="ghost" className="self-start" disabled={currency === ''} onClick={() => writeItems([...items, { name: '', unitPrice: { amountMicros: 0, currency }, quantity: 1 }])} data-testid="invoice-add-item">
            <Icon icon={Plus} size="sm" />
            {t('automation.panel.more.addItem')}
          </Button>
        ) : null}
      </fieldset>
      {items.length > 0 ? (
        <Field label={t('profile.currency')}>
          {(id) => <CurrencyPicker id={id} value={isCurrencyCode(currency) ? currency : ''} disabled={readOnly} onChange={(picked) => writeItems(items.map((x) => ({ ...x, unitPrice: { amountMicros: roundMinor(x.unitPrice.amountMicros, picked), currency: picked } })))} testId="invoice-currency" />}
        </Field>
      ) : null}
      <NumberField label={t('automation.panel.more.dueInDays')} min={0} value={num(step['dueInDays'])} readOnly={readOnly} onChange={(dueInDays) => set({ dueInDays })} />
      <fieldset className="flex flex-col gap-2">
        <legend className="text-small-medium text-text">{t('automation.panel.more.sendBy')}</legend>
        <div className="flex gap-4">
          {(['email', 'sms'] as const).map((c) => (
            <label key={c} className="flex items-center gap-1 text-body text-text">
              <Checkbox checked={channels.includes(c)} disabled={readOnly} onCheckedChange={(on) => set({ channels: on === true ? [...channels.filter((x) => x !== c), c] : channels.filter((x) => x !== c) }, false)} />
              {t(`conversations.channel.${c}` as MessageKey)}
            </label>
          ))}
        </div>
      </fieldset>
    </>
  );
}

export function InteractiveForm({ step, set, readOnly, onRemoveBranch }: FormProps) {
  const { t } = useApp();
  const channel = str(step['channel']) || 'facebook';
  const minutes = num(step['waitMinutes']) ?? 1440;
  const accounts = useAccounts(channel);
  const choices = Array.isArray(step['choices']) ? (step['choices'] as unknown[]).map(str) : [''];
  const branches = step.branches ?? [];
  const rows = choices.map((text, i) => ({ text, path: branches.find((b) => b.id === `choice-${i + 1}`) }));
  const written = (next: typeof rows) => ({
    choices: next.map((r) => r.text),
    branches: [...next.map((r, i): Branch => ({ next: null, ...r.path, id: `choice-${i + 1}` })), branches.find((b) => b.id === 'no-answer') ?? { id: 'no-answer', next: null }],
  });
  return (
    <>
      <Choice label={t('automation.panel.send.channel')} value={(CHANNELS as readonly string[]).includes(channel) ? channel : 'facebook'} options={CHANNELS} disabled={readOnly} words={channelWords(t)} onChange={(c) => set({ channel: c, channelAccountId: undefined, fallbackTemplateId: undefined, variables: undefined }, false)} />
      <Named label={t('automation.panel.send.from')} value={str(step['channelAccountId'])} items={accounts} none={t('automation.panel.send.defaultAccount')} readOnly={readOnly} onChange={(channelAccountId) => set({ channelAccountId }, false)} />
      <TextField label={t('automation.panel.message')} value={str(step['body'])} multiline readOnly={readOnly} onChange={(body, soon) => set({ body }, soon)} />
      <fieldset className="flex flex-col gap-2" data-testid="interactive-choices">
        <legend className="text-small-medium text-text">{t('automation.panel.ai.choices')}</legend>
        {choices.map((c, i) => (
          <div key={i} className="flex items-center gap-2">
            <Input aria-label={t('automation.panel.ai.choice')} value={c} readOnly={readOnly} onChange={(e) => set(written(rows.map((r, n) => (n === i ? { ...r, text: e.target.value } : r))), true)} />
            {!readOnly && choices.length > 1 ? (
              <Button size="icon-sm" variant="ghost" aria-label={t('automation.panel.ai.removeChoice')} onClick={() => onRemoveBranch(`choice-${i + 1}`, written(rows.filter((_, n) => n !== i)))}>
                <Icon icon={Trash2} size="sm" />
              </Button>
            ) : null}
          </div>
        ))}
        {!readOnly ? (
          <Button size="sm" variant="ghost" className="self-start" onClick={() => set(written([...rows, { text: '', path: undefined }]), false)}>
            <Icon icon={Plus} size="sm" />
            {t('automation.panel.ai.addChoice')}
          </Button>
        ) : null}
      </fieldset>
      {channel === 'whatsapp' ? <WhatsAppTemplate after step={step} set={set} readOnly={readOnly} answers={choices} /> : null}
      {minutes % 60 === 0 ? (
        <NumberField label={t('automation.panel.more.waitHours')} min={1} value={minutes / 60} readOnly={readOnly} onChange={(hours) => set({ waitMinutes: Math.max(1, hours ?? 1) * 60 })} />
      ) : (
        <NumberField label={t('automation.panel.more.waitMinutes')} min={1} value={minutes} readOnly={readOnly} onChange={(waitMinutes) => set({ waitMinutes })} />
      )}
    </>
  );
}

export function CallForm({ step, set, readOnly }: FormProps) {
  const { t } = useApp();
  const numbers = useAccounts(null, 'voice');
  const ring = step['ringFirst'];
  const userId = str(obj(ring)['userId']);
  return (
    <>
      <Named label={t('automation.panel.more.fromNumber')} value={str(step['channelAccountId'])} items={numbers} readOnly={readOnly} onChange={(channelAccountId) => set({ channelAccountId: channelAccountId ?? '' }, false)} />
      <Field label={t('automation.panel.more.ringFirst')}>
        {(id) => <PersonPicker id={id} label={t('automation.panel.more.ringFirst')} value={userId || null} placeholder={t('automation.panel.manualOwner')} clearable disabled={readOnly} onChange={(u) => set({ ringFirst: u ? { userId: u } : 'owner' }, false)} />}
      </Field>
      <SwitchRow label={t('automation.panel.more.detectVoicemail')} checked={step['detectVoicemail'] !== false} disabled={readOnly} onChange={(on) => set({ detectVoicemail: on }, false)} />
      <PathNames branches={step.branches ?? []} set={set} readOnly={readOnly} />
    </>
  );
}

export function VoicemailDropForm({ step, set, readOnly }: FormProps) {
  const { t } = useApp();
  const numbers = useAccounts(null, 'voice');
  const recordings = useWholeList('voicemail-drops.recordings.list', 'recordings', {});
  return (
    <>
      <Named label={t('automation.panel.more.fromNumber')} value={str(step['channelAccountId'])} items={numbers} readOnly={readOnly} onChange={(channelAccountId) => set({ channelAccountId: channelAccountId ?? '' }, false)} />
      <Named label={t('automation.panel.more.recording')} value={str(step['recordingId'])} items={recordings.complete ? recordings.rows : undefined} readOnly={readOnly} onChange={(recordingId) => set({ recordingId: recordingId ?? '' }, false)} />
      <p className="text-caption text-text-muted">{t('automation.panel.more.dropRings')}</p>
    </>
  );
}

export function FindCreateForm({ step, set, readOnly }: FormProps) {
  const { t } = useApp();
  const by = obj(step['by']);
  const kinds = useKindItems(str(step['recordKind']));
  const labels = useToolQuery('records.link-labels.list', {}).data?.labels;
  return (
    <>
      <Named label={t('automation.panel.more.recordKind')} value={str(step['recordKind']) || 'contact'} items={kinds} readOnly={readOnly} onChange={(recordKind) => set({ recordKind: recordKind ?? 'contact' }, false)} />
      <TextField label={t('automation.panel.more.findBy')} value={str(by['field'])} merge={false} readOnly={readOnly} onChange={(field, soon) => set({ by: { ...by, field } }, soon)} />
      <TextField label={t('automation.panel.more.findValue')} value={str(by['value'])} readOnly={readOnly} onChange={(value, soon) => set({ by: { ...by, value } }, soon)} />
      <Named label={t('automation.panel.more.linkAs')} value={str(obj(step['link'])['labelId'])} items={labels} none={t('automation.panel.more.noLink')} readOnly={readOnly} onChange={(labelId) => set({ link: labelId ? { labelId } : undefined }, false)} />
    </>
  );
}

const AB_GOALS = ['reply', 'click', 'booking'] as const;

export function AbTestForm({ step, set, readOnly, onRemoveBranch }: FormProps) {
  const { t } = useApp();
  const goal = obj(step['goal']);
  const branches = step.branches ?? [];
  const total = branches.reduce((n, b) => n + (num(b.percent) ?? 0), 0);
  return (
    <>
      <Choice label={t('automation.panel.more.abGoal')} value={(AB_GOALS as readonly string[]).includes(str(goal['event'])) ? str(goal['event']) : 'reply'} options={AB_GOALS} disabled={readOnly} words={(g) => t(`automation.panel.more.abGoal.${g}` as MessageKey)} onChange={(event) => set({ goal: { ...goal, event } }, false)} />
      <NumberField label={t('automation.panel.more.withinDays')} min={1} value={num(goal['withinDays'])} readOnly={readOnly} onChange={(withinDays) => set({ goal: { ...goal, withinDays: Math.max(1, withinDays ?? 1) } })} />
      <fieldset className="flex flex-col gap-2" data-testid="ab-versions">
        <legend className="text-small-medium text-text">{t('automation.panel.more.versions')}</legend>
        {branches.map((b) => (
          <div key={b.id} className="flex items-center gap-2">
            <Input aria-label={t('automation.panel.branchName')} value={b.name ?? ''} placeholder={b.id.toUpperCase()} readOnly={readOnly} onChange={(e) => set({ branches: branches.map((x) => (x.id === b.id ? { ...x, name: e.target.value } : x)) })} />
            <Input type="number" min={0} max={100} className="w-20" aria-label={t('automation.panel.percent')} value={num(b.percent) ?? 0} readOnly={readOnly} onChange={(e) => set({ branches: branches.map((x) => (x.id === b.id ? { ...x, percent: Math.min(100, Math.max(0, Math.trunc(Number(e.target.value)) || 0)) } : x)) })} />
            {!readOnly && branches.length > 2 ? (
              <Button size="icon-sm" variant="ghost" aria-label={t('automation.panel.removeBranch')} onClick={() => onRemoveBranch(b.id)}>
                <Icon icon={Trash2} size="sm" />
              </Button>
            ) : null}
          </div>
        ))}
        {total !== 100 ? <p className="text-caption text-danger">{t('automation.panel.more.percentTotal', { total })}</p> : null}
        {!readOnly ? (
          <Button size="sm" variant="ghost" className="self-start" onClick={() => set({ branches: [...branches, { id: newKey('version', new Set(branches.map((b) => b.id))), name: '', percent: 0, next: null }] }, false)}>
            <Icon icon={Plus} size="sm" />
            {t('automation.panel.more.addVersion')}
          </Button>
        ) : null}
      </fieldset>
      <SwitchRow label={t('automation.panel.more.autoEnd')} checked={step['autoEnd'] === true} disabled={readOnly} onChange={(on) => set({ autoEnd: on }, false)} />
    </>
  );
}

export function LoopForm({ step, definition, set, readOnly }: FormProps) {
  const { t } = useApp();
  const over = step['over'] !== undefined;
  const others = definition.steps.filter((s) => s.id !== step.id);
  return (
    <>
      <Choice label={t('automation.panel.more.loopBy')} value={over ? 'over' : 'times'} options={['times', 'over'] as const} disabled={readOnly} words={(v) => t(`automation.panel.more.loopBy.${v}` as MessageKey)} onChange={(v) => set(v === 'over' ? { over: '', times: undefined } : { over: undefined, times: 3 }, false)} />
      {over ? (
        <>
          <TextField label={t('automation.panel.more.loopOver')} value={str(step['over'])} readOnly={readOnly} onChange={(v, soon) => set({ over: v }, soon)} />
          <Field label={t('automation.output.item')}>{(id) => <Input id={id} readOnly value={`{{steps.${step.id}.item}}`} className="font-mono text-mono-small" data-testid="loop-item" />}</Field>
        </>
      ) : (
        <NumberField label={t('automation.panel.more.loopTimes')} min={1} value={num(step['times'])} readOnly={readOnly} onChange={(times) => set({ times: times === undefined ? undefined : Math.max(1, times) })} />
      )}
      <Named label={t('automation.panel.more.loopBody')} value={str(step['body'])} items={others.map((s) => ({ id: s.id, name: stepChoiceWords(definition, others, s.id, t) }))} readOnly={readOnly} onChange={(body) => set({ body: body ?? '' }, false)} />
    </>
  );
}

export function ChannelWindowForm({ step, set, readOnly }: FormProps) {
  const { t } = useApp();
  const channel = str(step['channel']) || 'whatsapp';
  const accounts = useAccounts(channel);
  return (
    <>
      <Choice label={t('automation.panel.send.channel')} value={(CHANNELS as readonly string[]).includes(channel) ? channel : 'whatsapp'} options={CHANNELS} disabled={readOnly} words={channelWords(t)} onChange={(c) => set({ channel: c, channelAccountId: undefined }, false)} />
      <Named label={t('automation.panel.send.from')} value={str(step['channelAccountId'])} items={accounts} none={t('automation.panel.send.defaultAccount')} readOnly={readOnly} onChange={(channelAccountId) => set({ channelAccountId }, false)} />
    </>
  );
}

export function CommentReplyForm({ step, set, readOnly }: FormProps) {
  const { t } = useApp();
  return (
    <>
      <TextField label={t('automation.panel.more.publicReply')} value={str(step['publicReply'])} multiline readOnly={readOnly} onChange={(v, soon) => set({ publicReply: v === '' ? undefined : v }, soon)} />
      <TextField label={t('automation.panel.more.privateMessage')} value={str(step['privateMessage'])} multiline readOnly={readOnly} onChange={(v, soon) => set({ privateMessage: v === '' ? undefined : v }, soon)} />
    </>
  );
}

export function AiCallForm({ step, set, readOnly }: FormProps) {
  const { t } = useApp();
  const numbers = useAccounts(null, 'voice');
  return (
    <>
      <Field label={t('automation.panel.ai.agent')}>
        {(id) => <ListedPicker of={AGENTS} id={id} label={t('automation.panel.ai.agent')} value={str(step['agentId']) || null} disabled={readOnly} onChange={(agentId) => set({ agentId: agentId ?? '' }, false)} />}
      </Field>
      <Named label={t('automation.panel.more.fromNumber')} value={str(step['channelAccountId'])} items={numbers} none={t('automation.panel.more.agentsNumber')} readOnly={readOnly} onChange={(channelAccountId) => set({ channelAccountId }, false)} />
    </>
  );
}

export function PhoneMenuForm({ step, set, readOnly }: FormProps) {
  const { t } = useApp();
  const to = obj(step['transferTo']);
  return <TextField label={t('automation.panel.more.menuOption')} value={str(to['option'])} merge={false} readOnly={readOnly} onChange={(option, soon) => set({ transferTo: { option } }, soon)} />;
}

export function ChargeForm({ step, definition, set, readOnly }: FormProps) {
  const { t } = useApp();
  const eachDate = earlierSteps(definition, step.id).some((s) => s.kind === 'wait' && obj(s['until'])['appointment'] !== undefined);
  const start = useStartCurrency();
  const currencyId = useId();
  const amount = obj(step['amount']);
  const byField = typeof amount['field'] === 'string';
  const currency = str(amount['currency']) || start || '';
  const locked = readOnly || start === undefined;
  return (
    <>
      <Choice label={t('automation.panel.more.chargeBy')} value={byField ? 'field' : 'fixed'} options={['fixed', 'field'] as const} disabled={locked} words={(v) => t(`automation.panel.more.chargeBy.${v}` as MessageKey)} onChange={(v) => set({ amount: v === 'field' ? { field: '', currency: start } : { amountMicros: 0, currency: start } }, false)} />
      {byField ? (
        <TextField label={t('automation.panel.more.chargeField')} value={str(amount['field'])} merge={false} readOnly={locked} onChange={(field, soon) => set({ amount: { field, currency: start } }, soon)} />
      ) : (
        <div className="grid grid-cols-2 gap-2">
          <MoneyInput label={t('automation.panel.more.amount')} currency={currency} value={num(amount['amountMicros']) ?? null} disabled={locked} onChange={(micros) => set({ amount: { amountMicros: micros ?? 0, currency } })} />
          <CurrencyPicker id={currencyId} value={isCurrencyCode(currency) ? currency : ''} disabled={locked} onChange={(picked) => set({ amount: { amountMicros: roundMinor(num(amount['amountMicros']) ?? 0, picked), currency: picked } }, false)} testId="charge-currency" />
        </div>
      )}
      {eachDate ? <p className="text-caption text-text-muted">{t('automation.panel.more.chargeEachDate')}</p> : null}
      <TextField label={t('automation.panel.description')} value={str(step['description'])} readOnly={readOnly} onChange={(description, soon) => set({ description: description === '' ? undefined : description }, soon)} />
    </>
  );
}

export function OfferForm({ step, set, readOnly }: FormProps) {
  const { t } = useApp();
  const offers = useToolQuery('memberships.offers.list', {}).data?.offers;
  return (
    <>
      <Choice label={t('automation.panel.assign.action')} value={step['action'] === 'revoke' ? 'revoke' : 'grant'} options={['grant', 'revoke'] as const} disabled={readOnly} words={(a) => t(`automation.panel.more.offer.${a}` as MessageKey)} onChange={(action) => set({ action }, false)} />
      <Named label={t('automation.trigger.option.offerId')} value={str(step['offerId'])} items={offers} readOnly={readOnly} onChange={(offerId) => set({ offerId: offerId ?? '' }, false)} />
    </>
  );
}

export function BadgeForm({ step, set, readOnly }: FormProps) {
  const { t } = useApp();
  const badges = useToolQuery('memberships.badges.list', {}).data?.badges;
  return (
    <>
      <Choice label={t('automation.panel.assign.action')} value={step['action'] === 'revoke' ? 'revoke' : 'award'} options={['award', 'revoke'] as const} disabled={readOnly} words={(a) => t(`automation.panel.more.badge.${a}` as MessageKey)} onChange={(action) => set({ action }, false)} />
      <Named label={t('automation.panel.more.badge')} value={str(step['badgeId'])} items={badges} readOnly={readOnly} onChange={(badgeId) => set({ badgeId: badgeId ?? '' }, false)} />
    </>
  );
}

export function ChannelAccessForm({ step, set, readOnly }: FormProps) {
  const { t } = useApp();
  const groups = useToolQuery('memberships.communities.list', {}).data?.communities;
  const channels = groups?.flatMap((g) => g.channels.filter((c) => c.kind === 'private').map((c) => ({ id: c.id, name: `${g.name}: ${c.name}` })));
  const action = step['action'] === 'revoke' ? 'revoke' : 'grant';
  return (
    <>
      <Choice label={t('automation.panel.assign.action')} value={action} options={['grant', 'revoke'] as const} disabled={readOnly} words={(a) => t(`automation.panel.more.channel.${a}` as MessageKey)} onChange={(action) => set({ action }, false)} />
      <Named label={t('automation.trigger.option.channelId')} value={str(step['channelId'])} items={channels} readOnly={readOnly} onChange={(channelId) => set({ channelId: channelId ?? '' }, false)} />
    </>
  );
}

const AFFILIATE = ['add', 'update', 'remove', 'refer', 'record-sale'] as const;

export function AffiliateForm({ step, set, readOnly }: FormProps) {
  const { t } = useApp();
  const own = useOwnCurrency();
  const programs = useToolQuery('affiliate-programs.list', {}).data?.programs;
  const action = (AFFILIATE as readonly string[]).includes(str(step['action'])) ? (str(step['action']) as (typeof AFFILIATE)[number]) : 'add';
  const amount = obj(step['amount']);
  const currency = str(amount['currency']) || own || '';
  return (
    <>
      <Choice label={t('automation.panel.assign.action')} value={action} options={AFFILIATE} disabled={readOnly} words={(a) => t(`automation.panel.more.affiliate.${a}` as MessageKey)} onChange={(a) => set({ action: a, ...(a === 'record-sale' ? {} : { amount: undefined }), ...(a === 'refer' ? {} : { affiliateId: undefined }), ...(a === 'update' ? {} : { status: undefined, coupon: undefined, payoutEmail: undefined }) }, false)} />
      <Named label={t('automation.panel.more.campaign')} value={str(step['campaignId'])} items={programs} readOnly={readOnly} onChange={(campaignId) => set({ campaignId: campaignId ?? '', affiliateId: undefined }, false)} />
      {action === 'record-sale' ? <MoneyInput label={t('automation.panel.more.amount')} currency={currency} value={num(amount['amountMicros']) ?? null} disabled={readOnly || !currency} onChange={(micros) => set({ amount: micros === null ? undefined : { amountMicros: micros, currency } })} /> : null}
      {action === 'refer' ? <Referrer step={step} set={set} readOnly={readOnly} /> : null}
      {action === 'update' ? <AffiliateChanges step={step} set={set} readOnly={readOnly} /> : null}
    </>
  );
}

function Referrer({ step, set, readOnly }: Pick<FormProps, 'step' | 'set' | 'readOnly'>) {
  const { t } = useApp();
  const campaignId = str(step['campaignId']);
  const affiliates = useToolQuery('affiliates.list', campaignId ? { programId: campaignId, status: 'active' } : null).data?.affiliates;
  const value = str(step['affiliateId']);
  if (value.includes('{{')) return <TextField label={t('automation.panel.more.affiliateId')} value={value} readOnly={readOnly} onChange={(affiliateId, soon) => set({ affiliateId }, soon)} />;
  return (
    <Named
      label={t('automation.panel.more.affiliateId')}
      value={value}
      items={affiliates?.map((a) => ({ id: a.id, name: a.firstName ?? a.coupon ?? a.referralUrl }))}
      readOnly={readOnly}
      onChange={(affiliateId) => set({ affiliateId }, false)}
    />
  );
}

const AFFILIATE_STATES = ['keep', 'paused', 'active'] as const;

function AffiliateChanges({ step, set, readOnly }: Pick<FormProps, 'step' | 'set' | 'readOnly'>) {
  const { t } = useApp();
  const status: (typeof AFFILIATE_STATES)[number] = step['status'] === 'paused' ? 'paused' : step['status'] === 'active' ? 'active' : 'keep';
  const text = (key: string) => (value: string, soon: boolean) => set({ [key]: value === '' ? undefined : value }, soon);
  return (
    <>
      <Choice label={t('automation.panel.more.affiliateStatus')} value={status} options={AFFILIATE_STATES} disabled={readOnly} words={(v) => t(`automation.panel.more.affiliateStatus.${v}` as MessageKey)} onChange={(v) => set({ status: v === 'keep' ? undefined : v }, false)} />
      <TextField label={t('automation.panel.more.coupon')} value={str(step['coupon'])} readOnly={readOnly} onChange={text('coupon')} />
      <TextField label={t('automation.panel.more.payoutEmail')} value={str(step['payoutEmail'])} readOnly={readOnly} onChange={text('payoutEmail')} />
      {status === 'keep' && !str(step['coupon']) && !str(step['payoutEmail']) ? <p className="text-caption text-danger">{t('automation.panel.more.affiliateNothing')}</p> : null}
    </>
  );
}

export function AppActionForm({ step, set, readOnly }: FormProps) {
  const { t } = useApp();
  const apps = useToolQuery('apps.list', {}).data?.apps;
  return (
    <>
      <Named label={t('automation.trigger.option.appId')} value={str(step['appId'])} items={apps} readOnly={readOnly} onChange={(appId) => set({ appId: appId ?? '' }, false)} />
      <TextField label={t('automation.panel.more.appAction')} value={str(step['action'])} merge={false} readOnly={readOnly} onChange={(action, soon) => set({ action }, soon)} />
    </>
  );
}

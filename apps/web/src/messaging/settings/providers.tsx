// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { Badge, Button, Checkbox, Dialog, DialogContent, EmptyState, FieldRow, Icon, Input, Mono, Notice, Select, SelectContent, SelectItem, SelectTrigger, SelectValue, Skeleton } from '@mados/ui';
import { KeyRound, ListChecks, Plus, RefreshCw, Unplug } from 'lucide-react';
import { useState } from 'react';
import { useToolQuery } from '../../api/api-context.tsx';
import type { ToolOutput } from '../../api/tools.generated.ts';
import { useApp } from '../../app-context.tsx';
import type { MessageKey, Translate } from '../../i18n/translator.ts';
import { ConfirmDialog } from '../../money/payments/list-parts.tsx';
import { ReadError, ReadOnlyNotice, SectionHeader, useSettingsAccess, useSettingsChange } from '../../settings/access.tsx';
import { SettingsCard, SettingsSection } from '../../settings/section.tsx';
import { displayPhone } from '@mados/shared/phone';
import { SIP_CARRIERS } from '@mados/shared/sip-carriers';

type Gate = { allowed: boolean; message: string | null };
const OPEN: Gate = { allowed: true, message: null };

type Provider = 'twilio' | 'telnyx' | 'sip' | 'amazon-ses' | 'mailgun' | 'sendgrid';

const KEYS: Record<Provider, { kind: 'email' | 'phone'; fields: string[] }> = {
  twilio: { kind: 'phone', fields: ['accountSid', 'authToken'] },
  telnyx: { kind: 'phone', fields: ['apiKey', 'publicKey'] },
  sip: { kind: 'phone', fields: ['carrier', 'numbers'] },
  'amazon-ses': { kind: 'email', fields: ['accessKeyId', 'secretAccessKey'] },
  mailgun: { kind: 'email', fields: ['apiKey'] },
  sendgrid: { kind: 'email', fields: ['apiKey'] },
};
const PROVIDERS = Object.keys(KEYS) as Provider[];
const READS = ['own-providers.list', 'own-providers.numbers.list', 'phone-numbers.list', 'channel-accounts.list'] as const;

function ConnectDialog({
  open,
  onOpenChange,
  onChoose,
  providers,
  carriers,
}: {
  open: boolean;
  onOpenChange: (open: boolean) => void;
  onChoose: (id: string) => void;
  providers: readonly { provider: string; domainIds: string[]; status: string }[];
  carriers: { own: Gate; sip: Gate };
}) {
  const { t } = useApp();
  const { change } = useSettingsChange();
  const [provider, setProvider] = useState<Provider>('twilio');
  const [keys, setKeys] = useState<Record<string, string>>({});
  const [problem, setProblem] = useState<string | null>(null);
  const [selected, setSelected] = useState<string[] | null>(null);
  const [region, setRegion] = useState('');
  const spec = KEYS[provider];
  const domains = useToolQuery('email-domains.list', open && spec.kind === 'email' ? {} : null);
  const current = providers.find((p) => p.provider === provider && p.status !== 'disconnected');
  const domainIds = selected ?? current?.domainIds ?? [];
  const others = new Set(providers.filter((p) => p.provider !== provider && p.status !== 'disconnected').flatMap((p) => p.domainIds));
  const carrier = provider === 'sip' ? carriers.sip : carriers.own;
  const lacksCarrier = spec.kind === 'phone' && !carrier.allowed && current === undefined;
  const fields = provider === 'sip' && SIP_CARRIERS.find((c) => c.id === keys['carrier'])?.auth === 'password' ? [...spec.fields, 'username', 'password'] : spec.fields;
  const ready = !lacksCarrier && fields.every((f) => keys[f]?.trim());
  const connect = async () => {
    setProblem(null);
    const done = await change({
      tool: 'own-providers.connect',
      input: {
        kind: spec.kind, provider,
        keys: { ...Object.fromEntries(fields.map((f) => [f, keys[f]?.trim() ?? ''])), ...(provider === 'telnyx' && keys['voiceApplicationId']?.trim() ? { voiceApplicationId: keys['voiceApplicationId'].trim() } : {}), ...(spec.kind === 'email' && region.trim() ? { region: region.trim() } : {}) },
        ...(spec.kind === 'email' ? { domainIds } : {}),
      },
      done: () => t('messaging.providers.connected', { provider: t(`messaging.providers.name.${provider}` as MessageKey) }),
      refresh: READS,
      onError: (error) => {
        setProblem(error.message);
        return true;
      },
    });
    if (done.ok) {
      setKeys({});
      setSelected(null);
      setRegion('');
      onOpenChange(false);
      if (provider === 'twilio') onChoose(done.value.id);
    }
  };
  return (
    <Dialog open={open} onOpenChange={onOpenChange}>
      <DialogContent title={t('messaging.providers.connect')} closeLabel={t('shell.close')}>
        <div className="flex flex-col gap-3">
          <FieldRow label={t('messaging.providers.provider')}>
            <Select
              value={provider}
              onValueChange={(v) => {
                setProvider(v as Provider);
                setKeys({});
                setSelected(null);
                setRegion('');
              }}
            >
              <SelectTrigger aria-label={t('messaging.providers.provider')}>
                <SelectValue />
              </SelectTrigger>
              <SelectContent>
                {PROVIDERS.map((p) => (
                  <SelectItem key={p} value={p}>
                    {KEYS[p].kind === 'phone' && !(p === 'sip' ? carriers.sip : carriers.own).allowed ? `${t(`messaging.providers.name.${p}` as MessageKey)} · ${t('messaging.providers.agencyPlan')}` : t(`messaging.providers.name.${p}` as MessageKey)}
                  </SelectItem>
                ))}
              </SelectContent>
            </Select>
          </FieldRow>
          {lacksCarrier ? <Notice tone="info" title={t('messaging.providers.agencyPlan')} description={carrier.message ?? t('messaging.providers.carrierPlanNote')} data-testid="own-carrier-plan" /> : null}
          {fields.map((field) => (
            <FieldRow key={`${provider}-${field}`} label={t(`messaging.providers.key.${field}` as MessageKey)} htmlFor={`key-${field}`}>
              {field === 'carrier' ? (
                <Select value={keys['carrier'] ?? ''} onValueChange={(v) => setKeys({ ...keys, carrier: v })}>
                  <SelectTrigger id="key-carrier" aria-label={t('messaging.providers.key.carrier')}>
                    <SelectValue />
                  </SelectTrigger>
                  <SelectContent>
                    {SIP_CARRIERS.map((c) => (
                      <SelectItem key={c.id} value={c.id}>
                        {c.name}
                      </SelectItem>
                    ))}
                  </SelectContent>
                </Select>
              ) : (
                <Input id={`key-${field}`} type={['apiKey', 'authToken', 'secretAccessKey', 'password'].includes(field) ? 'password' : 'text'} autoComplete="off" value={keys[field] ?? ''} onChange={(e) => setKeys({ ...keys, [field]: e.target.value })} />
              )}
            </FieldRow>
          ))}
          {provider === 'sip' ? <p className="text-small text-text-muted">{t('messaging.providers.sipCarrierMissing')}</p> : null}
          {provider === 'telnyx' ? (
            <FieldRow label={t('messaging.providers.key.voiceApplicationId')} htmlFor="key-voiceApplicationId">
              <Input id="key-voiceApplicationId" inputMode="numeric" autoComplete="off" value={keys['voiceApplicationId'] ?? ''} onChange={(e) => setKeys({ ...keys, voiceApplicationId: e.target.value })} />
            </FieldRow>
          ) : null}
          {spec.kind === 'email' ? (
            <>
              <FieldRow label={t('messaging.providers.region')} htmlFor="provider-region">
                <Input id="provider-region" value={region} placeholder={provider === 'amazon-ses' ? 'us-east-1' : 'us'} onChange={(e) => setRegion(e.target.value)} />
              </FieldRow>
              <fieldset className="flex flex-col gap-2">
                <legend className="text-small-medium">{t('messaging.providers.sendingDomains')}</legend>
                {domains.error ? <ReadError error={domains.error} onRetry={() => void domains.refresh()} /> : null}
                {domains.loading ? <Skeleton className="h-control w-full" /> : null}
                {(domains.data?.domains ?? []).filter((domain) => domain.canSend || domainIds.includes(domain.id)).map((domain) => (
                  <label key={domain.id} className="flex items-center gap-2 text-small">
                    <Checkbox checked={domainIds.includes(domain.id)} disabled={others.has(domain.id) && !domainIds.includes(domain.id)} onCheckedChange={(checked) => setSelected(checked === true ? [...domainIds, domain.id] : domainIds.filter((id) => id !== domain.id))} />
                    {domain.domain}
                  </label>
                ))}
              </fieldset>
            </>
          ) : null}
          {problem ? <Notice tone="danger" title={t('messaging.providers.refused')} description={problem} /> : null}
          <div className="flex justify-end gap-2">
            <Button variant="ghost" onClick={() => onOpenChange(false)}>
              {t('records.cancel')}
            </Button>
            <Button variant="primary" disabled={!ready} onClick={() => void connect()}>
              {t('messaging.providers.connect')}
            </Button>
          </div>
        </div>
      </DialogContent>
    </Dialog>
  );
}

type HeldNumber = ToolOutput<'own-providers.numbers.list'>['numbers'][number];

function goesTo(n: HeldNumber, t: Translate): string {
  const [calls, texts] = [n.calls, n.texts].map((where) => (where?.goes === 'elsewhere' ? where.to : null));
  const words = calls && calls === texts ? [t('messaging.providers.numbers.both', { place: calls })] : [calls ? t('messaging.providers.numbers.calls', { place: calls }) : '', texts ? t('messaging.providers.numbers.texts', { place: texts }) : ''];
  return [...words, n.moves.length ? t('messaging.providers.numbers.moves', { numbers: n.moves.map((m) => displayPhone(m)).join(', ') }) : ''].filter(Boolean).join(' · ');
}

const isElsewhere = (n: HeldNumber) => n.calls?.goes === 'elsewhere' || n.texts?.goes === 'elsewhere';
const isHere = (n: HeldNumber) => n.used && [n.calls, n.texts].every((where) => where === null || where.goes === 'here');

function ChooseNumbersDialog({ id, onClose }: { id: string; onClose: () => void }) {
  const { t } = useApp();
  const { change } = useSettingsChange();
  const list = useToolQuery('own-providers.numbers.list', { id });
  const [ticked, setTicked] = useState<Record<string, boolean>>({});
  const [busy, setBusy] = useState(false);
  const [problem, setProblem] = useState<string | null>(null);
  const numbers = list.data?.numbers ?? [];
  const isTicked = (n: HeldNumber) => isHere(n) || (ticked[n.number] ?? !isElsewhere(n));
  const chosen = numbers.filter((n) => isTicked(n) && !isHere(n)).map((n) => n.number);
  const choose = async () => {
    setProblem(null);
    setBusy(true);
    const done = await change({
      tool: 'own-providers.numbers.choose',
      input: { id, numbers: chosen },
      done: () => t('messaging.providers.numbers.used', { count: chosen.length }),
      refresh: READS,
      onError: (error) => {
        setProblem(error.message);
        void list.refresh();
        return true;
      },
    });
    setBusy(false);
    if (done.ok) onClose();
  };
  return (
    <Dialog open onOpenChange={(open) => (open ? undefined : onClose())}>
      <DialogContent title={t('messaging.providers.numbers.title')} closeLabel={t('shell.close')} data-testid="choose-numbers">
        <div className="flex flex-col gap-3">
          {list.error ? <ReadError error={list.error} onRetry={() => void list.refresh()} /> : null}
          {list.loading ? <Skeleton className="h-24 w-full" /> : null}
          {list.data && numbers.length === 0 ? <EmptyState icon={KeyRound} title={t('messaging.providers.numbers.none')} /> : null}
          {numbers.length ? (
            <ul className="flex max-h-96 flex-col overflow-y-auto rounded-md border border-border">
              {numbers.map((n) => (
                <li key={n.number} className="border-b border-border last:border-b-0" data-testid="held-number">
                  <label className="flex items-start gap-3 px-3 py-2">
                    <Checkbox className="mt-0.5" checked={isTicked(n)} disabled={isHere(n)} onCheckedChange={(checked) => setTicked({ ...ticked, [n.number]: checked === true })} />
                    <span className="flex min-w-0 flex-col">
                      <Mono>{displayPhone(n.number)}</Mono>
                      {goesTo(n, t) ? <span className="text-small text-text-muted">{goesTo(n, t)}</span> : null}
                    </span>
                  </label>
                </li>
              ))}
            </ul>
          ) : null}
          {problem ? <Notice tone="danger" title={t('messaging.providers.numbers.refused')} description={problem} /> : null}
          <div className="flex justify-end gap-2">
            <Button variant="ghost" onClick={onClose}>
              {t('records.cancel')}
            </Button>
            <Button variant="primary" disabled={busy || chosen.length === 0} onClick={() => void choose()} data-testid="choose-numbers-go">
              {t('messaging.providers.numbers.use')}
            </Button>
          </div>
        </div>
      </DialogContent>
    </Dialog>
  );
}

export function ProvidersSection() {
  const { t } = useApp();
  const { refused } = useSettingsAccess();
  const { change } = useSettingsChange();
  const list = useToolQuery('own-providers.list', {});
  const [open, setOpen] = useState(false);
  const [choosing, setChoosing] = useState<string | null>(null);
  const [leaving, setLeaving] = useState<ToolOutput<'own-providers.list'>['providers'][number] | null>(null);
  const readOnly = refused !== null;
  const providers = list.data?.providers ?? [];
  const disconnect = (id: string) => change({ tool: 'own-providers.disconnect', input: { id }, done: () => t('messaging.providers.disconnected'), refresh: READS });
  return (
    <SettingsSection width="form" data-testid="settings-providers">
      <SectionHeader
        title={t('settings.section.own-providers')}
        actions={
          <Button variant="primary" disabled={readOnly} onClick={() => setOpen(true)}>
            <Icon icon={Plus} size="sm" />
            {t('messaging.providers.connect')}
          </Button>
        }
      />
      <ReadOnlyNotice />
      {list.error ? <ReadError error={list.error} onRetry={() => void list.refresh()} /> : null}
      {list.loading ? (
        <Skeleton className="h-16 w-full" />
      ) : providers.length === 0 ? (
        <SettingsCard>
          <EmptyState icon={KeyRound} title={t('messaging.providers.none')} />
        </SettingsCard>
      ) : (
        providers.map((p) => (
          <SettingsCard
            key={p.id}
            title={t(`messaging.providers.name.${p.provider}` as MessageKey)}
            aside={
              <span className="flex flex-wrap justify-end gap-2">
                {p.provider === 'twilio' ? (
                  <Button size="sm" disabled={readOnly} onClick={() => setChoosing(p.id)} data-testid="choose-numbers-open">
                    <Icon icon={ListChecks} size="sm" />
                    {t('messaging.providers.numbers.choose')}
                  </Button>
                ) : null}
                <Button size="sm" disabled={readOnly} onClick={() => void change({ tool: 'own-providers.check', input: { id: p.id }, done: (r) => t(r.status === 'healthy' ? 'messaging.providers.healthy' : 'messaging.providers.failing'), refresh: READS })}>
                  <Icon icon={RefreshCw} size="sm" />
                  {t('messaging.providers.check')}
                </Button>
                <Button size="sm" variant="danger" disabled={readOnly} onClick={() => (p.provider === 'twilio' && p.numbers.length ? setLeaving(p) : void disconnect(p.id))} data-testid={`provider-disconnect-${p.provider}`}>
                  <Icon icon={Unplug} size="sm" />
                  {t('messaging.channels.disconnect')}
                </Button>
              </span>
            }
          >
            <div className="flex flex-wrap items-center gap-3 px-6 py-4 text-small">
              <Badge tone={p.status === 'healthy' ? 'success' : p.status === 'failing' ? 'danger' : 'neutral'}>{t(`messaging.providers.status.${p.status}` as MessageKey)}</Badge>
              <span className="text-text-muted">{t('messaging.providers.lastFour', { last: p.lastFour })}</span>
              {p.numbers.length ? <Mono className="text-mono-meta">{p.numbers.map((n) => displayPhone(n)).join(', ')}</Mono> : null}
              {p.problem ? <span className="text-danger">{p.problem}</span> : null}
              {p.host ? <span className="basis-full text-text-secondary">{t('messaging.providers.sipHost', { address: `sip:<number>@${p.host}` })}</span> : null}
            </div>
          </SettingsCard>
        ))
      )}
      {leaving ? (
        <ConfirmDialog
          open
          title={t('messaging.providers.disconnectTitle')}
          description={t('messaging.providers.numbers.stillHere', { numbers: leaving.numbers.map((n) => displayPhone(n)).join(', ') })}
          confirm={t('messaging.channels.disconnect')}
          keep={t('records.cancel')}
          onConfirm={() => {
            void disconnect(leaving.id);
            setLeaving(null);
          }}
          onClose={() => setLeaving(null)}
          testId="provider-disconnect"
        />
      ) : null}
      {choosing ? <ChooseNumbersDialog id={choosing} onClose={() => setChoosing(null)} /> : null}
      {open ? <ConnectDialog open={open} onOpenChange={setOpen} onChoose={setChoosing} providers={providers} carriers={{ own: list.data?.ownCarrier ?? OPEN, sip: list.data?.sipCarrier ?? OPEN }} /> : null}
    </SettingsSection>
  );
}

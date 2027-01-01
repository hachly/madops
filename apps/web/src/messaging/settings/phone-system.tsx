// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import {
  Button,
  EmptyState,
  Icon,
  Input,
  Mono,
  Notice,
  Select,
  SelectContent,
  SelectItem,
  SelectTrigger,
  SelectValue,
  Skeleton,
  Switch,
  Textarea,
} from '@mados/ui';
import { Ban, ShieldCheck, Upload, Voicemail } from 'lucide-react';
import { Link, useParams, useRouterState } from '@tanstack/react-router';
import { useRef, useState } from 'react';
import { useToolQuery } from '../../api/api-context.tsx';
import { useApp } from '../../app-context.tsx';
import type { MessageKey } from '../../i18n/translator.ts';
import { ReadError, ReadOnlyNotice, SectionHeader, useSettingsAccess, useSettingsChange } from '../../settings/access.tsx';
import { SettingsCard, SettingsCardBody, SettingsField, SettingsSection, SettingsToggle } from '../../settings/section.tsx';
import { base64Of } from '../../conversations/composer.tsx';
import type { PhoneNumber } from '../phone/types.ts';
import { BrandDialog, BrandPanel } from './a2p-brand.tsx';
import { useExamplePhone } from './address-fields.tsx';
import { CampaignDialog, CampaignRow, SettledCampaign, isSettled, type Campaign, type CampaignBrand } from './a2p-campaigns.tsx';
import { StatusBadge } from './phone-status.tsx';
import { Bundles } from './regulatory-bundle.tsx';
import { TollFreeVerification } from './toll-free.tsx';
import { displayPhone } from '@mados/shared/phone';
import { useWholeList } from '../../shared/pages.tsx';

interface PhoneSettings {
  localPresence: boolean;
  likelySpam: 'ring' | 'voicemail' | 'reject';
  outcomeRequired: boolean;
  automaticLookups: boolean;
  optOutFooter: boolean;
  highRiskCountries: string[];
  greeting: { kind: 'text' | 'recording'; text: string | null } | null;
}

interface VerifiedNumber {
  id: string;
  number: string;
  status: 'pending' | 'verified' | 'failed';
  attemptsLeft: number;
}

const SETTINGS_READS = ['phone-settings.get'] as const;

function CallSettings({ readOnly }: { readOnly: boolean }) {
  const { t } = useApp();
  const { change } = useSettingsChange();
  const read = useToolQuery('phone-settings.get', {});
  const numbers = useToolQuery('phone-numbers.list', {});
  const onTelnyx = numbers.data?.numbers.some((n) => n.voiceMode === 'telnyx-call-control');
  const s = read.data;
  const set = (input: Partial<PhoneSettings>) => void change({ tool: 'phone-settings.update', input, done: () => t('messaging.phone.saved'), refresh: SETTINGS_READS });
  const toggle = (key: 'localPresence' | 'outcomeRequired' | 'automaticLookups' | 'optOutFooter', label: MessageKey, hint?: MessageKey) =>
    s ? (
      <SettingsToggle
        htmlFor={`phone-${key}`}
        label={t(label)}
        hint={hint ? t(hint) : undefined}
        control={<Switch id={`phone-${key}`} checked={s[key]} disabled={readOnly} onCheckedChange={(on) => set({ [key]: on })} data-testid={`phone-${key}`} />}
      />
    ) : null;
  return (
    <SettingsCard title={t('messaging.phone.calls')} data-testid="phone-settings">
      <SettingsCardBody>
        {read.error ? (
          <div className="sm:col-span-2">
            <ReadError error={read.error} onRetry={() => void read.refresh()} />
          </div>
        ) : null}
        {!s && !read.error ? <Skeleton className="h-24 w-full sm:col-span-2" /> : null}
        {toggle('localPresence', 'messaging.phone.localPresence', 'messaging.phone.localPresenceHint')}
        {toggle('outcomeRequired', 'messaging.phone.outcomeRequired')}
        {toggle('automaticLookups', 'messaging.phone.lookups', 'messaging.phone.lookupsHint')}
        {toggle('optOutFooter', 'messaging.phone.optOutFooter')}
        {s && onTelnyx ? (
          <SettingsField label={t('messaging.phone.likelySpam')} hint={t('messaging.phone.likelySpamHint')} htmlFor="phone-likely-spam">
            <Select value={s.likelySpam} disabled={readOnly} onValueChange={(v) => set({ likelySpam: v as PhoneSettings['likelySpam'] })}>
              <SelectTrigger id="phone-likely-spam" className="w-full sm:w-64" data-testid="phone-likely-spam">
                <SelectValue />
              </SelectTrigger>
              <SelectContent>
                {(['ring', 'voicemail', 'reject'] as const).map((v) => (
                  <SelectItem key={v} value={v}>
                    {t(`messaging.phone.spam.${v}` as MessageKey)}
                  </SelectItem>
                ))}
              </SelectContent>
            </Select>
          </SettingsField>
        ) : null}
      </SettingsCardBody>
    </SettingsCard>
  );
}

function Greeting() {
  const { t } = useApp();
  const { change } = useSettingsChange();
  const read = useToolQuery('phone-settings.get', {});
  const greeting = read.data?.greeting ?? null;
  const current = greeting?.kind === 'text' ? (greeting.text ?? '') : '';
  const [text, setText] = useState<string | null>(null);
  const shown = text ?? current;
  const set = (next: string | null, done: string) =>
    void change({ tool: 'voicemail.greeting.set', input: { text: next }, done: () => done, refresh: SETTINGS_READS, manage: false }).then((r) => (r.ok ? setText(null) : undefined));
  if (!read.data) return null;
  return (
    <SettingsCard
      title={t('messaging.phone.greeting')}
      description={greeting?.kind === 'recording' ? t('messaging.phone.greetingRecorded') : undefined}
      footer={
        <>
          {greeting ? (
            <Button variant="ghost" className="me-auto" onClick={() => set(null, t('messaging.phone.greetingRemoved'))} data-testid="phone-greeting-remove">
              {t('messaging.phone.greetingRemove')}
            </Button>
          ) : null}
          <Button variant="primary" disabled={!shown.trim() || shown === current} onClick={() => set(shown.trim(), t('messaging.phone.greetingSaved'))} data-testid="phone-greeting-save">
            {t('messaging.phone.save')}
          </Button>
        </>
      }
    >
      <SettingsCardBody>
        <SettingsField label={t('messaging.phone.greetingText')} htmlFor="phone-greeting">
          <Textarea id="phone-greeting" value={shown} onChange={(e) => setText(e.target.value)} className="min-h-20" data-testid="phone-greeting" />
        </SettingsField>
      </SettingsCardBody>
    </SettingsCard>
  );
}

function TextForwarding() {
  const { t } = useApp();
  const { change } = useSettingsChange();
  const read = useToolQuery('phone-settings.get', {});
  const example = useExamplePhone();
  const [mobile, setMobile] = useState<string | null>(null);
  const [code, setCode] = useState('');
  if (!read.data) return null;
  const current = read.data.forwardTextsTo;
  const verified = read.data.forwardTextsVerified;
  const shown = (mobile ?? current ?? '').trim();
  const same = current !== null && shown.replace(/[\s().-]/g, '') === current;
  const update = (input: { forwardTextsTo: string | null } | { forwardTextsCode: string } | { forwardTextsNewCode: true }, done: () => string) =>
    void change({ tool: 'users.phone-settings.update', input, done, refresh: SETTINGS_READS, manage: false }).then((r) => {
      if (!r.ok) return;
      setMobile(null);
      setCode('');
    });
  return (
    <SettingsCard
      title={t('messaging.phone.forwardTexts')}
      description={t('messaging.phone.forwardTextsHint')}
      data-testid="phone-forward-texts"
      footer={
        <>
          {current ? (
            <Button variant="ghost" className="me-auto" onClick={() => update({ forwardTextsTo: null }, () => t('messaging.phone.forwardStopped'))} data-testid="forward-stop">
              {t('messaging.phone.forwardStop')}
            </Button>
          ) : null}
          {same && !verified ? (
            <Button variant="primary" onClick={() => update({ forwardTextsNewCode: true }, () => t('messaging.phone.forwardCodeSent', { number: displayPhone(current ?? '') }))} data-testid="forward-new-code">
              {t('messaging.phone.forwardResend')}
            </Button>
          ) : (
            <Button variant="primary" disabled={!shown || same} onClick={() => update({ forwardTextsTo: shown }, () => t('messaging.phone.forwardSaved', { number: displayPhone(shown) }))} data-testid="forward-save">
              {t('messaging.phone.save')}
            </Button>
          )}
        </>
      }
    >
      <SettingsCardBody>
        <SettingsField label={t('messaging.phone.forwardMobile')} htmlFor="phone-forward-mobile" aside={current ? <StatusBadge status={verified ? 'verified' : 'awaiting-code'} /> : null}>
          <Input id="phone-forward-mobile" type="tel" className="w-full font-mono sm:w-64" placeholder={example} value={mobile ?? current ?? ''} onChange={(e) => setMobile(e.target.value)} data-testid="forward-mobile" />
        </SettingsField>
        {current && !verified ? (
          <SettingsField label={t('messaging.phone.code')} htmlFor="phone-forward-code" hint={t('messaging.phone.forwardCodeHint', { number: displayPhone(current) })}>
            <div className="flex flex-wrap items-center gap-2">
              <Input id="phone-forward-code" className="w-28 font-mono" inputMode="numeric" autoComplete="one-time-code" value={code} onChange={(e) => setCode(e.target.value)} data-testid="forward-code" />
              <Button disabled={!code.trim()} onClick={() => update({ forwardTextsCode: code.trim() }, () => t('messaging.phone.forwardVerified'))} data-testid="forward-verify">
                {t('messaging.phone.confirm')}
              </Button>
            </div>
          </SettingsField>
        ) : null}
      </SettingsCardBody>
    </SettingsCard>
  );
}

function Blocks({ readOnly }: { readOnly: boolean }) {
  const { t, format } = useApp();
  const { change } = useSettingsChange();
  const list = useWholeList('phone-blocks.list', 'blocks', {});
  const example = useExamplePhone();
  const [number, setNumber] = useState('');
  const rows = list.data?.blocks ?? [];
  const add = async () => {
    const done = await change({ tool: 'phone-blocks.create', input: { number: number.trim() }, done: (b) => t('messaging.phone.blocked', { number: displayPhone(b.number) }), refresh: ['phone-blocks.list'] });
    if (done.ok) setNumber('');
  };
  return (
    <SettingsCard title={t('messaging.phone.blocks')} data-testid="phone-blocks">
      <div className="flex flex-wrap items-center gap-2 px-6 py-4">
        <Input type="tel" className="w-full font-mono sm:w-64" placeholder={example} aria-label={t('messaging.phone.blockNumber')} value={number} onChange={(e) => setNumber(e.target.value)} data-testid="block-number" />
        <Button disabled={readOnly || !number.trim()} onClick={() => void add()} data-testid="block-add">
          <Icon icon={Ban} size="sm" />
          {t('messaging.phone.block')}
        </Button>
      </div>
      {list.error ? (
        <div className="px-6 pb-4">
          <ReadError error={list.error} onRetry={() => void list.refresh()} />
        </div>
      ) : null}
      {list.data && rows.length === 0 ? <p className="border-t border-border px-6 py-4 text-small text-text-muted">{t('messaging.phone.noBlocks')}</p> : null}
      {rows.length ? (
        <ul className="flex flex-col divide-y divide-border border-t border-border">
          {rows.map((b) => (
            <li key={b.id} className="flex items-center justify-between gap-2 px-6 py-3" data-testid="blocked-number">
              <span className="flex flex-col">
                <Mono className="text-mono-meta text-text">{displayPhone(b.number)}</Mono>
                <span className="text-caption text-text-muted">{t('messaging.phone.blockedOn', { date: format.date(new Date(b.createdAt)) })}</span>
              </span>
              <Button size="sm" variant="ghost" disabled={readOnly} onClick={() => void change({ tool: 'phone-blocks.delete', input: { id: b.id }, done: () => t('messaging.phone.unblocked', { number: displayPhone(b.number) }), refresh: ['phone-blocks.list'] })} data-testid="block-remove">
                {t('messaging.phone.unblock')}
              </Button>
            </li>
          ))}
        </ul>
      ) : null}
    </SettingsCard>
  );
}

function CallerIds({ readOnly }: { readOnly: boolean }) {
  const { t } = useApp();
  const { change } = useSettingsChange();
  const list = useWholeList('verified-numbers.list', 'verifiedNumbers', {});
  const example = useExamplePhone();
  const [number, setNumber] = useState('');
  const [codes, setCodes] = useState<Record<string, string>>({});
  const [toType, setToType] = useState<Record<string, { code: string; version: number }>>({});
  const rows = list.data?.verifiedNumbers ?? [];
  const start = async () => {
    const done = await change({ tool: 'verified-numbers.create', input: { number: number.trim() }, done: () => t('messaging.phone.verifyCalling'), refresh: ['verified-numbers.list'] });
    if (!done.ok) return;
    setNumber('');
    const { id, code, version } = done.value;
    if (code) setToType((shown) => ({ ...shown, [id]: { code, version } }));
  };
  return (
    <SettingsCard title={t('messaging.phone.callerIds')} description={t('messaging.phone.callerIdsHint')} data-testid="caller-ids">
      <div className="flex flex-wrap items-center gap-2 px-6 py-4">
        <Input type="tel" className="w-full font-mono sm:w-64" placeholder={example} aria-label={t('messaging.phone.verifyNumber')} value={number} onChange={(e) => setNumber(e.target.value)} data-testid="verify-number" />
        <Button disabled={readOnly || !number.trim()} onClick={() => void start()} data-testid="verify-start">
          <Icon icon={ShieldCheck} size="sm" />
          {t('messaging.phone.verify')}
        </Button>
      </div>
      {list.error ? (
        <div className="px-6 pb-4">
          <ReadError error={list.error} onRetry={() => void list.refresh()} />
        </div>
      ) : null}
      {rows.length ? (
        <ul className="flex flex-col divide-y divide-border border-t border-border">
          {rows.map((v) => (
            <li key={v.id} className="flex flex-wrap items-center gap-2 px-6 py-3" data-testid="verified-number">
              <Mono className="text-mono-meta text-text">{displayPhone(v.number)}</Mono>
              <StatusBadge status={v.status} />
              {v.status === 'pending' && v.flow === 'keypad' ? (
                <span className="text-small text-text" data-testid="verify-type-code">
                  {toType[v.id]?.version === v.version ? t('messaging.phone.typeCode', { code: toType[v.id]?.code ?? '' }) : t('messaging.phone.verifyAgain')}
                </span>
              ) : v.status === 'pending' ? (
                <>
                  <Input className="w-28 font-mono" inputMode="numeric" aria-label={t('messaging.phone.code')} placeholder={t('messaging.phone.code')} value={codes[v.id] ?? ''} onChange={(e) => setCodes({ ...codes, [v.id]: e.target.value })} />
                  <Button size="sm" disabled={readOnly || !(codes[v.id] ?? '').trim()} onClick={() => void change({ tool: 'verified-numbers.verify', input: { id: v.id, code: (codes[v.id] ?? '').trim() }, done: (r: VerifiedNumber) => t(r.status === 'verified' ? 'messaging.phone.verified' : 'messaging.phone.notVerified'), refresh: ['verified-numbers.list'] })}>
                    {t('messaging.phone.confirm')}
                  </Button>
                  <span className="text-caption text-text-muted">{t('messaging.phone.triesLeft', { count: v.attemptsLeft })}</span>
                </>
              ) : null}
            </li>
          ))}
        </ul>
      ) : null}
    </SettingsCard>
  );
}

function DropRecordings({ readOnly }: { readOnly: boolean }) {
  const { t } = useApp();
  const { change } = useSettingsChange();
  const list = useWholeList('voicemail-drops.recordings.list', 'recordings', {});
  const numbers = useToolQuery('phone-numbers.list', {});
  const callers = (numbers.data?.numbers ?? []).filter((n) => n.canCall);
  const telnyxOnly = callers.length > 0 && callers.every((n) => n.voiceMode === 'telnyx-call-control');
  const [name, setName] = useState('');
  const [script, setScript] = useState('');
  const [audio, setAudio] = useState<File | null>(null);
  const [problem, setProblem] = useState<string | null>(null);
  const file = useRef<HTMLInputElement>(null);
  const rows = list.data?.recordings ?? [];
  const save = async () => {
    setProblem(null);
    const upload = audio ? { fileName: audio.name, contentType: audio.type || 'audio/mpeg', contentBase64: await base64Of(audio) } : null;
    const done = await change({
      tool: 'voicemail-drops.recordings.create',
      input: { name: name.trim(), script: script.trim(), ...(upload ? { audio: upload } : {}) },
      done: (r) => t('messaging.drop.saved', { name: r.name }),
      refresh: ['voicemail-drops.recordings.list'],
      onError: (error) => {
        setProblem(error.message);
        return true;
      },
    });
    if (done.ok) {
      setName('');
      setScript('');
      setAudio(null);
    }
  };
  return (
    <SettingsCard
      title={t('messaging.drop.recordings')}
      description={telnyxOnly ? t('messaging.drop.telnyxOnly') : undefined}
      data-testid="drop-recordings"
      footer={
        <>
          <Button variant="ghost" disabled={readOnly} className="me-auto" onClick={() => file.current?.click()}>
            <Icon icon={Upload} size="sm" />
            {audio ? audio.name : t('messaging.drop.attachAudio')}
          </Button>
          <input ref={file} type="file" accept=".mp3,.wav" className="sr-only" tabIndex={-1} aria-hidden onChange={(e) => setAudio(e.target.files?.[0] ?? null)} />
          <Button variant="primary" disabled={readOnly || !name.trim() || !script.trim()} onClick={() => void save()} data-testid="drop-save">
            <Icon icon={Voicemail} size="sm" />
            {t('messaging.drop.save')}
          </Button>
        </>
      }
    >
      {list.error ? (
        <div className="px-6 pt-4">
          <ReadError error={list.error} onRetry={() => void list.refresh()} />
        </div>
      ) : null}
      {list.data && rows.length === 0 ? <p className="px-6 pt-4 text-small text-text-muted">{t('messaging.drop.none')}</p> : null}
      {rows.length ? (
        <ul className="flex flex-col divide-y divide-border border-b border-border">
          {rows.map((r) => (
            <li key={r.id} className="flex flex-col gap-0.5 px-6 py-3" data-testid="drop-recording-row">
              <span className="text-body-medium text-text">{r.name}</span>
              <span className="line-clamp-2 text-small text-text-muted">{r.script}</span>
            </li>
          ))}
        </ul>
      ) : null}
      <SettingsCardBody>
        <SettingsField label={t('messaging.drop.name')} htmlFor="drop-name">
          <Input id="drop-name" value={name} disabled={readOnly} placeholder={t('messaging.drop.namePlaceholder')} onChange={(e) => setName(e.target.value)} data-testid="drop-name" />
        </SettingsField>
        <SettingsField label={t('messaging.drop.script')} htmlFor="drop-script">
          <Textarea id="drop-script" className="min-h-16" value={script} disabled={readOnly} placeholder={t('messaging.drop.scriptPlaceholder')} onChange={(e) => setScript(e.target.value)} data-testid="drop-script" />
        </SettingsField>
        {problem ? <Notice tone="danger" className="sm:col-span-2" title={t('messaging.drop.notSaved')} description={problem} /> : null}
      </SettingsCardBody>
    </SettingsCard>
  );
}

export function PhoneCallsSection() {
  const { t } = useApp();
  const { refused } = useSettingsAccess();
  const readOnly = refused !== null;
  return (
    <SettingsSection width="form" data-testid="settings-phone-calls">
      <SectionHeader title={t('settings.section.phone-calls')} />
      <ReadOnlyNotice />
      <CallSettings readOnly={readOnly} />
      <Greeting />
      <TextForwarding />
      <Blocks readOnly={readOnly} />
      <CallerIds readOnly={readOnly} />
      <DropRecordings readOnly={readOnly} />
    </SettingsSection>
  );
}

function linksOf(campaigns: readonly Campaign[], brandId: string): { privacyPolicyUrl: string | null; termsUrl: string | null } {
  const given = campaigns.filter((c) => c.brandId === brandId);
  return { privacyPolicyUrl: given.find((c) => c.privacyPolicyUrl !== null)?.privacyPolicyUrl ?? null, termsUrl: given.find((c) => c.termsUrl !== null)?.termsUrl ?? null };
}

function Registration({ readOnly, texting }: { readOnly: boolean; texting: readonly PhoneNumber[] }) {
  const { t } = useApp();
  const brands = useWholeList('a2p-brands.list', 'brands', {});
  const campaigns = useWholeList('a2p-campaigns.list', 'campaigns', {});
  const [adding, setAdding] = useState(false);
  const [dialog, setDialog] = useState<{ brand: CampaignBrand; campaign: Campaign | null } | null>(null);
  const all = campaigns.data?.campaigns ?? [];
  const live = (brands.data?.brands ?? []).filter((b) => b.status !== 'deleted');
  const unlinked = texting.filter((n) => !all.some((c) => c.numberIds.includes(n.id)));
  return (
    <SettingsCard title={t('messaging.phone.a2p')} data-testid="a2p">
      {brands.error ? <ReadError error={brands.error} onRetry={() => void brands.refresh()} /> : null}
      {brands.data && live.length === 0 ? (
        <div className="flex flex-wrap items-center justify-between gap-3 py-4">
          <p className="min-w-0 flex-1 basis-64 text-body text-text-secondary">{t('messaging.phone.brandHint')}</p>
          <Button variant="primary" disabled={readOnly} onClick={() => setAdding(true)} data-testid="brand-add">
            {t('messaging.phone.addBrand')}
          </Button>
        </div>
      ) : null}
      <div className="flex flex-col divide-y divide-border">
        {live.map((brand) => {
          const its = all.filter((c) => c.brandId === brand.id && c.status !== 'draft');
          const kept = its.filter((c) => c.status !== 'expired' || its.every((o) => o.status === 'expired'));
          const drafts = all.filter((c) => c.brandId === brand.id && c.status === 'draft');
          const shown = brand.status === 'approved' ? [...kept, ...drafts.filter((c) => !c.filesItself)] : kept;
          const settled = shown.filter((c) => isSettled(c, unlinked));
          const text = (campaign: Campaign | null) => setDialog({ brand: { ...brand, links: linksOf(all, brand.id) }, campaign });
          return (
            <div key={brand.id} className="flex flex-col gap-2 py-4" data-testid="a2p-brand" data-status={brand.status}>
              <BrandPanel
                brand={brand}
                campaign={drafts[0] ?? null}
                campaigns={[...kept, ...drafts]}
                readOnly={readOnly}
                settled={settled.map((c) => (
                  <SettledCampaign key={c.id} campaign={c} texting={texting} readOnly={readOnly} />
                ))}
                onText={text}
                onAdd={() => setAdding(true)}
              />
              {shown
                .filter((c) => !settled.includes(c))
                .map((c) => (
                  <CampaignRow key={c.id} campaign={c} texting={texting} unlinked={unlinked} readOnly={readOnly} onCorrect={() => text(c)} onAgain={() => text(null)} />
                ))}
            </div>
          );
        })}
      </div>
      <BrandDialog key={String(adding)} open={adding} onClose={() => setAdding(false)} />
      <CampaignDialog key={dialog === null ? 'none' : `${dialog.brand.id}:${dialog.campaign?.id ?? 'new'}`} brand={dialog?.brand ?? null} campaign={dialog?.campaign ?? null} onClose={() => setDialog(null)} />
    </SettingsCard>
  );
}

export function PhoneRegistrationSection() {
  const { t } = useApp();
  const { subAccountId } = useParams({ strict: false });
  const { refused } = useSettingsAccess();
  const readOnly = refused !== null;
  const profile = useToolQuery('clients.get', subAccountId ? { id: subAccountId } : null);
  const home = profile.data?.address?.country ?? profile.data?.country ?? 'US';
  const asked = useRouterState({ select: (s) => s.location.hash }) === 'us';
  const numbers = useToolQuery('phone-numbers.list', {});
  const brands = useToolQuery('a2p-brands.list', { limit: 100 });
  const papers = useToolQuery('regulatory-bundles.list', { limit: 100 });
  const active = numbers.data?.numbers ?? [];
  const texting = active.filter((n) => n.abilities.includes('sms') && (n.country === 'US' || (n.number.startsWith('+1') && n.type !== 'toll-free')));
  const known = !profile.loading && !numbers.loading && !brands.loading && !papers.loading;
  const us = asked || texting.length > 0 || (brands.data?.brands.length ?? 0) > 0 || brands.error !== null || (known && home === 'US');
  const nothing = known && !us && (papers.data?.bundles.length ?? 0) === 0 && papers.error === null && !active.some((n) => n.type === 'toll-free');
  return (
    <SettingsSection data-testid="settings-phone-registration">
      <SectionHeader title={t('settings.section.phone-registration')} />
      <ReadOnlyNotice />
      {us ? <Registration readOnly={readOnly} texting={texting} /> : null}
      <TollFreeVerification readOnly={readOnly} />
      <Bundles readOnly={readOnly} />
      {nothing ? (
        <EmptyState
          icon={ShieldCheck}
          title={t('messaging.phone.nothingToRegister')}
          action={
            <Button asChild variant="secondary">
              <Link to="/s/$subAccountId/settings/$section" params={{ subAccountId: subAccountId ?? '', section: 'phone-numbers' }}>
                {t('settings.section.phone-numbers')}
              </Link>
            </Button>
          }
          data-testid="registration-nothing"
        />
      ) : null}
    </SettingsSection>
  );
}

// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import {
  Button,
  Dialog,
  DialogContent,
  FieldRow,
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
  Table,
  TableBody,
  TableCell,
  TableHead,
  TableHeader,
  TableRow,
  Textarea,
} from '@mados/ui';
import { Ban, Plus, ShieldCheck, Upload, Voicemail } from 'lucide-react';
import { useEffect, useRef, useState } from 'react';
import { useToolQuery } from '../../api/api-context.tsx';
import { useApp } from '../../app-context.tsx';
import type { MessageKey } from '../../i18n/translator.ts';
import { ReadError, ReadOnlyNotice, SectionHeader, useSettingsAccess, useSettingsChange } from '../../settings/access.tsx';
import { SettingsCard, SettingsCardBody, SettingsField, SettingsSection, SettingsToggle } from '../../settings/section.tsx';
import { base64Of } from '../../conversations/composer.tsx';
import { BrandDialog, BrandPanel } from './a2p-brand.tsx';
import { CampaignDialog, CampaignRow, type Campaign, type CampaignBrand } from './a2p-campaigns.tsx';
import { AddressFields, addressOf, useExamplePhone, useNoAddress, type AddressDraft } from './address-fields.tsx';
import { StatusBadge } from './phone-status.tsx';
import { Bundles } from './regulatory-bundle.tsx';
import { useDraft } from '../../shared/drafts.ts';
import { TollFreeVerification } from './toll-free.tsx';
import { displayPhone } from '@mados/shared/phone';
import { ProviderText } from '../../shared/provider-text.tsx';

interface PhoneSettings {
  localPresence: boolean;
  likelySpam: 'ring' | 'voicemail' | 'reject';
  outcomeRequired: boolean;
  automaticLookups: boolean;
  optOutFooter: boolean;
  highRiskCountries: string[];
  recordingRetentionDays: number;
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
        {s ? (
          <SettingsField label={t('messaging.phone.likelySpam')} htmlFor="phone-likely-spam">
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
  if (!read.data) return null;
  return (
    <SettingsCard
      title={t('messaging.phone.greeting')}
      description={greeting?.kind === 'recording' ? t('messaging.phone.greetingRecorded') : undefined}
      footer={
        <Button
          variant="primary"
          disabled={!shown.trim() || shown === current}
          onClick={() =>
            void change({ tool: 'voicemail.greeting.set', input: { text: shown.trim() }, done: () => t('messaging.phone.greetingSaved'), refresh: SETTINGS_READS, manage: false }).then((r) => (r.ok ? setText(null) : undefined))
          }
          data-testid="phone-greeting-save"
        >
          {t('messaging.phone.save')}
        </Button>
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
  const list = useToolQuery('phone-blocks.list', { limit: 100 });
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
  const list = useToolQuery('verified-numbers.list', { limit: 100 });
  const example = useExamplePhone();
  const [number, setNumber] = useState('');
  const [codes, setCodes] = useState<Record<string, string>>({});
  const rows = list.data?.verifiedNumbers ?? [];
  const start = async () => {
    const done = await change({ tool: 'verified-numbers.create', input: { number: number.trim() }, done: () => t('messaging.phone.verifyCalling'), refresh: ['verified-numbers.list'] });
    if (done.ok) setNumber('');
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
              {v.status === 'pending' ? (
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
  const list = useToolQuery('voicemail-drops.recordings.list', { limit: 100 });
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
      description={t(telnyxOnly ? 'messaging.drop.telnyxOnly' : 'messaging.drop.recordingsHint')}
      data-testid="drop-recordings"
      footer={
        <>
          <Button variant="ghost" disabled={readOnly} className="me-auto" onClick={() => file.current?.click()}>
            <Icon icon={Upload} size="sm" />
            {audio ? audio.name : t('messaging.drop.attachAudio')}
          </Button>
          <input ref={file} type="file" accept="audio/*" className="sr-only" tabIndex={-1} aria-hidden onChange={(e) => setAudio(e.target.files?.[0] ?? null)} />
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

function NextStep({ brand, campaigns, unlinked }: { brand: { status: string }; campaigns: readonly { status: string; numberIds: readonly string[]; numberRegistrations: readonly { status: string }[] }[]; unlinked: number }) {
  const { t } = useApp();
  const approved = campaigns.filter((c) => c.status === 'approved');
  const waiting = approved.flatMap((c) => c.numberRegistrations);
  const step =
    brand.status === 'rejected'
      ? { key: 'messaging.phone.next.brandRejected', tone: 'danger' }
      : brand.status !== 'approved'
        ? { key: brand.status === 'awaiting-code' ? 'messaging.phone.next.brandCode' : 'messaging.phone.next.brandReview', tone: 'muted' }
        : campaigns.length === 0
          ? { key: 'messaging.phone.next.campaign', tone: 'accent' }
          : approved.length === 0
            ? campaigns.some((c) => c.status === 'suspended')
              ? { key: 'messaging.phone.next.campaignSuspended', tone: 'danger' }
              : campaigns.every((c) => c.status === 'rejected' || c.status === 'expired')
                ? { key: 'messaging.phone.next.campaignRejected', tone: 'danger' }
                : { key: 'messaging.phone.next.campaignReview', tone: 'muted' }
            : unlinked > 0
              ? { key: 'messaging.phone.next.link', tone: 'accent' }
              : waiting.some((r) => r.status === 'failed')
                ? { key: 'messaging.phone.next.registrationFailed', tone: 'danger' }
                : waiting.some((r) => r.status === 'pending')
                  ? { key: 'messaging.phone.next.registering', tone: 'muted' }
                  : { key: 'messaging.phone.next.ready', tone: 'success' };
  const tone = step.tone === 'danger' ? 'text-danger' : step.tone === 'success' ? 'text-success' : step.tone === 'accent' ? 'text-text-accent' : 'text-text-muted';
  return (
    <span className={`text-small ${tone}`} data-testid="a2p-next">
      {t(step.key as MessageKey, { count: String(unlinked) })}
    </span>
  );
}

function linksOf(campaigns: readonly Campaign[], brandId: string): { privacyPolicyUrl: string | null; termsUrl: string | null } {
  const given = campaigns.filter((c) => c.brandId === brandId);
  return { privacyPolicyUrl: given.find((c) => c.privacyPolicyUrl !== null)?.privacyPolicyUrl ?? null, termsUrl: given.find((c) => c.termsUrl !== null)?.termsUrl ?? null };
}

function Registration({ readOnly }: { readOnly: boolean }) {
  const { t } = useApp();
  const brands = useToolQuery('a2p-brands.list', { limit: 100 });
  const campaigns = useToolQuery('a2p-campaigns.list', { limit: 100 });
  const numbers = useToolQuery('phone-numbers.list', {});
  const [adding, setAdding] = useState(false);
  const [dialog, setDialog] = useState<{ brand: CampaignBrand; campaign: Campaign | null } | null>(null);
  const texting = (numbers.data?.numbers ?? []).filter((n) => n.abilities.includes('sms') && (n.country === 'US' || (n.number.startsWith('+1') && n.type !== 'toll-free')));
  return (
    <SettingsCard
      title={t('messaging.phone.a2p')}
      data-testid="a2p"
      aside={
        <Button size="sm" disabled={readOnly} onClick={() => setAdding(true)} data-testid="brand-add">
          <Icon icon={Plus} size="sm" />
          {t('messaging.phone.addBrand')}
        </Button>
      }
    >
      <div className="flex flex-col gap-3 px-6 py-4">
        {brands.error ? <ReadError error={brands.error} onRetry={() => void brands.refresh()} /> : null}
        {(brands.data?.brands ?? []).map((brand) => (
          <div key={brand.id} className="flex flex-col gap-2 rounded-md border border-border p-3" data-testid="a2p-brand" data-status={brand.status}>
            <BrandPanel
              brand={brand}
              readOnly={readOnly}
              campaignButton={
                <Button size="sm" variant="ghost" disabled={readOnly || brand.status === 'rejected'} onClick={() => setDialog({ brand: { ...brand, links: linksOf(campaigns.data?.campaigns ?? [], brand.id) }, campaign: null })} data-testid="campaign-add">
                  <Icon icon={Plus} size="sm" />
                  {t('messaging.phone.addCampaign')}
                </Button>
              }
            />
            <NextStep brand={brand} campaigns={(campaigns.data?.campaigns ?? []).filter((c) => c.brandId === brand.id)} unlinked={texting.filter((n) => !(campaigns.data?.campaigns ?? []).some((c) => c.numberIds.includes(n.id))).length} />
            {(campaigns.data?.campaigns ?? [])
              .filter((c) => c.brandId === brand.id)
              .map((c) => (
                <CampaignRow key={c.id} campaign={c} texting={texting} readOnly={readOnly} onCorrect={() => setDialog({ brand, campaign: c })} />
              ))}
          </div>
        ))}
      </div>
      <BrandDialog key={String(adding)} open={adding} onClose={() => setAdding(false)} />
      <CampaignDialog key={dialog === null ? 'none' : `${dialog.brand.id}:${dialog.campaign?.id ?? 'new'}`} brand={dialog?.brand ?? null} campaign={dialog?.campaign ?? null} onClose={() => setDialog(null)} />
    </SettingsCard>
  );
}

function PortDialog({ open, onClose }: { open: boolean; onClose: () => void }) {
  const { t } = useApp();
  const { change } = useSettingsChange();
  type Letter = { fileName: string; contentType: string; contentBase64: string };
  const draft = useDraft<{ numbers: string; carrier: string; account: string; pin: string; authorised: string; address: AddressDraft; letter: Letter | null }>('port:new');
  const was = draft.start;
  const [numbers, setNumbers] = useState(was?.numbers ?? '');
  const example = useExamplePhone();
  const [carrier, setCarrier] = useState(was?.carrier ?? '');
  const [account, setAccount] = useState(was?.account ?? '');
  const [pin, setPin] = useState(was?.pin ?? '');
  const [authorised, setAuthorised] = useState(was?.authorised ?? '');
  const noAddress = useNoAddress();
  const [address, setAddress] = useState<AddressDraft>(was?.address ?? noAddress);
  const [letter, setLetter] = useState<Letter | null>(was?.letter ?? null);
  const [problem, setProblem] = useState<string | null>(null);
  useEffect(() => {
    if (open) draft.keep({ numbers, carrier, account, pin, authorised, address, letter });
  }, [open, numbers, carrier, account, pin, authorised, address, letter]);
  const list = numbers.split(/[\s,;]+/).map((n) => n.trim()).filter(Boolean);
  const postal = addressOf(address);
  const ready = list.length > 0 && carrier.trim() && account.trim() && authorised.trim() && postal !== null && letter !== null;
  const pick = (file: File | undefined) => {
    if (!file) return setLetter(null);
    void base64Of(file).then((contentBase64) => setLetter({ fileName: file.name, contentType: file.type || 'application/pdf', contentBase64 }));
  };
  const save = async () => {
    if (postal === null) return;
    setProblem(null);
    const done = await change({
      tool: 'phone-ports.create',
      input: {
        numbers: list,
        carrier: carrier.trim(),
        accountNumber: account.trim(),
        ...(pin.trim() ? { accountPin: pin.trim() } : {}),
        authorisedName: authorised.trim(),
        address: postal,
        ...(letter ? { authorisation: letter } : {}),
      },
      done: () => t('messaging.phone.portSubmitted'),
      refresh: ['phone-ports.list'],
      onError: (error) => {
        setProblem(error.message);
        return true;
      },
    });
    if (!done.ok) return;
    draft.clear();
    onClose();
  };
  const field = (id: string, label: MessageKey, value: string, set: (v: string) => void) => (
    <FieldRow label={t(label)} htmlFor={id}>
      <Input id={id} value={value} onChange={(e) => set(e.target.value)} />
    </FieldRow>
  );
  return (
    <Dialog open={open} onOpenChange={(next) => (next ? undefined : onClose())}>
      <DialogContent title={t('messaging.phone.addPort')} description={t('messaging.phone.portHint')} closeLabel={t('shell.close')}>
        <div className="flex flex-col gap-3">
          <FieldRow label={t('messaging.phone.portNumbers')} htmlFor="port-numbers">
            <Textarea id="port-numbers" value={numbers} onChange={(e) => setNumbers(e.target.value)} className="min-h-16 font-mono" placeholder={example} />
          </FieldRow>
          {field('port-carrier', 'messaging.phone.carrier', carrier, setCarrier)}
          {field('port-account', 'messaging.phone.accountNumber', account, setAccount)}
          {field('port-pin', 'messaging.phone.accountPin', pin, setPin)}
          {field('port-name', 'messaging.phone.authorisedName', authorised, setAuthorised)}
          <AddressFields id="port-address" label={t('messaging.phone.serviceAddress')} value={address} onChange={setAddress} />
          <FieldRow label={t('messaging.phone.letter')} htmlFor="port-letter">
            <Input id="port-letter" type="file" accept="application/pdf,image/png,image/jpeg" onChange={(e) => pick(e.target.files?.[0])} data-testid="port-letter" />
          </FieldRow>
          {problem ? <Notice tone="danger" title={t('messaging.phone.refused')} description={<ProviderText message={problem} />} /> : null}
          <div className="flex justify-end gap-2">
            <Button variant="ghost" onClick={onClose}>
              {t('records.cancel')}
            </Button>
            <Button variant="primary" disabled={!ready} onClick={() => void save()} data-testid="port-save">
              {t('messaging.phone.submit')}
            </Button>
          </div>
        </div>
      </DialogContent>
    </Dialog>
  );
}

function Ports({ readOnly }: { readOnly: boolean }) {
  const { t, format } = useApp();
  const list = useToolQuery('phone-ports.list', { limit: 100 });
  const [adding, setAdding] = useState(false);
  const rows = list.data?.ports ?? [];
  return (
    <SettingsCard
      title={t('messaging.phone.ports')}
      data-testid="phone-ports"
      aside={
        <Button size="sm" disabled={readOnly} onClick={() => setAdding(true)} data-testid="port-add">
          <Icon icon={Plus} size="sm" />
          {t('messaging.phone.addPort')}
        </Button>
      }
    >
      {list.error ? (
        <div className="px-6 py-4">
          <ReadError error={list.error} onRetry={() => void list.refresh()} />
        </div>
      ) : null}
      {list.data && rows.length === 0 ? <p className="px-6 py-4 text-small text-text-muted">{t('messaging.phone.noPorts')}</p> : null}
      {rows.length ? (
        <Table aria-label={t('messaging.phone.ports')}>
          <TableHeader>
            <TableRow>
              <TableHead className="ps-6">{t('messaging.phone.portNumbers')}</TableHead>
              <TableHead>{t('messaging.phone.state')}</TableHead>
              <TableHead className="pe-6">{t('messaging.phone.submitted')}</TableHead>
            </TableRow>
          </TableHeader>
          <TableBody>
            {rows.map((p) => (
              <TableRow key={p.id} data-testid="phone-port">
                <TableCell className="ps-6">
                  <Mono className="text-mono-meta text-text">{p.numbers.map((n) => displayPhone(n)).join(', ')}</Mono>
                </TableCell>
                <TableCell>
                  <StatusBadge status={p.status} />
                  {p.rejectionReason ? <span className="block text-caption text-danger"><ProviderText message={p.rejectionReason} /></span> : null}
                </TableCell>
                <TableCell className="pe-6">
                  <Mono className="text-mono-meta text-text-secondary">{format.date(new Date(p.submittedAt))}</Mono>
                </TableCell>
              </TableRow>
            ))}
          </TableBody>
        </Table>
      ) : null}
      <PortDialog key={String(adding)} open={adding} onClose={() => setAdding(false)} />
    </SettingsCard>
  );
}

export function PhoneRegistrationSection() {
  const { t } = useApp();
  const { refused } = useSettingsAccess();
  const readOnly = refused !== null;
  return (
    <SettingsSection data-testid="settings-phone-registration">
      <SectionHeader title={t('settings.section.phone-registration')} />
      <ReadOnlyNotice />
      <Registration readOnly={readOnly} />
      <TollFreeVerification readOnly={readOnly} />
      <Bundles readOnly={readOnly} />
      <Ports readOnly={readOnly} />
    </SettingsSection>
  );
}

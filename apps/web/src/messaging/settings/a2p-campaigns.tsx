// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { Button, Checkbox, Dialog, DialogContent, FieldRow, Icon, Input, Notice, Select, SelectContent, SelectItem, SelectTrigger, SelectValue, Sheet, SheetContent, Switch, Textarea, cn } from '@mados/ui';
import { Trash2 } from 'lucide-react';
import { useEffect, useMemo, useRef, useState, type ReactNode } from 'react';
import { useApi, useToolQuery } from '../../api/api-context.tsx';
import { useAllowed } from '../../api/boot.ts';
import type { ToolInput, ToolOutput } from '../../api/tools.generated.ts';
import { useApp } from '../../app-context.tsx';
import type { MessageKey } from '../../i18n/translator.ts';
import { useSettingsChange } from '../../settings/access.tsx';
import { useIntent } from '../../shared/act.tsx';
import { useToast } from '../../shell/toasts.tsx';
import { DetailList, DetailRow } from '../../money/payments/list-parts.tsx';
import { DetailText } from './details.tsx';
import { StatusBadge } from './phone-status.tsx';
import { displayPhone } from '@mados/shared/phone';
import { ProviderText } from '../../shared/provider-text.tsx';
import { splitDetails, withDetails } from '@mados/shared';
import { useDraft } from '../../shared/drafts.ts';
import { errorOf } from '../../api/tools.ts';

export type Campaign = ToolOutput<'a2p-campaigns.list'>['campaigns'][number];
type UseCaseName = NonNullable<ToolInput<'a2p-campaigns.create'>['useCase']>;

export const useCaseText = (useCase: string): MessageKey => `messaging.phone.useCase.${useCase}` as MessageKey;

function partText(t: ReturnType<typeof useApp>['t'], field: string): string {
  const sample = /^samples\.(\d+)$/.exec(field);
  if (sample) return t('messaging.phone.part.sample', { number: String(Number(sample[1]) + 1) });
  const known: Record<string, MessageKey> = {
    description: 'messaging.phone.description',
    samples: 'messaging.phone.samples',
    optIn: 'messaging.phone.optIn',
    optOutReply: 'messaging.phone.optOutReply',
    helpReply: 'messaging.phone.helpReply',
    privacyPolicyUrl: 'messaging.phone.privacyPolicyUrl',
    termsUrl: 'messaging.phone.termsUrl',
    useCase: 'messaging.phone.useCase',
    optInKeywords: 'messaging.phone.optInKeywords',
    optInMessage: 'messaging.phone.optInMessage',
  };
  const key = known[field];
  return key === undefined ? field : t(key);
}

type Fee = { amountMicros: number; currency: string } | null;

const room = (c: Campaign): boolean => c.maxNumbers === null || c.numberIds.length < c.maxNumbers;

function feesText(t: ReturnType<typeof useApp>['t'], format: ReturnType<typeof useApp>['format'], check: Fee, month: Fee): string {
  if (check === null || month === null) return t('messaging.phone.campaignCosts.unknown');
  return t('messaging.phone.campaignCosts', { check: format.micros(check.amountMicros, check.currency), month: format.micros(month.amountMicros, month.currency) });
}

const added = (a: Fee, b: Fee): Fee => (a === null || b === null || a.currency !== b.currency ? null : { amountMicros: a.amountMicros + b.amountMicros, currency: a.currency });

const MIXED: Readonly<Partial<Record<string, string>>> = { mixed: 'low-volume-mixed', 'low-volume-mixed': 'mixed' };

export interface CampaignBrand {
  id: string;
  legalName: string;
  status?: string;
  website?: string | null;
  links?: { privacyPolicyUrl: string | null; termsUrl: string | null };
}

interface SitePage {
  name: string;
  url: string;
}

function useSitePages(enabled: boolean): readonly SitePage[] {
  const { allowed } = useAllowed(enabled ? ['sites.projects.list', 'sites.projects.get'] : null);
  const may = enabled && allowed?.has('sites.projects.list') === true && allowed.has('sites.projects.get');
  const list = useToolQuery('sites.projects.list', may ? { status: 'published', limit: 20 } : null);
  const site = list.data?.projects.find((p) => (p.type === 'website' || p.type === 'store') && p.url !== null) ?? null;
  const got = useToolQuery('sites.projects.get', may && site !== null ? { id: site.id } : null).data;
  if (!got?.live || got.live.version !== got.version) return [];
  const base = got.live.url.replace(/\/+$/, '');
  return got.pages.filter((p) => !p.notFound).map((p) => ({ name: p.name, url: `${base}${p.path.startsWith('/') ? p.path : `/${p.path}`}` }));
}

const pageLike = (pages: readonly SitePage[], words: RegExp): string | null => pages.find((p) => words.test(p.name) || words.test(p.url))?.url ?? null;
const PRIVACY_PAGE = /privacy/i;
const TERMS_PAGE = /terms|conditions/i;

const MOST_SAMPLES = 5;
const asSample = (body: string): string => body.replace(/\{\{\s*([\w.-]+)[^}]*\}\}/g, (_, key: string) => `{${key.split('.').at(-1) ?? key}}`).replace(/\s*\n\s*/g, ' ').trim();

function useUsualTexts(enabled: boolean): { reminders: readonly string[]; replies: readonly string[] } | null {
  const { allowed } = useAllowed(enabled ? ['calendars.list', 'conversations.snippets.list'] : null);
  const calendars = useToolQuery('calendars.list', enabled && allowed?.has('calendars.list') ? {} : null);
  const snippets = useToolQuery('conversations.snippets.list', enabled && allowed?.has('conversations.snippets.list') ? {} : null);
  return useMemo(() => {
    if (!allowed || calendars.loading || snippets.loading) return null;
    const texts = (bodies: readonly string[]) => [...new Set(bodies.map(asSample))].filter((body) => body.length >= 20 && body.length <= 1024).slice(0, MOST_SAMPLES - 1);
    return {
      reminders: texts((calendars.data?.calendars ?? []).flatMap((c) => [...c.reminders, ...c.confirmations].filter((m) => m.channel === 'sms').map((m) => m.body))),
      replies: texts((snippets.data?.snippets ?? []).filter((s) => s.subject === null).map((s) => s.body)),
    };
  }, [allowed, calendars.loading, calendars.data, snippets.loading, snippets.data]);
}

export interface TextsDraft {
  useCase: UseCaseName | '';
  description: string;
  samples: string;
  optIn: string;
  optOutReply: string;
  helpReply: string;
  privacy: string;
  terms: string;
  ageGated: boolean;
  directLending: boolean;
  keywords: string;
  optInMessage: string;
}

type Wording = 'description' | 'samples' | 'optOutReply' | 'helpReply';
const NAME = '{business_name}';

interface TextsOf {
  open: boolean;
  brandId: string | null;
  type?: 'standard' | 'low-volume' | 'sole-proprietor';
  businessName?: string;
  campaign: Campaign | null;
  links?: CampaignBrand['links'];
  start: TextsDraft | undefined;
}

export function useTexts({ open, brandId, type, businessName = '', campaign, links, start }: TextsOf) {
  const { t } = useApp();
  const options = useToolQuery('a2p-campaigns.use-cases', !open ? null : brandId !== null ? { brandId } : type ? { type } : null);
  const [value, setValue] = useState<TextsDraft>(
    start ?? {
      useCase: (campaign?.useCase as UseCaseName | undefined) ?? '',
      description: campaign?.description ?? '',
      samples: campaign?.samples.join('\n') ?? '',
      optIn: campaign?.optIn ?? '',
      optOutReply: campaign?.optOutReply ?? '',
      helpReply: campaign?.helpReply ?? '',
      privacy: campaign?.privacyPolicyUrl ?? links?.privacyPolicyUrl ?? '',
      terms: campaign?.termsUrl ?? links?.termsUrl ?? '',
      ageGated: campaign?.ageGated ?? false,
      directLending: campaign?.directLending ?? false,
      keywords: campaign?.optInKeywords.join(', ') ?? '',
      optInMessage: campaign?.optInMessage ?? '',
    },
  );
  const set = (part: Partial<TextsDraft>) => setValue((now) => ({ ...now, ...part }));
  const all = options.data?.useCases ?? [];
  const chosen = all.find((u) => u.useCase === value.useCase) ?? null;
  const put = useRef<Partial<Record<Wording, string>>>({});
  const usual = useUsualTexts(open && campaign === null);
  const [suggested, setSuggested] = useState(campaign !== null || start !== undefined);
  const offered = (name: UseCaseName) => all.some((u) => u.useCase === name && u.offered);
  const likely = usual === null ? null : usual.reminders.length > 0 && offered('appointment-reminders') ? 'appointment-reminders' : usual.replies.length > 0 && offered('customer-care') ? 'customer-care' : null;
  if (likely !== null && value.useCase === '' && !suggested) {
    setSuggested(true);
    set({ useCase: likely });
  }
  const wording = useMemo(() => {
    const first = chosen?.wording ?? null;
    const theirs = value.useCase === 'appointment-reminders' ? usual?.reminders : value.useCase === 'customer-care' ? usual?.replies : undefined;
    return first !== null && theirs?.length ? { ...first, samples: [...theirs, ...first.samples].slice(0, Math.max(theirs.length + 1, 2)) } : first;
  }, [chosen, usual, value.useCase]);
  const name = businessName.trim();
  useEffect(() => {
    if (wording === null) return;
    const named = (text: string | null) => (text ?? '').replaceAll(NAME, name);
    const next: Record<Wording, string> = { description: named(wording.description), samples: named(wording.samples.join('\n')), optOutReply: named(wording.optOutReply), helpReply: named(wording.helpReply) };
    const before = put.current;
    put.current = next;
    setValue((now) => {
      const part = (key: Wording) => (now[key].trim() === '' || now[key] === before[key] ? next[key] : now[key]);
      return { ...now, description: part('description'), samples: part('samples'), optOutReply: part('optOutReply'), helpReply: part('helpReply') };
    });
  }, [wording, name]);
  const pages = useSitePages(open);
  const linked = useRef(false);
  useEffect(() => {
    if (linked.current || pages.length === 0) return;
    linked.current = true;
    const privacyPage = pageLike(pages, PRIVACY_PAGE);
    const termsPage = pageLike(pages, TERMS_PAGE);
    setValue((now) => ({ ...now, privacy: now.privacy.trim() === '' ? (privacyPage ?? '') : now.privacy, terms: now.terms.trim() === '' ? (termsPage ?? '') : now.terms }));
  }, [pages]);
  const missing: MessageKey[] = [];
  if (value.useCase === '') missing.push('messaging.phone.useCase');
  if (value.optIn.trim() === '') missing.push('messaging.phone.optIn');
  if (value.privacy.trim() === '') missing.push('messaging.phone.privacyPolicyUrl');
  if (value.terms.trim() === '') missing.push('messaging.phone.termsUrl');
  return {
    value,
    set,
    options: options.data,
    chosen,
    pages,
    missing: missing.map((key) => t(key)),
    ready: missing.length === 0 && chosen?.offered !== false,
    input: () => ({
      ...(value.useCase === '' ? {} : { useCase: value.useCase }),
      description: value.description.trim(),
      samples: value.samples.split('\n').map((s) => s.trim()).filter(Boolean),
      optIn: value.optIn.trim(),
      optOutReply: value.optOutReply.trim(),
      helpReply: value.helpReply.trim(),
      privacyPolicyUrl: value.privacy.trim(),
      termsUrl: value.terms.trim(),
      ageGated: value.ageGated,
      directLending: value.directLending,
      optInKeywords: value.keywords.split(/[\s,]+/).map((k) => k.trim()).filter(Boolean),
      optInMessage: value.optInMessage.trim(),
      addNumbers: true,
    }),
  };
}

export type Texts = ReturnType<typeof useTexts>;

export function TextsFields({ texts, fixing = false, open = false, businessFee }: { texts: Texts; fixing?: boolean; open?: boolean; businessFee?: Fee }) {
  const { t, format } = useApp();
  const { value, set, chosen, pages } = texts;
  const listed = texts.options?.useCases ?? [];
  const all = listed.filter((u) => u.offered || !listed.some((o) => o.offered && o.useCase === MIXED[u.useCase]));
  const check = texts.options?.vettingFee ?? null;
  const ways = texts.options?.optInWays ?? [];
  const text = (id: string, label: MessageKey, key: 'description' | 'samples' | 'optIn' | 'optOutReply' | 'helpReply' | 'optInMessage', placeholder?: string) => (
    <FieldRow label={t(label)} htmlFor={id}>
      <Textarea id={id} value={value[key]} onChange={(e) => set({ [key]: e.target.value })} className="min-h-16" {...(placeholder === undefined ? {} : { placeholder })} />
    </FieldRow>
  );
  const link = (id: string, label: MessageKey, key: 'privacy' | 'terms') => (
    <FieldRow label={t(label)} htmlFor={id}>
      <div className="flex flex-col gap-1">
        <Input id={id} type="url" inputMode="url" value={value[key]} onChange={(e) => set({ [key]: e.target.value })} placeholder={t('messaging.phone.linkPlaceholder')} />
        {pages.length > 0 ? (
          <Select value="" onValueChange={(v) => set({ [key]: v })}>
            <SelectTrigger className="w-full" aria-label={t('messaging.phone.sitePage', { field: t(label) })} data-testid={`${id}-site`}>
              <SelectValue placeholder={t('messaging.phone.sitePagePlaceholder')} />
            </SelectTrigger>
            <SelectContent>
              {pages.map((p) => (
                <SelectItem key={p.url} value={p.url}>
                  {`${p.name} · ${p.url}`}
                </SelectItem>
              ))}
            </SelectContent>
          </Select>
        ) : null}
      </div>
    </FieldRow>
  );
  const toggle = (id: string, label: MessageKey, key: 'ageGated' | 'directLending') => (
    <label htmlFor={id} className="flex items-center justify-between gap-3 text-body text-text">
      {t(label)}
      <Switch id={id} checked={value[key]} onCheckedChange={(on) => set({ [key]: on })} />
    </label>
  );
  const agree = (words: string, on: boolean) => set({ optIn: (on ? `${value.optIn.trim()} ${words}` : value.optIn.replace(words, '')).replace(/\s+/g, ' ').trim() });
  return (
    <>
      <FieldRow label={t('messaging.phone.useCase')} htmlFor="campaign-use">
        <Select value={value.useCase} onValueChange={(v) => set({ useCase: v as UseCaseName })}>
          <SelectTrigger id="campaign-use">
            <SelectValue placeholder={t('messaging.phone.useCasePlaceholder')} />
          </SelectTrigger>
          <SelectContent>
            {all.map((u) => (
              <SelectItem key={u.useCase} value={u.useCase} disabled={!u.offered}>
                {t(u.useCase === 'low-volume-mixed' && all.some((o) => o.useCase === 'mixed') ? 'messaging.phone.useCase.low-volume-mixed.apart' : useCaseText(u.useCase))}
              </SelectItem>
            ))}
          </SelectContent>
        </Select>
      </FieldRow>
      {chosen ? (
        <div className="flex flex-col gap-1 text-small text-text-muted" data-testid="campaign-use-case">
          {chosen.offered ? <span>{fixing ? t('messaging.phone.refileFee') : feesText(t, format, businessFee === undefined ? check : added(check, businessFee), chosen.monthlyFee)}</span> : <span className="text-danger">{chosen.why}</span>}
          {chosen.maxNumbers === null ? null : <span>{t('messaging.phone.campaignTakes', { count: String(chosen.maxNumbers) })}</span>}
          {chosen.review === 'post-approval' ? <span className="text-warning">{t('messaging.phone.review.post-approval')}</span> : null}
          {chosen.review === 'non-profit' ? <span className="text-warning">{t('messaging.phone.review.non-profit')}</span> : null}
        </div>
      ) : null}
      {all.some((u) => !u.offered) ? (
        <details className="text-small text-text-muted" data-testid="campaign-not-offered">
          <summary className="cursor-pointer">{t('messaging.phone.notOffered')}</summary>
          <ul className="mt-1 flex flex-col gap-1">
            {all
              .filter((u) => !u.offered)
              .map((u) => (
                <li key={u.useCase}>{t('messaging.phone.notOfferedWhy', { name: t(useCaseText(u.useCase)), why: u.why ?? '' })}</li>
              ))}
          </ul>
        </details>
      ) : null}
      {value.useCase === '' ? null : (
        <>
          <fieldset className="flex flex-col" data-testid="campaign-ways">
            <legend className="pb-1 text-body-medium text-text">{t('messaging.phone.ways')}</legend>
            {ways.map((w) => (
              <label key={w.way} htmlFor={`campaign-way-${w.way}`} className="flex min-h-control items-center gap-2 text-body text-text">
                <Checkbox id={`campaign-way-${w.way}`} checked={value.optIn.includes(w.text)} onCheckedChange={(on) => agree(w.text, on === true)} />
                {t(`messaging.phone.way.${w.way}` as MessageKey)}
              </label>
            ))}
          </fieldset>
          {link('campaign-privacy', 'messaging.phone.privacyPolicyUrl', 'privacy')}
          {link('campaign-terms', 'messaging.phone.termsUrl', 'terms')}
          <details open={open || fixing || undefined} data-testid="campaign-wording">
            <summary className="cursor-pointer text-body-medium text-text">{t('messaging.phone.wording')}</summary>
            <div className="flex flex-col gap-3 pt-3">
              {text('campaign-description', 'messaging.phone.description', 'description')}
              {text('campaign-samples', 'messaging.phone.samples', 'samples', t('messaging.phone.samplesPlaceholder'))}
              {text('campaign-optin', 'messaging.phone.optIn', 'optIn')}
              {text('campaign-optout', 'messaging.phone.optOutReply', 'optOutReply')}
              {text('campaign-help', 'messaging.phone.helpReply', 'helpReply')}
              {toggle('campaign-age', 'messaging.phone.ageGated', 'ageGated')}
              {toggle('campaign-lending', 'messaging.phone.directLending', 'directLending')}
              <FieldRow label={t('messaging.phone.optInKeywords')} htmlFor="campaign-keywords">
                <Input id="campaign-keywords" value={value.keywords} onChange={(e) => set({ keywords: e.target.value })} placeholder={t('messaging.phone.optInKeywordsPlaceholder')} />
              </FieldRow>
              {value.keywords.trim() === '' ? null : text('campaign-optin-message', 'messaging.phone.optInMessage', 'optInMessage')}
            </div>
          </details>
          {texts.missing.length === 0 ? null : <p className="text-small text-text-muted" data-testid="campaign-missing">{t('messaging.phone.stillNeeded', { fields: format.list(texts.missing) })}</p>}
        </>
      )}
    </>
  );
}

export function CampaignDialog({ brand, campaign, onClose }: { brand: CampaignBrand | null; campaign: Campaign | null; onClose: () => void }) {
  const { t } = useApp();
  const { change } = useSettingsChange();
  const draft = useDraft<TextsDraft & { pending: { id: string; input: unknown } | null }>(`campaign:${brand?.id ?? ''}:${campaign?.id ?? 'new'}`);
  const texts = useTexts({ open: brand !== null, brandId: brand?.id ?? null, campaign, links: brand?.links, start: draft.start });
  const { value } = texts;
  const [problem, setProblem] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);
  const intent = useIntent(draft.start?.pending ?? null);
  const keep = () => {
    if (brand !== null) draft.keep({ ...value, pending: intent.pending() });
  };
  useEffect(keep, [brand, value]);
  const save = async (submit: boolean) => {
    if (!brand || busy) return;
    setBusy(true);
    setProblem(null);
    const options = {
      done: (c: { status: string }) => t(!submit ? 'messaging.phone.campaignDrafted' : c.status === 'draft' ? 'messaging.phone.campaignWaits' : 'messaging.phone.campaignSubmitted'),
      refresh: ['a2p-campaigns.list'] as const,
      onError: (error: { message: string }) => {
        setProblem(error.message);
        return true;
      },
      intent,
    };
    const result =
      campaign === null
        ? await change({ tool: 'a2p-campaigns.create', input: { brandId: brand.id, ...texts.input(), submit } satisfies ToolInput<'a2p-campaigns.create'>, ...options })
        : await change({ tool: 'a2p-campaigns.update', input: { id: campaign.id, ...texts.input(), submit } satisfies ToolInput<'a2p-campaigns.update'>, ...options });
    setBusy(false);
    if (!result.ok) {
      keep();
      return;
    }
    draft.clear();
    onClose();
  };
  const fixing = campaign?.status === 'rejected';
  return (
    <Dialog open={brand !== null} onOpenChange={(next) => (next ? undefined : onClose())}>
      <DialogContent
        title={t('messaging.phone.yourTexts')}
        closeLabel={t('shell.close')}
        data-testid="campaign-dialog"
      >
        <div className="flex flex-col gap-3">
          {campaign && (fixing || campaign.rejectionReason) ? <Problems campaign={campaign} /> : null}
          {texts.options?.soleProprietor ? <Notice tone="info" title={t('messaging.phone.soleProprietorCampaign')} /> : null}
          <TextsFields texts={texts} fixing={fixing} open={problem !== null || campaign?.rejectionReason != null} />
          {problem ? <Notice tone="danger" title={t('messaging.phone.refused')} description={<ProviderText message={problem} />} /> : null}
          <div className="flex flex-wrap justify-end gap-2">
            <Button variant="ghost" onClick={onClose}>
              {t('records.cancel')}
            </Button>
            {campaign === null || campaign.status === 'draft' ? (
              <Button variant="secondary" disabled={busy || value.useCase === ''} onClick={() => void save(false)} data-testid="campaign-draft">
                {t('messaging.phone.saveDraft')}
              </Button>
            ) : null}
            <Button variant="primary" disabled={!texts.ready || busy} onClick={() => void save(true)} data-testid="campaign-save">
              {t(fixing ? 'messaging.phone.resubmit' : 'messaging.phone.submit')}
            </Button>
          </div>
        </div>
      </DialogContent>
    </Dialog>
  );
}

function Problems({ campaign }: { campaign: Campaign }) {
  const { t } = useApp();
  if (campaign.problems.length === 0) return campaign.rejectionReason ? <span className="text-small text-danger"><ProviderText message={campaign.rejectionReason} /></span> : null;
  return (
    <ul className="flex flex-col gap-1" data-testid="campaign-problems">
      {campaign.problems.map((p, i) => (
        <li key={`${p.errorCode ?? ''}-${i}`} className="text-small text-danger">
          {p.fields.length ? t('messaging.phone.problemIn', { parts: p.fields.map((f) => partText(t, f)).join(', '), problem: p.description }) : p.description}
        </li>
      ))}
    </ul>
  );
}

function Limits({ campaign }: { campaign: Campaign }) {
  const { t, format } = useApp();
  if (campaign.limits.length === 0) return null;
  return (
    <ul className="flex flex-col gap-1" data-testid="campaign-limits">
      {campaign.limits.map((l) => {
        const parts: string[] = [];
        if (l.perSecond !== null) parts.push(t('messaging.phone.limit.perSecond', { count: format.number(l.perSecond) }));
        if (l.perMinute !== null) parts.push(t('messaging.phone.limit.perMinute', { count: format.number(l.perMinute) }));
        if (l.perDay !== null) parts.push(t(l.shared ? 'messaging.phone.limit.perDayShared' : 'messaging.phone.limit.perDay', { count: format.number(l.perDay) }));
        return parts.length === 0 ? null : (
          <li key={l.carrier} className="text-small text-text-muted">
            {t('messaging.phone.limit.line', { carrier: l.carrier, limits: parts.join('; ') })}
          </li>
        );
      })}
    </ul>
  );
}

function CampaignSheet({ campaign: c, texting, readOnly, open, onClose }: { campaign: Campaign; texting: readonly TextingNumber[]; readOnly: boolean; open: boolean; onClose: () => void }) {
  const { t, format } = useApp();
  const [deleting, setDeleting] = useState(false);
  const yesNo = (value: boolean) => t(value ? 'messaging.phone.detail.yes' : 'messaging.phone.detail.no');
  return (
    <Sheet open={open} onOpenChange={(next) => (next ? null : onClose())}>
      <SheetContent title={t(useCaseText(c.useCase))} description={numbersText(t, c)} closeLabel={t('shell.close')} className="md:w-120" data-testid="campaign-details">
        {open ? (
          <div className="flex flex-col gap-6">
            <div className="flex flex-col gap-3">
              <span data-testid="campaign-details-status">
                <StatusBadge status={c.filesItself ? 'waiting' : c.status} />
              </span>
              {c.status === 'rejected' ? <Problems campaign={c} /> : null}
              {c.status === 'suspended' ? <Notice tone="danger" title={c.rejectionReason ? <ProviderText message={c.rejectionReason} /> : t('messaging.phone.suspendedHint')} /> : null}
              {c.status === 'expired' ? <Notice tone="warning" title={t('messaging.phone.expiredHint')} /> : null}
              {c.fees.month === null ? null : (
                <span className="text-small text-text-muted" data-testid="campaign-fees">
                  {t(c.status === 'approved' ? 'messaging.phone.campaignMonthly' : 'messaging.phone.campaignMonthly.once', { month: format.micros(c.fees.month.amountMicros, c.fees.month.currency) })}
                </span>
              )}
              {c.status === 'approved' ? <Limits campaign={c} /> : null}
              {c.status === 'approved' && room(c) ? <AddNumbers campaign={c} numbers={texting.filter((n) => !c.numberIds.includes(n.id))} readOnly={readOnly} /> : null}
            </div>
            <DetailList title={t('messaging.phone.detail.filed')}>
              <DetailRow label={t('messaging.phone.useCase')}>{t(useCaseText(c.useCase))}</DetailRow>
              {c.description === '' ? null : <DetailText label={t('messaging.phone.description')}>{c.description}</DetailText>}
              {c.samples.map((sample, i) => (
                <DetailText key={i} label={t('messaging.phone.part.sample', { number: String(i + 1) })} testId="campaign-details-sample">
                  {sample}
                </DetailText>
              ))}
              {c.optIn === '' ? null : <DetailText label={t('messaging.phone.optIn')}>{c.optIn}</DetailText>}
              {c.optOutReply === '' ? null : <DetailText label={t('messaging.phone.optOutReply')}>{c.optOutReply}</DetailText>}
              {c.helpReply === '' ? null : <DetailText label={t('messaging.phone.helpReply')}>{c.helpReply}</DetailText>}
              {c.privacyPolicyUrl === null ? null : (
                <DetailText label={t('messaging.phone.privacyPolicyUrl')}>
                  <span className="wrap-anywhere">{c.privacyPolicyUrl}</span>
                </DetailText>
              )}
              {c.termsUrl === null ? null : (
                <DetailText label={t('messaging.phone.termsUrl')}>
                  <span className="wrap-anywhere">{c.termsUrl}</span>
                </DetailText>
              )}
              <DetailText label={t('messaging.phone.ageGated')}>{yesNo(c.ageGated)}</DetailText>
              <DetailText label={t('messaging.phone.directLending')}>{yesNo(c.directLending)}</DetailText>
              {c.optInKeywords.length === 0 ? null : <DetailText label={t('messaging.phone.detail.optInKeywords')}>{c.optInKeywords.join(', ')}</DetailText>}
              {c.optInMessage === null ? null : <DetailText label={t('messaging.phone.optInMessage')}>{c.optInMessage}</DetailText>}
            </DetailList>
            {c.status === 'suspended' ? null : (
              <Button size="sm" variant="ghost" className="self-start" disabled={readOnly} onClick={() => setDeleting(true)} data-testid="campaign-delete">
                <Icon icon={Trash2} size="sm" />
                {t('messaging.phone.deleteCampaign')}
              </Button>
            )}
            <DeleteCampaign campaign={c} open={deleting} onClose={() => setDeleting(false)} />
          </div>
        ) : null}
      </SheetContent>
    </Sheet>
  );
}

type TextingNumber = { id: string; number: string };

const numbersText = (t: ReturnType<typeof useApp>['t'], c: Campaign): string =>
  c.maxNumbers === null ? t('messaging.phone.campaignNumbers', { count: String(c.numberIds.length) }) : t('messaging.phone.campaignNumbersOf', { count: String(c.numberIds.length), most: String(c.maxNumbers) });

export const isSettled = (c: Campaign, unlinked: readonly TextingNumber[]): boolean => c.status === 'approved' && c.numberRegistrations.every((r) => r.status === 'registered') && (unlinked.length === 0 || !room(c));

function AddNumbers({ campaign: c, numbers, readOnly }: { campaign: Campaign; numbers: readonly TextingNumber[]; readOnly: boolean }) {
  const { t } = useApp();
  const { change } = useSettingsChange();
  if (numbers.length === 0) return null;
  return (
    <span className="flex flex-wrap gap-2">
      {numbers.map((n) => (
        <Button
          key={n.id}
          size="sm"
          disabled={readOnly}
          onClick={() => void change({ tool: 'phone-numbers.link-campaign', input: { id: n.id, campaignId: c.id }, done: () => t('messaging.phone.linked', { number: displayPhone(n.number) }), refresh: ['a2p-campaigns.list', 'phone-numbers.list'] })}
        >
          {t('messaging.phone.link', { number: displayPhone(n.number) })}
        </Button>
      ))}
    </span>
  );
}

function CampaignName({ campaign: c, texting, readOnly, className, children }: { campaign: Campaign; texting: readonly TextingNumber[]; readOnly: boolean; className: string; children: ReactNode }) {
  const [showing, setShowing] = useState(false);
  return (
    <>
      <button type="button" aria-haspopup="dialog" className={cn('rounded-sm text-start underline-offset-2 hover:underline focus-visible:underline', className)} onClick={() => setShowing(true)} data-testid="campaign-open">
        {children}
      </button>
      <CampaignSheet campaign={c} texting={texting} readOnly={readOnly} open={showing} onClose={() => setShowing(false)} />
    </>
  );
}

export function SettledCampaign({ campaign: c, texting, readOnly }: { campaign: Campaign; texting: readonly TextingNumber[]; readOnly: boolean }) {
  const { t } = useApp();
  return (
    <span data-testid="a2p-campaign" data-status={c.status}>
      <CampaignName campaign={c} texting={texting} readOnly={readOnly} className="text-small text-text-muted">
        {t('messaging.phone.settled', { use: t(useCaseText(c.useCase)), numbers: t('messaging.phone.campaignNumbers', { count: String(c.numberIds.length) }) })}
      </CampaignName>
    </span>
  );
}

function refusalOf(t: ReturnType<typeof useApp>['t'], format: ReturnType<typeof useApp>['format'], c: Campaign): string {
  if (c.problems.length === 0) return c.rejectionReason ?? t('messaging.phone.campaignRefused');
  const parts = [...new Set(c.problems.flatMap((p) => p.fields).map((f) => partText(t, f)))];
  const theirs = c.problems.map((p) => p.description).join(' ');
  return withDetails(parts.length === 0 ? t('messaging.phone.campaignRefused') : t('messaging.phone.campaignRefusedAt', { parts: format.list(parts) }), theirs);
}

export function CampaignRow({ campaign, texting, unlinked, readOnly, onCorrect, onAgain }: { campaign: Campaign; texting: readonly TextingNumber[]; unlinked: readonly TextingNumber[]; readOnly: boolean; onCorrect: () => void; onAgain: () => void }) {
  const { t, format } = useApp();
  const c = campaign;
  const failed = c.numberRegistrations.filter((r) => r.status === 'failed');
  const waiting = c.status === 'approved' ? texting.filter((n) => (room(c) && unlinked.includes(n)) || failed.some((r) => r.numberId === n.id)) : [];
  const said =
    c.status === 'rejected'
      ? { text: refusalOf(t, format, c), danger: true }
      : c.status === 'suspended'
        ? { text: c.rejectionReason ?? t('messaging.phone.suspendedHint'), danger: true }
        : c.status === 'expired'
          ? { text: t('messaging.phone.expiredHint'), danger: true }
          : c.status === 'draft' && c.rejectionReason
            ? { text: c.rejectionReason, danger: true }
            : c.status === 'pending'
              ? { text: t('messaging.phone.next.campaignReview'), danger: false }
              : null;
  const button = c.status === 'rejected' ? 'messaging.phone.brand.fix' : c.status === 'draft' ? 'messaging.phone.finishRegistration' : c.status === 'expired' ? 'messaging.phone.registerAgain' : null;
  return (
    <div className="flex flex-col gap-2" data-testid="a2p-campaign" data-status={c.status}>
      <div className="flex flex-wrap items-center gap-2">
        <CampaignName campaign={c} texting={texting} readOnly={readOnly} className="text-body-medium text-text">
          {t(useCaseText(c.useCase))}
        </CampaignName>
        <StatusBadge status={c.status} />
      </div>
      {said === null ? null : (
        <span className={cn('text-small', said.danger ? 'text-danger' : 'text-text-secondary')} data-testid="campaign-said">
          <ProviderText message={said.text} />
        </span>
      )}
      {c.numberRegistrations
        .filter((r) => r.status !== 'registered')
        .map((r) => {
          const number = displayPhone(texting.find((n) => n.id === r.numberId)?.number ?? '');
          return (
            <span key={r.numberId} className={cn('text-small', r.status === 'failed' ? 'text-danger' : 'text-text-secondary')} data-testid="campaign-registration" data-status={r.status}>
              {r.status === 'failed' ? (
                <ProviderText message={withDetails(t('messaging.phone.registrationFailed', { number, reason: splitDetails(r.reason ?? '').plain }), splitDetails(r.reason ?? '').details)} />
              ) : (
                t('messaging.phone.registering', { number })
              )}
            </span>
          );
        })}
      <AddNumbers campaign={c} numbers={waiting} readOnly={readOnly} />
      {button === null ? null : (
        <Button size="sm" className="self-start" disabled={readOnly} onClick={c.status === 'expired' ? onAgain : onCorrect} data-testid={c.status === 'expired' ? 'campaign-again' : 'campaign-correct'}>
          {t(button)}
        </Button>
      )}
    </div>
  );
}

function DeleteCampaign({ campaign, open, onClose }: { campaign: Campaign; open: boolean; onClose: () => void }) {
  const { t, format } = useApp();
  const api = useApi();
  const toast = useToast();
  const [busy, setBusy] = useState(false);
  const [problem, setProblem] = useState<string | null>(null);
  const filed = campaign.status !== 'draft';
  const remove = async () => {
    setBusy(true);
    setProblem(null);
    try {
      await api.change('a2p-campaigns.delete', { id: campaign.id });
      api.cache.invalidate('a2p-campaigns.list', 'phone-numbers.list');
      toast({ message: t('messaging.phone.campaignDeleted') });
      onClose();
    } catch (error) {
      setProblem(errorOf(error).message);
    } finally {
      setBusy(false);
    }
  };
  return (
    <Dialog open={open} onOpenChange={(next) => (next ? undefined : onClose())}>
      <DialogContent title={t('messaging.phone.deleteCampaignTitle')} description={t(useCaseText(campaign.useCase))} closeLabel={t('shell.close')} data-testid="campaign-delete-dialog">
        <div className="flex flex-col gap-3">
          <p className="text-body text-text">
            {!filed
              ? t('messaging.phone.deleteCampaignDraft')
              : campaign.numberIds.length === 0
                ? campaign.fees.month === null
                  ? t('messaging.phone.deleteCampaignEmpty.unknown')
                  : t('messaging.phone.deleteCampaignEmpty', { month: format.micros(campaign.fees.month.amountMicros, campaign.fees.month.currency) })
                : campaign.fees.month === null
                  ? t('messaging.phone.deleteCampaignFiled.unknown', { count: String(campaign.numberIds.length) })
                  : t('messaging.phone.deleteCampaignFiled', { month: format.micros(campaign.fees.month.amountMicros, campaign.fees.month.currency), count: String(campaign.numberIds.length) })}
          </p>
          <p className="text-small text-text-muted">{t('messaging.phone.deleteCampaignForever')}</p>
          {problem ? <Notice tone="danger" title={t('messaging.phone.notDeleted')} description={<ProviderText message={problem} />} /> : null}
          <div className="flex justify-end gap-2">
            <Button variant="ghost" onClick={onClose}>
              {t('messaging.phone.keepCampaign')}
            </Button>
            <Button variant="danger" disabled={busy} onClick={() => void remove()} data-testid="campaign-delete-confirm">
              {t('messaging.phone.deleteCampaign')}
            </Button>
          </div>
        </div>
      </DialogContent>
    </Dialog>
  );
}

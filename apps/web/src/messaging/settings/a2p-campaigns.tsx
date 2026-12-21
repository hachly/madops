// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { Button, Dialog, DialogContent, FieldRow, Icon, Input, Notice, Select, SelectContent, SelectItem, SelectTrigger, SelectValue, Sheet, SheetContent, Switch, Textarea } from '@mados/ui';
import { Pencil, Trash2 } from 'lucide-react';
import { useEffect, useRef, useState } from 'react';
import { useApi, useToolQuery } from '../../api/api-context.tsx';
import { useAllowed } from '../../api/boot.ts';
import type { ToolInput, ToolOutput } from '../../api/tools.generated.ts';
import { useApp } from '../../app-context.tsx';
import type { MessageKey } from '../../i18n/translator.ts';
import { asToolError, useSettingsChange } from '../../settings/access.tsx';
import { useIntent } from '../../shared/act.tsx';
import { useToast } from '../../shell/toasts.tsx';
import { DetailList, DetailRow } from '../../money/payments/list-parts.tsx';
import { DetailText } from './details.tsx';
import { StatusBadge } from './phone-status.tsx';
import { displayPhone } from '@mados/shared/phone';
import { ProviderText } from '../../shared/provider-text.tsx';
import { splitDetails, withDetails } from '@mados/shared';
import { useDraft } from '../../shared/drafts.ts';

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

function feesText(t: ReturnType<typeof useApp>['t'], format: ReturnType<typeof useApp>['format'], vetting: Fee, month: Fee, key: 'messaging.phone.campaignCosts' | 'messaging.phone.campaignFeeLine'): string {
  if (vetting === null || month === null) return t(`${key}.unknown`);
  return t(key, { vetting: format.micros(vetting.amountMicros, vetting.currency), month: format.micros(month.amountMicros, month.currency) });
}

export interface CampaignBrand {
  id: string;
  legalName: string;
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

interface CampaignDraft {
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
  pending: { id: string; input: unknown } | null;
}

export function CampaignDialog({ brand, campaign, onClose }: { brand: CampaignBrand | null; campaign: Campaign | null; onClose: () => void }) {
  const { t, format } = useApp();
  const { change } = useSettingsChange();
  const options = useToolQuery('a2p-campaigns.use-cases', brand ? { brandId: brand.id } : null);
  const draft = useDraft<CampaignDraft>(`campaign:${brand?.id ?? ''}:${campaign?.id ?? 'new'}`);
  const was = draft.start;
  const [useCase, setUseCase] = useState<UseCaseName | ''>(was?.useCase ?? (campaign?.useCase as UseCaseName | undefined) ?? '');
  const [description, setDescription] = useState(was?.description ?? campaign?.description ?? '');
  const [samples, setSamples] = useState(was?.samples ?? campaign?.samples.join('\n') ?? '');
  const [optIn, setOptIn] = useState(was?.optIn ?? campaign?.optIn ?? '');
  const [optOutReply, setOptOutReply] = useState(was?.optOutReply ?? campaign?.optOutReply ?? '');
  const [helpReply, setHelpReply] = useState(was?.helpReply ?? campaign?.helpReply ?? '');
  const [privacy, setPrivacy] = useState(was?.privacy ?? campaign?.privacyPolicyUrl ?? brand?.links?.privacyPolicyUrl ?? '');
  const [terms, setTerms] = useState(was?.terms ?? campaign?.termsUrl ?? brand?.links?.termsUrl ?? '');
  const [ageGated, setAgeGated] = useState(was?.ageGated ?? campaign?.ageGated ?? false);
  const [directLending, setDirectLending] = useState(was?.directLending ?? campaign?.directLending ?? false);
  const [keywords, setKeywords] = useState(was?.keywords ?? campaign?.optInKeywords.join(', ') ?? '');
  const [optInMessage, setOptInMessage] = useState(was?.optInMessage ?? campaign?.optInMessage ?? '');
  const [problem, setProblem] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);
  const intent = useIntent(was?.pending ?? null);
  const keep = () => {
    if (brand !== null) draft.keep({ useCase, description, samples, optIn, optOutReply, helpReply, privacy, terms, ageGated, directLending, keywords, optInMessage, pending: intent.pending() });
  };
  useEffect(keep, [brand, useCase, description, samples, optIn, optOutReply, helpReply, privacy, terms, ageGated, directLending, keywords, optInMessage]);
  const all = options.data?.useCases ?? [];
  const chosen = all.find((u) => u.useCase === useCase) ?? null;
  const started = chosen?.starter === true && campaign === null;
  const put = useRef<Partial<Record<'description' | 'samples' | 'optIn' | 'optOutReply' | 'helpReply', string>>>({});
  const wording = chosen?.wording ?? null;
  useEffect(() => {
    if (campaign !== null || wording === null) return;
    const next = { description: wording.description ?? '', samples: wording.samples.join('\n'), optIn: wording.optIn ?? '', optOutReply: wording.optOutReply, helpReply: wording.helpReply };
    const swap = (part: keyof typeof next, set: (f: (now: string) => string) => void) => {
      const before = put.current[part];
      set((now) => (now.trim() === '' || now === before ? next[part] : now));
      put.current[part] = next[part];
    };
    swap('description', setDescription);
    swap('samples', setSamples);
    swap('optIn', setOptIn);
    swap('optOutReply', setOptOutReply);
    swap('helpReply', setHelpReply);
  }, [campaign, wording]);
  const pages = useSitePages(brand !== null);
  const linked = useRef(false);
  useEffect(() => {
    if (linked.current || pages.length === 0) return;
    linked.current = true;
    const privacyPage = pageLike(pages, PRIVACY_PAGE);
    const termsPage = pageLike(pages, TERMS_PAGE);
    if (privacyPage !== null) setPrivacy((now) => (now.trim() === '' ? privacyPage : now));
    if (termsPage !== null) setTerms((now) => (now.trim() === '' ? termsPage : now));
  }, [pages]);
  const save = async (submit: boolean) => {
    if (!brand || useCase === '' || busy) return;
    setBusy(true);
    setProblem(null);
    const wording = {
      useCase,
      ...(description.trim() ? { description: description.trim() } : {}),
      ...(samples.trim() ? { samples: samples.split('\n').map((s) => s.trim()).filter(Boolean) } : {}),
      ...(optIn.trim() ? { optIn: optIn.trim() } : {}),
      ...(optOutReply.trim() ? { optOutReply: optOutReply.trim() } : {}),
      ...(helpReply.trim() ? { helpReply: helpReply.trim() } : {}),
      ...(privacy.trim() ? { privacyPolicyUrl: privacy.trim() } : {}),
      ...(terms.trim() ? { termsUrl: terms.trim() } : {}),
      ageGated,
      directLending,
      optInKeywords: keywords.split(/[\s,]+/).map((k) => k.trim()).filter(Boolean),
      ...(optInMessage.trim() ? { optInMessage: optInMessage.trim() } : {}),
      submit,
    };
    const onError = (error: { message: string }) => {
      setProblem(error.message);
      return true;
    };
    const done = () => t(submit ? 'messaging.phone.campaignSubmitted' : 'messaging.phone.campaignDrafted');
    const refresh = ['a2p-campaigns.list'];
    const result =
      campaign === null
        ? await change({ tool: 'a2p-campaigns.create', input: { brandId: brand.id, ...(started ? { starter: useCase } : {}), ...wording } satisfies ToolInput<'a2p-campaigns.create'>, done, refresh, onError, intent })
        : await change({ tool: 'a2p-campaigns.update', input: { id: campaign.id, ...wording } satisfies ToolInput<'a2p-campaigns.update'>, done, refresh, onError, intent });
    setBusy(false);
    if (!result.ok) {
      keep();
      return;
    }
    draft.clear();
    onClose();
  };
  const text = (id: string, label: MessageKey, value: string, set: (v: string) => void, placeholder?: string) => (
    <FieldRow label={t(label)} htmlFor={id}>
      <Textarea id={id} value={value} onChange={(e) => set(e.target.value)} className="min-h-16" {...(placeholder === undefined ? {} : { placeholder })} />
    </FieldRow>
  );
  const link = (id: string, label: MessageKey, value: string, set: (v: string) => void) => (
    <FieldRow label={t(label)} htmlFor={id}>
      <div className="flex flex-col gap-1">
        <Input id={id} type="url" inputMode="url" value={value} onChange={(e) => set(e.target.value)} placeholder={t('messaging.phone.linkPlaceholder')} />
        {pages.length > 0 ? (
          <Select value="" onValueChange={set}>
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
  const toggle = (id: string, label: MessageKey, value: boolean, set: (v: boolean) => void) => (
    <label htmlFor={id} className="flex items-center justify-between gap-3 text-body text-text">
      {t(label)}
      <Switch id={id} checked={value} onCheckedChange={set} />
    </label>
  );
  const ready = useCase !== '' && chosen?.offered !== false && privacy.trim() !== '' && terms.trim() !== '';
  const fixing = campaign?.status === 'rejected';
  return (
    <Dialog open={brand !== null} onOpenChange={(next) => (next ? undefined : onClose())}>
      <DialogContent
        title={t(campaign === null ? 'messaging.phone.addCampaign' : 'messaging.phone.correctCampaign')}
        closeLabel={t('shell.close')}
        data-testid="campaign-dialog"
      >
        <div className="flex flex-col gap-3">
          {fixing && campaign ? <Problems campaign={campaign} /> : null}
          {options.data?.soleProprietor ? <Notice tone="info" title={t('messaging.phone.soleProprietorCampaign')} /> : null}
          <FieldRow label={t('messaging.phone.useCase')} htmlFor="campaign-use">
            <Select value={useCase} onValueChange={(v) => setUseCase(v as UseCaseName)}>
              <SelectTrigger id="campaign-use">
                <SelectValue placeholder={t('messaging.phone.useCasePlaceholder')} />
              </SelectTrigger>
              <SelectContent>
                {all.map((u) => (
                  <SelectItem key={u.useCase} value={u.useCase} disabled={!u.offered}>
                    {u.kind === 'special' ? t('messaging.phone.useCaseSpecial', { name: t(useCaseText(u.useCase)) }) : t(useCaseText(u.useCase))}
                  </SelectItem>
                ))}
              </SelectContent>
            </Select>
          </FieldRow>
          {chosen ? (
            <div className="flex flex-col gap-2 rounded-md border border-border p-3" data-testid="campaign-use-case">
              <span className="text-small text-text">{feesText(t, format, options.data?.vettingFee ?? null, chosen.monthlyFee, 'messaging.phone.campaignCosts')}</span>
              <span className="text-small text-text-muted">
                {chosen.maxNumbers === null ? t('messaging.phone.campaignTakes.carrier') : chosen.maxNumbers === 1 ? t('messaging.phone.campaignTakes.one') : t('messaging.phone.campaignTakes', { count: String(chosen.maxNumbers) })}
              </span>
              {chosen.review === 'post-approval' ? <span className="text-small text-warning">{t('messaging.phone.review.post-approval')}</span> : null}
              {chosen.review === 'non-profit' ? <span className="text-small text-warning">{t('messaging.phone.review.non-profit')}</span> : null}
              {fixing ? <span className="text-small text-text-muted">{t('messaging.phone.refileFee')}</span> : null}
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
          {useCase === '' ? null : <p className="text-small text-text-muted">{t(started ? 'messaging.phone.starterFills' : 'messaging.phone.allNeeded')}</p>}
          {text('campaign-description', 'messaging.phone.description', description, setDescription)}
          {text('campaign-samples', 'messaging.phone.samples', samples, setSamples, t('messaging.phone.samplesPlaceholder'))}
          {text('campaign-optin', 'messaging.phone.optIn', optIn, setOptIn)}
          {text('campaign-optout', 'messaging.phone.optOutReply', optOutReply, setOptOutReply)}
          {text('campaign-help', 'messaging.phone.helpReply', helpReply, setHelpReply)}
          {link('campaign-privacy', 'messaging.phone.privacyPolicyUrl', privacy, setPrivacy)}
          {link('campaign-terms', 'messaging.phone.termsUrl', terms, setTerms)}
          {toggle('campaign-age', 'messaging.phone.ageGated', ageGated, setAgeGated)}
          {toggle('campaign-lending', 'messaging.phone.directLending', directLending, setDirectLending)}
          <FieldRow label={t('messaging.phone.optInKeywords')} htmlFor="campaign-keywords">
            <Input id="campaign-keywords" value={keywords} onChange={(e) => setKeywords(e.target.value)} placeholder={t('messaging.phone.optInKeywordsPlaceholder')} />
          </FieldRow>
          {keywords.trim() === '' ? null : text('campaign-optin-message', 'messaging.phone.optInMessage', optInMessage, setOptInMessage)}
          {problem ? <Notice tone="danger" title={t('messaging.phone.refused')} description={<ProviderText message={problem} />} /> : null}
          <div className="flex flex-wrap justify-end gap-2">
            <Button variant="ghost" onClick={onClose}>
              {t('records.cancel')}
            </Button>
            {campaign === null || campaign.status === 'draft' ? (
              <Button variant="secondary" disabled={useCase === '' || busy} onClick={() => void save(false)} data-testid="campaign-draft">
                {t('messaging.phone.saveDraft')}
              </Button>
            ) : null}
            <Button variant="primary" disabled={!ready || busy} onClick={() => void save(true)} data-testid="campaign-save">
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
        if (l.perDay === null && l.tier !== null) parts.push(t(l.shared ? 'messaging.phone.limit.tierShared' : 'messaging.phone.limit.tier', { tier: l.tier }));
        return (
          <li key={l.carrier} className="text-small text-text-muted">
            {t('messaging.phone.limit.line', { carrier: l.carrier, limits: parts.join('; ') })}
          </li>
        );
      })}
    </ul>
  );
}

function CampaignSheet({ campaign: c, open, onClose }: { campaign: Campaign; open: boolean; onClose: () => void }) {
  const { t } = useApp();
  const yesNo = (value: boolean) => t(value ? 'messaging.phone.detail.yes' : 'messaging.phone.detail.no');
  const numbers = c.maxNumbers === null ? t('messaging.phone.campaignNumbers', { count: String(c.numberIds.length) }) : t('messaging.phone.campaignNumbersOf', { count: String(c.numberIds.length), most: String(c.maxNumbers) });
  return (
    <Sheet open={open} onOpenChange={(next) => (next ? null : onClose())}>
      <SheetContent title={t(useCaseText(c.useCase))} description={numbers} closeLabel={t('shell.close')} className="md:w-120" data-testid="campaign-details">
        {open ? (
          <div className="flex flex-col gap-6">
            <div className="flex flex-col gap-3">
              <span data-testid="campaign-details-status">
                <StatusBadge status={c.status} />
              </span>
              {c.status === 'rejected' ? <Problems campaign={c} /> : null}
              {c.status === 'suspended' ? <Notice tone="danger" title={t('messaging.phone.suspended')} description={c.rejectionReason ? <ProviderText message={c.rejectionReason} /> : t('messaging.phone.suspendedHint')} /> : null}
              {c.status === 'expired' ? <Notice tone="warning" title={t('messaging.phone.expired')} description={t('messaging.phone.expiredHint')} /> : null}
              {c.status === 'approved' ? <Limits campaign={c} /> : null}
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
          </div>
        ) : null}
      </SheetContent>
    </Sheet>
  );
}

export function CampaignRow({ campaign, texting, readOnly, onCorrect }: { campaign: Campaign; texting: readonly { id: string; number: string }[]; readOnly: boolean; onCorrect: () => void }) {
  const { t, format } = useApp();
  const { change } = useSettingsChange();
  const [deleting, setDeleting] = useState(false);
  const [showing, setShowing] = useState(false);
  const c = campaign;
  return (
    <div className="flex flex-col gap-2 border-t border-border pt-2" data-testid="a2p-campaign" data-status={c.status}>
      <div className="flex flex-wrap items-center justify-between gap-2">
        <span className="flex flex-wrap items-center gap-2 text-small">
          <button type="button" aria-haspopup="dialog" className="rounded-sm text-start text-text underline-offset-2 hover:underline focus-visible:underline" onClick={() => setShowing(true)} data-testid="campaign-open">
            {t(useCaseText(c.useCase))}
          </button>
          <StatusBadge status={c.status} />
          <span className="text-text-muted">
            {c.maxNumbers === null ? t('messaging.phone.campaignNumbers', { count: String(c.numberIds.length) }) : t('messaging.phone.campaignNumbersOf', { count: String(c.numberIds.length), most: String(c.maxNumbers) })}
          </span>
        </span>
        <span className="flex flex-wrap gap-1">
          {c.status === 'draft' || c.status === 'rejected' ? (
            <Button size="sm" variant="ghost" disabled={readOnly} onClick={onCorrect} data-testid="campaign-correct">
              <Icon icon={Pencil} size="sm" />
              {t(c.status === 'draft' ? 'messaging.phone.editDraft' : 'messaging.phone.correctCampaign')}
            </Button>
          ) : null}
          {c.status === 'suspended' ? null : (
            <Button size="sm" variant="ghost" disabled={readOnly} onClick={() => setDeleting(true)} data-testid="campaign-delete">
              <Icon icon={Trash2} size="sm" />
              {t('messaging.phone.deleteCampaign')}
            </Button>
          )}
        </span>
      </div>
      <span className="text-small text-text-muted" data-testid="campaign-fees">
        {feesText(t, format, c.fees.vetting, c.fees.month, 'messaging.phone.campaignFeeLine')}
      </span>
      {c.status === 'rejected' ? <Problems campaign={c} /> : null}
      {c.status === 'suspended' ? <Notice tone="danger" title={t('messaging.phone.suspended')} description={c.rejectionReason ? <ProviderText message={c.rejectionReason} /> : t('messaging.phone.suspendedHint')} /> : null}
      {c.status === 'expired' ? <Notice tone="warning" title={t('messaging.phone.expired')} description={t('messaging.phone.expiredHint')} /> : null}
      {c.status === 'approved' ? <Limits campaign={c} /> : null}
      {c.numberRegistrations
        .filter((r) => r.status !== 'registered')
        .map((r) => {
          const number = displayPhone(texting.find((n) => n.id === r.numberId)?.number ?? '');
          return (
            <span key={r.numberId} className={`text-small ${r.status === 'failed' ? 'text-danger' : 'text-text-muted'}`} data-testid="campaign-registration" data-status={r.status}>
              {r.status === 'failed' ? (
                <ProviderText message={withDetails(t('messaging.phone.registrationFailed', { number, reason: splitDetails(r.reason ?? '').plain }), splitDetails(r.reason ?? '').details)} />
              ) : (
                t('messaging.phone.registering', { number })
              )}
            </span>
          );
        })}
      {c.status === 'approved' && (room(c) || c.numberRegistrations.some((r) => r.status === 'failed'))
        ? texting
            .filter((n) => (!c.numberIds.includes(n.id) && room(c)) || c.numberRegistrations.some((r) => r.numberId === n.id && r.status === 'failed'))
            .map((n) => (
              <Button
                key={n.id}
                size="sm"
                variant="ghost"
                className="w-fit"
                disabled={readOnly}
                onClick={() => void change({ tool: 'phone-numbers.link-campaign', input: { id: n.id, campaignId: c.id }, done: () => t('messaging.phone.linked', { number: displayPhone(n.number) }), refresh: ['a2p-campaigns.list', 'phone-numbers.list'] })}
              >
                {t('messaging.phone.link', { number: n.number })}
              </Button>
            ))
        : null}
      <DeleteCampaign campaign={c} open={deleting} onClose={() => setDeleting(false)} />
      <CampaignSheet campaign={c} open={showing} onClose={() => setShowing(false)} />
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
      setProblem(asToolError(error).message);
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

// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { Button, Dialog, DialogContent, Icon, Notice } from '@mados/ui';
import { CircleAlert, CircleCheck, Clock, Pencil, Send } from 'lucide-react';
import { useState } from 'react';
import { useApi } from '../../../api/api-context.tsx';
import type { ToolCallError } from '../../../api/tools.ts';
import { useApp } from '../../../app-context.tsx';
import type { MessageKey } from '../../../i18n/translator.ts';
import { errorOf } from '../../../money/common.tsx';
import { useCountryName } from '../../../shared/country-picker.tsx';
import { useToast } from '../../../shell/toasts.tsx';
import { ApprovalBadge, ApprovalRequired, useZone, useZonedFormat } from '../../common.tsx';
import { CAMPAIGN_READS } from '../../types.ts';
import { AD_READS, DeliveryChip, useAdMoney, type AdAccountRow, type AdRules } from '../common.tsx';
import { pageNameOf, previewPlacements } from './editor-ad.tsx';
import { creativeFor, creativesOfAd, modelOf, spendOf, type Ad, type AdSet, type Campaign } from './editor-model.ts';
import { useWord } from './editor-parts.tsx';
import { AdPreview } from './editor-preview.tsx';

export const EDITOR_READS = [...AD_READS, ...CAMPAIGN_READS, 'ad-campaigns.score'] as const;

type Outcome = { ad: Ad; kind: 'published' | 'in-review' | 'rejected' | 'refused' | 'asked' | 'approval'; reason: string | null; error: ToolCallError | null };

export interface ReviewProps {
  campaign: Campaign;
  sets: readonly AdSet[];
  ads: readonly Ad[];
  account: AdAccountRow;
  rules: AdRules;
  onEditAd: (id: string) => void;
  onEditSet: (id: string) => void;
  onEditCampaign: () => void;
  saveFirst: () => Promise<boolean>;
  mayPublish: boolean;
}

export const toPublish = (ads: readonly Ad[]): Ad[] => ads.filter((a) => !a.outside && (a.delivery === 'draft' || a.delivery === 'rejected') && a.status !== 'waiting-approval');

function Line({ label, value }: { label: string; value: string }) {
  return (
    <div className="flex min-w-0 flex-col">
      <dt className="text-small text-text-muted">{label}</dt>
      <dd className="text-body text-text wrap-anywhere">{value}</dd>
    </div>
  );
}

export function Review({ campaign, sets, ads, account, rules, onEditAd, onEditSet, onEditCampaign, saveFirst, mayPublish }: ReviewProps) {
  const { t, format } = useApp();
  const api = useApi();
  const toast = useToast();
  const money = useAdMoney();
  const word = useWord();
  const zone = useZone();
  const zoned = useZonedFormat(zone);
  const countryName = useCountryName();
  const [confirming, setConfirming] = useState(false);
  const [publishing, setPublishing] = useState(false);
  const [outcomes, setOutcomes] = useState<Outcome[] | null>(null);
  const sending = toPublish(ads);
  const waiting = ads.filter((a) => a.status === 'waiting-approval');
  const spend = spendOf(campaign, sets.filter((s) => ads.some((a) => a.adSetId === s.id && sending.includes(a))));
  const budgetText = (b: { kind: 'daily' | 'lifetime'; amountMicros: number } | null) => (b ? t(b.kind === 'daily' ? 'ads.editor.perDay' : 'ads.editor.inAll', { amount: money(b.amountMicros, campaign.currency) }) : t('ads.editor.noBudget'));

  const publish = async () => {
    setConfirming(false);
    if (!(await saveFirst())) return;
    setPublishing(true);
    const out: Outcome[] = [];
    for (const ad of sending) {
      try {
        const { data } = await api.change('ads.publish', { id: ad.id, ...(rules.createsPaused ? { pausedOnly: true } : {}) });
        const kind: Outcome['kind'] = data.delivery === 'rejected' ? 'rejected' : data.status === 'waiting-approval' ? 'asked' : data.delivery === 'in-review' ? 'in-review' : 'published';
        out.push({ ad, kind, reason: data.deliveryReason, error: null });
      } catch (caught) {
        const error = errorOf(caught);
        out.push({ ad, kind: error.code === 'approval_required' ? 'approval' : 'refused', reason: error.message, error });
      }
    }
    api.cache.invalidate(...EDITOR_READS);
    setPublishing(false);
    setOutcomes(out);
    const went = out.filter((o) => o.kind === 'published' || o.kind === 'in-review').length;
    const failed = out.filter((o) => o.kind === 'rejected' || o.kind === 'refused').length;
    toast({ message: t('ads.editor.publishedCount', { count: went, failed }), ...(failed > 0 ? { tone: 'danger' as const } : {}) });
  };

  return (
    <div className="@container flex flex-col gap-6" data-testid="ads-editor-review">
      <header className="border-b border-border pb-4">
        <h2 className="text-title-sm text-text">{t('ads.editor.reviewTitle')}</h2>
      </header>

      <section className="flex flex-col gap-3 rounded-md border border-border p-4" data-testid="ads-editor-review-campaign">
        <div className="flex items-center justify-between gap-2">
          <h3 className="text-heading text-text">{campaign.name}</h3>
          <Button size="sm" variant="ghost" className="text-text-accent" onClick={onEditCampaign} data-testid="ads-editor-review-edit-campaign">
            <Icon icon={Pencil} size="sm" />
            {t('ads.editor.edit')}
          </Button>
        </div>
        <dl className="grid gap-3 sm:grid-cols-3">
          <Line label={t('ads.editor.objective')} value={word('ads.objective', campaign.objective)} />
          <Line label={t('ads.editor.budget')} value={campaign.budgetAt === 'campaign' ? budgetText(campaign.budget) : t(campaign.shareBudget ? 'ads.editor.onSetsShared' : 'ads.editor.onSets')} />
          {rules.specialAdCategories.length > 0 ? <Line label={t('ads.editor.categories')} value={campaign.specialAdCategories.length ? campaign.specialAdCategories.map((c) => word('ads.editor.category', c)).join(', ') : t('ads.editor.noCategory')} /> : null}
        </dl>
      </section>

      {sets.map((s) => {
        const mine = ads.filter((a) => a.adSetId === s.id);
        const places = [...(s.targeting.countries ?? []).map(countryName), ...(s.targeting.places ?? []).map((p) => (p.exclude ? t('ads.editor.excluding', { name: p.name }) : p.name))];
        return (
          <section key={s.id} className="flex flex-col gap-4 rounded-md border border-border p-4" data-testid={`ads-editor-review-set-${s.id}`}>
            <div className="flex items-center justify-between gap-2">
              <h3 className="flex min-w-0 items-center gap-2 text-heading text-text">
                <span className="truncate">{s.name}</span>
                <DeliveryChip delivery={s.delivery} />
              </h3>
              <Button size="sm" variant="ghost" className="text-text-accent" onClick={() => onEditSet(s.id)} data-testid={`ads-editor-review-edit-set-${s.id}`}>
                <Icon icon={Pencil} size="sm" />
                {t('ads.editor.edit')}
              </Button>
            </div>
            <dl className="grid gap-3 sm:grid-cols-3">
              <Line label={t('ads.editor.schedule')} value={s.startsAt ? `${zoned.dateTime(new Date(s.startsAt))}${s.endsAt ? ` – ${zoned.dateTime(new Date(s.endsAt))}` : ''}` : t('ads.editor.noStart')} />
              {campaign.budgetAt === 'ad-set' ? <Line label={t('ads.editor.budget')} value={budgetText(s.budget)} /> : null}
              {s.conversionLocation ? <Line label={t('ads.editor.conversion')} value={word('ads.editor.location', s.conversionLocation)} /> : null}
              <Line label={t('ads.editor.where')} value={places.length ? places.join(', ') : t('ads.editor.anywhere')} />
              <Line label={t('ads.editor.age')} value={t('ads.editor.ageRange', { from: format.number(s.targeting.ageMin ?? 18), to: format.number(s.targeting.ageMax ?? 65) })} />
              <Line label={t('ads.editor.placements')} value={s.placements ? s.placements.map((p) => word('ads.editor.placement', p)).join(', ') : t('ads.editor.placementsAuto')} />
            </dl>
            {mine.map((a) => {
              const creatives = creativesOfAd(a);
              const m = modelOf(creativeFor(creatives, rules.placements, null));
              const texts = m.texts.filter((x) => x.trim() !== '');
              const headlines = m.headlines.filter((x) => x.trim() !== '');
              const descriptions = m.descriptions.filter((x) => x.trim() !== '');
              return (
                <div key={a.id} className="flex flex-col gap-4 border-t border-border pt-4 @3xl:flex-row" data-testid={`ads-editor-review-ad-${a.id}`}>
                  <div className="flex min-w-0 flex-1 flex-col gap-3 rounded-md border border-border bg-surface-subtle p-4">
                    <div className="flex items-center justify-between gap-2">
                      <span className="flex min-w-0 flex-wrap items-center gap-2">
                        <span className="truncate text-body-strong text-text">{a.name}</span>
                        <DeliveryChip delivery={a.delivery} />
                        <ApprovalBadge approval={a.approval} />
                      </span>
                      <Button size="sm" variant="ghost" className="text-text-accent" onClick={() => onEditAd(a.id)} data-testid={`ads-editor-review-edit-${a.id}`}>
                        <Icon icon={Pencil} size="sm" />
                        {t('ads.editor.edit')}
                      </Button>
                    </div>
                    <h4 className="text-body-medium text-text">{t('ads.editor.adContent')}</h4>
                    {(
                      [
                        ['ads.editor.texts', texts],
                        ['ads.editor.headlines', headlines],
                        ['ads.editor.descriptions', descriptions],
                      ] as const
                    ).map(([label, list]) =>
                      list.length > 0 || label !== 'ads.editor.descriptions' ? (
                        <div key={label} className="flex flex-col gap-1">
                          <span className="text-small-medium text-text-secondary">{t(label)}</span>
                          {list.length > 0 ? list.map((x, i) => <p key={i} className="whitespace-pre-line text-body text-text wrap-anywhere">{x}</p>) : <p className="text-body text-danger">{t('ads.editor.missing')}</p>}
                        </div>
                      ) : null,
                    )}
                    {a.deliveryReason ? <Notice tone={a.delivery === 'rejected' ? 'danger' : 'info'} title={t(`marketing.ads.delivery.${a.delivery}` as MessageKey)} description={a.deliveryReason} /> : null}
                  </div>
                  <div className="w-full shrink-0 @3xl:w-80">
                    <AdPreview compact creativeFor={(p) => creativeFor(creatives, rules.placements, rules.placements.includes(p) ? p : null)} placements={previewPlacements(rules, s)} pageName={pageNameOf(account, s.pageRef)} />
                  </div>
                </div>
              );
            })}
            {mine.length === 0 ? <p className="text-body text-text-muted">{t('ads.editor.noAds')}</p> : null}
          </section>
        );
      })}

      {outcomes ? (
        <section className="flex flex-col gap-2" aria-live="polite" data-testid="ads-editor-publish-results">
          <h3 className="text-heading text-text">{t('ads.editor.publishResults')}</h3>
          <ul className="flex flex-col divide-y divide-border rounded-md border border-border">
            {outcomes.map((o) => {
              const good = o.kind === 'published' || o.kind === 'in-review';
              const pending = o.kind === 'asked' || o.kind === 'approval';
              return (
                <li key={o.ad.id} className="flex items-start gap-3 p-3" data-testid={`ads-editor-publish-result-${o.ad.id}`} data-outcome={o.kind}>
                  <Icon icon={good ? CircleCheck : pending ? Clock : CircleAlert} size="md" className={good ? 'text-success' : pending ? 'text-warning' : 'text-danger'} />
                  <div className="flex min-w-0 flex-1 flex-col gap-1">
                    <span className="text-body-medium text-text">{o.ad.name}</span>
                    <span className="text-body text-text-secondary">{t(`ads.editor.outcome.${o.kind}` as MessageKey)}</span>
                    {o.kind === 'approval' ? <ApprovalRequired error={o.error} /> : o.reason && !good ? <span className="text-body text-danger wrap-anywhere">{o.reason}</span> : null}
                  </div>
                  {!good ? (
                    <Button size="sm" onClick={() => onEditAd(o.ad.id)} data-testid={`ads-editor-publish-result-edit-${o.ad.id}`}>
                      {t('ads.editor.edit')}
                    </Button>
                  ) : null}
                </li>
              );
            })}
          </ul>
        </section>
      ) : null}

      <footer className="flex flex-col gap-3 border-t border-border pt-4 sm:flex-row sm:items-center sm:justify-between" data-testid="ads-editor-publish-foot">
        <div className="flex flex-col gap-0.5">
          <span className="text-body-medium text-text">{sending.length > 0 ? t('ads.editor.readyCount', { count: sending.length }) : t('ads.editor.nothingToPublish')}</span>
          <span className="text-small text-text-muted">
            {t(rules.createsPaused ? 'ads.editor.pausedHint' : 'ads.editor.publishHint')}
            {waiting.length > 0 ? ` ${t('ads.editor.waitingCount', { count: waiting.length })}` : ''}
          </span>
        </div>
{mayPublish ? (
          <Button size="lg" variant="primary" disabled={sending.length === 0 || publishing} onClick={() => setConfirming(true)} data-testid="ads-editor-publish">
            <Icon icon={Send} size="sm" className="rtl:-scale-x-100" />
            {publishing ? t('ads.editor.publishing') : t('ads.editor.publish')}
          </Button>
        ) : null}
      </footer>

      <Dialog open={confirming} onOpenChange={setConfirming}>
        <DialogContent title={t(rules.createsPaused ? 'ads.editor.confirmPaused' : 'ads.editor.confirmTitle')} {...(rules.createsPaused ? {} : { description: t('ads.editor.confirmHint') })} closeLabel={t('shell.close')} data-testid="ads-editor-publish-confirm">
          <dl className="grid gap-3 sm:grid-cols-2">
            <Line label={t('ads.editor.adAccount')} value={account.name} />
            <Line label={t('ads.editor.network')} value={account.networkLabel} />
            <Line label={t('ads.editor.adsToPublish')} value={sending.map((a) => a.name).join(', ')} />
            <Line
              label={t(rules.createsPaused ? 'ads.editor.budget' : 'ads.editor.spend')}
              value={[spend.daily > 0 ? t('ads.editor.perDay', { amount: money(spend.daily, campaign.currency) }) : '', spend.lifetime > 0 ? t('ads.editor.inAll', { amount: money(spend.lifetime, campaign.currency) }) : ''].filter(Boolean).join(' · ') || t('ads.editor.noBudget')}
            />
          </dl>
          <Notice tone="info" title={t('ads.editor.spentAt')} />
          <div className="flex justify-end gap-2">
            <Button size="lg" variant="ghost" onClick={() => setConfirming(false)} data-testid="ads-editor-publish-cancel">
              {t('ads.editor.cancel')}
            </Button>
            <Button size="lg" variant="primary" onClick={() => void publish()} data-testid="ads-editor-publish-go">
              <Icon icon={Send} size="sm" className="rtl:-scale-x-100" />
              {t(rules.createsPaused ? 'ads.editor.submitPaused' : 'ads.editor.publishNow', { count: sending.length })}
            </Button>
          </div>
        </DialogContent>
      </Dialog>
    </div>
  );
}

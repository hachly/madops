// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { addDays } from '@mados/shared/local-time';
import { Button, Dialog, DialogContent, FieldRow, Icon, Input, Notice, Select, SelectContent, SelectItem, SelectTrigger, SelectValue, Switch } from '@mados/ui';
import { Sparkles, Wallet } from 'lucide-react';
import { useEffect, useRef, useState } from 'react';
import { saneDate, ZoneNote } from '../../shared/date-input.tsx';
import { dayEnd, today } from '../../i18n/format.ts';
import { useToolQuery } from '../../api/api-context.tsx';
import type { ToolCallError } from '../../api/tools.ts';
import { useApp } from '../../app-context.tsx';
import { useAct } from '../../money/common.tsx';
import { MoneyInput } from '../../shared/money-input.tsx';
import { AD_READS, adDaysIn, adStart, useAdMoney, useAdNetworks, useObjectiveLabel, type AdAccountRow } from './common.tsx';
import { AiBox } from '../../shared/ai-box.tsx';
import { useAiPrice } from '../../shared/ai-price.ts';

export function DraftDialog({ account, onBack, onDrafted }: { account: AdAccountRow; onBack: () => void; onDrafted: (adCampaignId: string | null) => void }) {
  const { t, prefs } = useApp();
  const zone = adDaysIn(account) ?? prefs.timeZone;
  const act = useAct();
  const money = useAdMoney();
  const objectiveLabel = useObjectiveLabel();
  const { byName } = useAdNetworks();
  const rules = byName.get(account.network)?.rules;
  const objectives = (rules?.objectives ?? []).filter((o) => !(rules?.leadObjectives ?? []).includes(o));
  const audiences = useToolQuery('ad-audiences.list', { adAccountId: account.id });
  const [picked, setObjective] = useState('');
  const objective = objectives.includes(picked) ? picked : (objectives[0] ?? '');
  const [offer, setOffer] = useState('');
  const [link, setLink] = useState('');
  const [kind, setKind] = useState<'daily' | 'lifetime'>('daily');
  const [amount, setAmount] = useState<number | null>(null);
  const [starts, setStarts] = useState<string>(() => addDays(today(zone), 1));
  const [ends, setEnds] = useState('');
  const [audienceId, setAudienceId] = useState('none');
  const [tone, setTone] = useState('');
  const [name, setName] = useState('');
  const [picture, setPicture] = useState(true);
  const [error, setError] = useState<ToolCallError | null>(null);
  const [busy, setBusy] = useState(false);
  const [sentPicture, setSentPicture] = useState(true);
  const refusal = useRef<HTMLDivElement>(null);
  useEffect(() => {
    if (error) refusal.current?.scrollIntoView({ block: 'nearest' });
  }, [error]);
  const least = rules?.minDailyBudgetMicros ?? 0;
  const linkOk = (() => {
    try {
      return /^https?:$/.test(new URL(link.trim()).protocol);
    } catch {
      return false;
    }
  })();
  const endsOk = ends === '' || (saneDate(ends) !== null && ends > starts);
  const ready = objective !== '' && offer.trim() !== '' && linkOk && amount !== null && amount > 0 && saneDate(starts) !== null && endsOk && !busy;

  const price = useAiPrice(picture ? 'picture' : null)(1);

  const draft = async () => {
    const endsAt = dayEnd(ends, zone);
    if (amount === null || starts === '') return;
    setError(null);
    setBusy(true);
    setSentPicture(picture);
    const out = await act({
      tool: 'ad-campaigns.draft',
      input: {
        adAccountId: account.id,
        objective,
        budget: { kind, amountMicros: amount },
        startsAt: adStart(account, zone, starts),
        ...(endsAt === null ? {} : { endsAt }),
        ...(audienceId === 'none' ? {} : { audienceId }),
        offer: offer.trim(),
        link: link.trim(),
        ...(tone.trim() === '' ? {} : { tone: tone.trim() }),
        ...(name.trim() === '' ? {} : { name: name.trim() }),
        picture,
      },
      done: (ad) => t('ads.draft.done', { name: ad.name }),
      refresh: [...AD_READS],
      undoable: false,
      onError: (e) => {
        setError(e);
        return true;
      },
    });
    setBusy(false);
    if (out) onDrafted(out.adCampaignId);
  };

  return (
    <Dialog open onOpenChange={(o) => (o || busy ? null : onBack())}>
      <DialogContent title={t('ads.draft.title')} description={t('ads.draft.line', { account: account.name, network: account.networkLabel })} closeLabel={t('shell.close')} className="max-w-160" data-testid="ads-draft-dialog">
        <form
          className="flex flex-col gap-4"
          onSubmit={(e) => {
            e.preventDefault();
            if (ready) void draft();
          }}
        >
          <FieldRow label={t('ads.draft.offer')} htmlFor="ads-draft-offer">
            <AiBox id="ads-draft-offer" maxLength={2000} value={offer} onValueChange={setOffer} placeholder={t('ads.draft.offerPlaceholder')} inputTestId="ads-draft-offer" testId="ads-draft" />
          </FieldRow>
          <FieldRow label={t('ads.draft.link')} htmlFor="ads-draft-link" error={link.trim() !== '' && !linkOk ? t('ads.draft.linkBad') : undefined}>
            <Input id="ads-draft-link" type="url" value={link} onChange={(e) => setLink(e.target.value)} placeholder={t('ads.draft.linkPlaceholder')} data-testid="ads-draft-link" />
          </FieldRow>
          <div className="grid grid-cols-1 gap-4 sm:grid-cols-2">
            <FieldRow label={t('ads.draft.objective')} htmlFor="ads-draft-objective">
              <Select value={objective} onValueChange={setObjective}>
                <SelectTrigger id="ads-draft-objective" data-testid="ads-draft-objective">
                  <SelectValue placeholder={t('ads.draft.pickObjective')} />
                </SelectTrigger>
                <SelectContent>
                  {objectives.map((o) => (
                    <SelectItem key={o} value={o}>
                      {objectiveLabel(o)}
                    </SelectItem>
                  ))}
                </SelectContent>
              </Select>
            </FieldRow>
            <FieldRow label={t('ads.draft.audience')} htmlFor="ads-draft-audience">
              <Select value={audienceId} onValueChange={setAudienceId}>
                <SelectTrigger id="ads-draft-audience" data-testid="ads-draft-audience">
                  <SelectValue />
                </SelectTrigger>
                <SelectContent>
                  <SelectItem value="none">{t('ads.draft.broad')}</SelectItem>
                  {(audiences.data?.audiences ?? [])
                    .filter((a) => a.status !== 'failed')
                    .map((a) => (
                      <SelectItem key={a.id} value={a.id}>
                        {a.name}
                      </SelectItem>
                    ))}
                </SelectContent>
              </Select>
            </FieldRow>
            <FieldRow label={t('ads.draft.budget')} htmlFor="ads-draft-amount">
              <div className="flex gap-2">
                <Select value={kind} onValueChange={(v) => setKind(v as 'daily' | 'lifetime')}>
                  <SelectTrigger className="w-32 shrink-0" aria-label={t('ads.draft.budgetKind')} data-testid="ads-draft-budget-kind">
                    <SelectValue />
                  </SelectTrigger>
                  <SelectContent>
                    <SelectItem value="daily">{t('ads.draft.daily')}</SelectItem>
                    <SelectItem value="lifetime">{t('ads.draft.lifetime')}</SelectItem>
                  </SelectContent>
                </Select>
                <div className="min-w-0 flex-1" data-testid="ads-draft-amount">
                  <MoneyInput id="ads-draft-amount" value={amount} onChange={setAmount} currency={account.currency} label={t('ads.draft.amount')} />
                </div>
              </div>
              {least > 0 ? <p className="pt-1 text-small text-text-muted">{t('ads.draft.least', { amount: money(least, account.currency) })}</p> : null}
            </FieldRow>
            <div className="grid grid-cols-2 gap-2">
              <FieldRow label={t('ads.draft.starts')} htmlFor="ads-draft-starts">
                <Input id="ads-draft-starts" type="date" min={today(zone)} value={starts} onChange={(e) => setStarts(e.target.value)} data-testid="ads-draft-starts" />
                <ZoneNote zone={zone} className="block pt-1" />
              </FieldRow>
              <FieldRow label={t('ads.draft.ends')} htmlFor="ads-draft-ends" error={endsOk ? undefined : t('ads.draft.endsBefore')}>
                <Input id="ads-draft-ends" type="date" min={starts} value={ends} onChange={(e) => setEnds(e.target.value)} data-testid="ads-draft-ends" />
              </FieldRow>
            </div>
            <FieldRow label={t('ads.draft.tone')} htmlFor="ads-draft-tone">
              <Input id="ads-draft-tone" data-testid="ads-draft-tone" maxLength={100} value={tone} onChange={(e) => setTone(e.target.value)} placeholder={t('ads.draft.tonePlaceholder')} />
            </FieldRow>
            <FieldRow label={t('ads.draft.name')} htmlFor="ads-draft-name">
              <Input id="ads-draft-name" data-testid="ads-draft-name" maxLength={200} value={name} onChange={(e) => setName(e.target.value)} placeholder={t('ads.draft.namePlaceholder')} />
            </FieldRow>
          </div>
          <label className="flex items-center gap-2 text-body text-text">
            <Switch checked={picture} onCheckedChange={setPicture} data-testid="ads-draft-picture" />
            {t('ads.draft.picture')}
          </label>
          <p className="flex items-start gap-2 rounded-md bg-surface-subtle px-3 py-2 text-small text-text-secondary" data-testid="ads-draft-charge">
            <Icon icon={Wallet} size="sm" className="mt-0.5 shrink-0 text-text-muted" />
            {!picture ? t('ads.draft.chargeWords') : price === null ? t('ads.draft.charge') : t('ads.draft.chargePicture', { price })}
          </p>
          {error ? (
            <div ref={refusal}>
              <DraftRefusal
                error={error}
                picture={sentPicture && picture}
                onWithoutPicture={() => {
                  setPicture(false);
                  setError(null);
                }}
              />
            </div>
          ) : null}
          <div className="flex justify-end gap-2">
            <Button type="button" onClick={onBack} disabled={busy} data-testid="ads-draft-back">
              {t('ads.create.back')}
            </Button>
            <Button type="submit" variant="primary" disabled={!ready} data-testid="ads-draft-send">
              <Icon icon={Sparkles} size="sm" />
              {busy ? t('ads.draft.writing') : t('ads.draft.send')}
            </Button>
          </div>
        </form>
      </DialogContent>
    </Dialog>
  );
}

function DraftRefusal({ error, picture, onWithoutPicture }: { error: ToolCallError; picture: boolean; onWithoutPicture: () => void }) {
  const { t } = useApp();
  if (error.code === 'quota_exceeded') return <Notice tone="warning" title={t('ads.draft.paused')} description={error.message} data-testid="ads-draft-wallet" />;
  if (error.code === 'forbidden')
    return (
      <Notice
        tone="warning"
        title={t('ads.draft.forbidden')}
        description={error.message}
        action={
          picture ? (
            <Button size="sm" onClick={onWithoutPicture} data-testid="ads-draft-without-picture">
              {t('ads.draft.withoutPicture')}
            </Button>
          ) : undefined
        }
        data-testid="ads-draft-forbidden"
      />
    );
  return <Notice tone="danger" title={t('ads.draft.refused')} description={error.message} data-testid="ads-draft-refused" />;
}

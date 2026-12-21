// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { Button, Checkbox, Icon, Input, Label, Select, SelectContent, SelectItem, SelectTrigger, SelectValue, Switch, Textarea } from '@mados/ui';
import { Hash, Link2, Star } from 'lucide-react';
import { useState } from 'react';
import { useToolQuery } from '../../api/api-context.tsx';
import { useApp } from '../../app-context.tsx';
import type { MessageKey } from '../../i18n/translator.ts';
import { ReadOnlyNotice, useSettingsChange } from '../../settings/access.tsx';
import { usePeople } from '../../shared/people.tsx';
import { RadioCard, TabButton } from '../parts.tsx';
import { ReviewPageCard } from '../review-sites-section.tsx';
import { SOURCE_READS, type Channel, type RequestSettings, type ReviewSource } from '../types.ts';
import { Block, SectionTitle } from './common.tsx';

const READS = [...SOURCE_READS];
const CUSTOM = 'custom';
const PAGE = 'page';

export function ReviewLink() {
  const { t } = useApp();
  const sources = useToolQuery('review-sources.list', {});
  const settings = useToolQuery('review-requests.settings.get', {});
  const connected = (sources.data?.sources ?? []).filter((s) => s.status === 'connected');
  return (
    <div className="flex flex-col gap-6" data-testid="reputation-review-link">
      <SectionTitle title={t('reputation.settings.section.review-link')} />
      <ReadOnlyNotice />
      {settings.data && sources.data ? <LinkForm key={JSON.stringify([settings.data.balancing, settings.data.primarySourceId, settings.data.customLink, settings.data.shares, connected.map((s) => s.id)])} settings={settings.data} sites={connected} /> : null}
      <ReviewPageCard />
      {settings.data ? <RequestsForm key={JSON.stringify([settings.data.channel, settings.data.cooldownDays, settings.data.message, settings.data.subject, settings.data.notifyUserIds])} settings={settings.data} /> : null}
    </div>
  );
}

function LinkForm({ settings, sites }: { settings: RequestSettings; sites: ReviewSource[] }) {
  const { t } = useApp();
  const { change } = useSettingsChange();
  const [balancing, setBalancing] = useState(settings.balancing);
  const [shares, setShares] = useState<Record<string, number>>(Object.fromEntries(sites.map((s) => [s.id, settings.shares[s.id] ?? s.share])));
  const [chosen, setChosen] = useState<string>(settings.customLink !== null ? CUSTOM : (settings.primarySourceId ?? sites[0]?.id ?? PAGE));
  const [custom, setCustom] = useState(settings.customLink ?? '');
  const canBalance = sites.length > 1;
  const save = () =>
    void change({
      tool: 'review-requests.settings.update',
      input: {
        balancing,
        shares,
        primarySourceId: chosen === CUSTOM || chosen === PAGE ? settings.primarySourceId : chosen,
        customLink: chosen === CUSTOM && custom.trim() ? custom.trim() : null,
      },
      manage: true,
      done: () => t('reputation.settings.saved'),
      refresh: READS,
    });
  const reset = () => {
    setBalancing(settings.balancing);
    setShares(Object.fromEntries(sites.map((s) => [s.id, settings.shares[s.id] ?? s.share])));
    setChosen(settings.customLink !== null ? CUSTOM : (settings.primarySourceId ?? sites[0]?.id ?? PAGE));
    setCustom(settings.customLink ?? '');
  };
  return (
    <div className="flex flex-col gap-4">
      <Block
        title={t('reputation.link.balancing')}
        actions={<Switch checked={balancing && canBalance} disabled={!canBalance} onCheckedChange={setBalancing} aria-label={t('reputation.link.balancing')} data-testid="review-link-balancing" />}
        testId="review-link-balancing-block"
        active={balancing && canBalance}
      >
        {!canBalance ? (
          <p className="text-small text-text-muted">{t('reputation.link.balancingOneSite')}</p>
        ) : balancing ? (
          <fieldset className="flex flex-col gap-2">
            <legend className="pb-1 text-small-medium text-text-secondary">{t('reputation.sites.share')}</legend>
            {sites.map((s) => (
              <label key={s.id} className="flex items-center gap-2 text-body">
                <Input className="w-20" type="number" min={0} max={100} aria-label={t('reputation.settings.shareOf', { site: s.siteLabel })} value={shares[s.id] ?? 0} onChange={(e) => setShares({ ...shares, [s.id]: Math.max(0, Math.min(100, Number(e.target.value) || 0)) })} data-testid={`review-link-share-${s.site}`} />
                {s.siteLabel} <span className="text-text-muted">· {s.name}</span>
              </label>
            ))}
            <p className="text-caption text-text-muted">{t('reputation.link.sharesHint')}</p>
          </fieldset>
        ) : null}
      </Block>
      <div className="grid gap-4 lg:grid-cols-2">
        <div className="grid content-start gap-3" role="radiogroup" aria-label={t('reputation.link.links')}>
          {sites.map((s) => (
            <RadioCard key={s.id} checked={chosen === s.id} onSelect={() => setChosen(s.id)} disabled={balancing && canBalance} icon={Link2} title={`${s.siteLabel} · ${s.name}`} description={s.reviewUrl} testId={`review-link-site-${s.site}`} />
          ))}
          {sites.length === 0 ? <RadioCard checked={chosen === PAGE} onSelect={() => setChosen(PAGE)} icon={Star} title={t('reputation.link.page')} testId="review-link-page" /> : null}
          <RadioCard checked={chosen === CUSTOM} onSelect={() => setChosen(CUSTOM)} icon={Hash} title={t('reputation.link.custom')} {...(settings.customLink ? { description: settings.customLink } : {})} testId="review-link-custom" />
          {sites.length === 0 ? (
            <TabButton size="sm" className="justify-self-start" tab="settings" search={{ section: 'integrations' }}>
              {t('reputation.sites.connect')}
            </TabButton>
          ) : null}
        </div>
        {chosen === CUSTOM ? (
          <div className="flex flex-col gap-1.5 lg:border-s lg:border-border lg:ps-4">
            <Label htmlFor="review-link-custom-url">{t('reputation.link.customLabel')}</Label>
            <div className="relative">
              <Icon icon={Link2} size="sm" className="pointer-events-none absolute start-2 top-1/2 -translate-y-1/2 text-text-muted" />
              <Input id="review-link-custom-url" className="ps-8" type="url" inputMode="url" placeholder={t('reputation.link.customPlaceholder')} value={custom} onChange={(e) => setCustom(e.target.value)} data-testid="review-link-custom-url" />
            </div>
          </div>
        ) : null}
      </div>
      <div className="flex justify-end gap-2">
        <Button variant="ghost" onClick={reset}>
          {t('records.cancel')}
        </Button>
        <Button variant="primary" onClick={save} data-testid="review-link-save">
          {t('reputation.settings.save')}
        </Button>
      </div>
    </div>
  );
}

function RequestsForm({ settings }: { settings: RequestSettings }) {
  const { t } = useApp();
  const { change } = useSettingsChange();
  const { people } = usePeople();
  const [form, setForm] = useState({ channel: settings.channel, cooldownDays: settings.cooldownDays, message: settings.message ?? '', subject: settings.subject ?? '', notifyUserIds: settings.notifyUserIds });
  const save = () =>
    void change({
      tool: 'review-requests.settings.update',
      input: { channel: form.channel, cooldownDays: form.cooldownDays, message: form.message.trim() || null, subject: form.subject.trim() || null, notifyUserIds: form.notifyUserIds },
      manage: true,
      done: () => t('reputation.settings.saved'),
      refresh: READS,
    });
  return (
    <Block title={t('reputation.settings.title')} testId="request-settings">
      <div className="grid gap-3 sm:grid-cols-2">
        <div className="flex flex-col gap-1.5">
          <Label htmlFor="rs-channel">{t('reputation.requestsForm.channel')}</Label>
          <Select value={form.channel} onValueChange={(v) => setForm({ ...form, channel: v as Channel })}>
            <SelectTrigger id="rs-channel">
              <SelectValue />
            </SelectTrigger>
            <SelectContent>
              {(['sms', 'email', 'whatsapp'] as const).map((c) => (
                <SelectItem key={c} value={c}>
                  {t(`reputation.channel.${c}` as MessageKey)}
                </SelectItem>
              ))}
            </SelectContent>
          </Select>
        </div>
        <div className="flex flex-col gap-1.5">
          <Label htmlFor="rs-days">{t('reputation.settings.cooldown')}</Label>
          <Input id="rs-days" type="number" min={0} value={form.cooldownDays} onChange={(e) => setForm({ ...form, cooldownDays: Math.max(0, Number(e.target.value) || 0) })} data-testid="request-cooldown" />
        </div>
        <div className="flex flex-col gap-1.5 sm:col-span-2">
          <Label htmlFor="rs-subject">{t('reputation.settings.subject')}</Label>
          <Input id="rs-subject" value={form.subject} onChange={(e) => setForm({ ...form, subject: e.target.value })} />
        </div>
        <div className="flex flex-col gap-1.5 sm:col-span-2">
          <Label htmlFor="rs-message">{t('reputation.requestsForm.words')}</Label>
          <Textarea id="rs-message" rows={3} value={form.message} onChange={(e) => setForm({ ...form, message: e.target.value })} placeholder={t('reputation.settings.messageHint')} />
        </div>
        <fieldset className="flex flex-col gap-1 sm:col-span-2">
          <legend className="pb-1 text-small-medium text-text-secondary">{t('reputation.settings.notify')}</legend>
          {people
            .filter((p) => p.status === 'active')
            .map((p) => (
              <label key={p.id} className="flex min-h-control items-center gap-2 text-body">
                <Checkbox checked={form.notifyUserIds.includes(p.id)} onCheckedChange={(c) => setForm({ ...form, notifyUserIds: c === true ? [...form.notifyUserIds, p.id] : form.notifyUserIds.filter((x) => x !== p.id) })} />
                {p.name}
              </label>
            ))}
        </fieldset>
      </div>
      <div className="flex justify-end">
        <Button variant="primary" onClick={save} data-testid="request-settings-save">
          {t('reputation.settings.save')}
        </Button>
      </div>
    </Block>
  );
}

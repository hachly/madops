// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { Button, Dialog, DialogContent, Icon, Input, Notice, Skeleton } from '@mados/ui';
import { useNavigate, useParams, useSearch } from '@tanstack/react-router';
import { ArrowLeft, Check, Eye, Pause, Pencil, Play, Save, X } from 'lucide-react';
import { useState } from 'react';
import { useOptionalApi, useToolQuery } from '../../../api/api-context.tsx';
import type { ToolCallError } from '../../../api/tools.ts';
import { useApp } from '../../../app-context.tsx';
import { useLeaveGuard } from '../../../shared/leave-guard.tsx';
import { useAct } from '../../../money/common.tsx';
import { ModulePage } from '../../../pages/module-page.tsx';
import { useZone } from '../../common.tsx';
import { adDaysIn, AdMayProvider, adStart, DeliveryChip, refusalDetail, switchOf, useAdCan, useAdNetworks, useSwitched, type AdAccountRow, type AdRules } from '../common.tsx';
import type { AdEditorSearch } from '../search.ts';
import { AskedChange } from '../ad-shown.tsx';
import { AdForm } from './editor-ad.tsx';
import { CampaignForm } from './editor-campaign.tsx';
import { atNetwork, changedFields, isDirty, merged, NO_DRAFTS, type Ad, type AdPatch, type AdSet, type Campaign, type CampaignPatch, type Drafts, type SetPatch } from './editor-model.ts';
import { EDITOR_READS, Review } from './editor-review.tsx';
import { ScoreDrawer, ScoreRow, type ScoreFix } from './editor-score.tsx';
import { SetForm } from './editor-set.tsx';
import { EditorTree, type LevelRef } from './editor-tree.tsx';
import { useWholeList } from '../../../shared/pages.tsx';

export function AdEditorScreen() {
  const { subAccountId, adCampaignId } = useParams({ strict: false });
  const api = useOptionalApi();
  if (!api || !subAccountId || !adCampaignId) return <ModulePage module="marketing" />;
  return (
    <AdMayProvider>
      <Loader key={`${subAccountId} ${adCampaignId}`} subAccountId={subAccountId} adCampaignId={adCampaignId} />
    </AdMayProvider>
  );
}

function BackButton({ subAccountId }: { subAccountId: string }) {
  const { t } = useApp();
  const navigate = useNavigate();
  return (
    <Button size="icon" variant="ghost" aria-label={t('ads.editor.back')} onClick={() => void navigate({ to: '/s/$subAccountId/marketing/ads', params: { subAccountId } })} data-testid="ads-editor-back">
      <Icon icon={ArrowLeft} className="rtl:-scale-x-100" />
    </Button>
  );
}

function Loader({ subAccountId, adCampaignId }: { subAccountId: string; adCampaignId: string }) {
  const { t } = useApp();
  const campaign = useToolQuery('ad-campaigns.get', { id: adCampaignId });
  const sets = useWholeList('ad-sets.list', 'adSets', { adCampaignId });
  const ads = useWholeList('ads.list', 'ads', { adCampaignId });
  const accounts = useToolQuery('ad-accounts.list', {});
  const networks = useAdNetworks();
  const failed = [campaign.data === undefined ? campaign.error : null, sets.data === undefined ? sets.error : null, ads.data === undefined ? ads.error : null, accounts.data === undefined ? accounts.error : null].find((e) => e);
  if (failed) {
    return (
      <div className="flex h-dvh flex-col gap-4 bg-bg p-6" data-testid="ads-editor">
        <BackButton subAccountId={subAccountId} />
        <Notice tone="danger" title={failed.code === 'not_found' ? t('ads.editor.notFound') : t('ads.editor.readError')} {...refusalDetail(failed)} data-testid="ads-editor-error" />
      </div>
    );
  }
  if (!campaign.data || !sets.data || !ads.data || !accounts.data || networks.loading) {
    return (
      <div className="flex h-dvh flex-col gap-3 bg-bg p-6" aria-busy="true" data-testid="ads-editor-loading">
        <Skeleton className="h-8 w-80" />
        <Skeleton className="h-row w-full" />
        <Skeleton className="h-row w-full" />
      </div>
    );
  }
  const account = accounts.data.adAccounts.find((a) => a.id === campaign.data?.adAccountId);
  const rules = account ? networks.byName.get(account.network)?.rules : undefined;
  if (!account || !rules) {
    return (
      <div className="flex h-dvh flex-col gap-4 bg-bg p-6" data-testid="ads-editor">
        <BackButton subAccountId={subAccountId} />
        <Notice tone="warning" title={t('ads.editor.noNetwork')} description={account ? account.networkLabel : campaign.data.network} />
      </div>
    );
  }
  const setsInOrder = [...sets.data.adSets].sort((a, b) => a.createdAt.localeCompare(b.createdAt));
  const adsInOrder = [...ads.data.ads].sort((a, b) => a.id.localeCompare(b.id));
  return <Editor subAccountId={subAccountId} campaign={campaign.data} sets={setsInOrder} ads={adsInOrder} account={account} rules={rules} />;
}

interface EditorProps {
  subAccountId: string;
  campaign: Campaign;
  sets: readonly AdSet[];
  ads: readonly Ad[];
  account: AdAccountRow;
  rules: AdRules;
}

function NameEditor({ campaign, onRenamed, canRename }: { campaign: Campaign; onRenamed: () => void; canRename: boolean }) {
  const { t } = useApp();
  const act = useAct();
  const [editing, setEditing] = useState(false);
  const [name, setName] = useState(campaign.name);
  const stop = () => {
    setEditing(false);
    setName(campaign.name);
  };
  const done = async () => {
    const next = name.trim();
    if (next === '' || next === campaign.name) return stop();
    const renamed = await act({ tool: 'ad-campaigns.update', input: { id: campaign.id, name: next }, done: () => t('ads.editor.renamed'), refresh: EDITOR_READS });
    if (renamed) {
      setEditing(false);
      onRenamed();
    }
  };
  if (editing) {
    return (
      <form
        className="flex min-w-0 flex-1 items-center gap-1"
        onSubmit={(e) => {
          e.preventDefault();
          void done();
        }}
      >
        <Input autoFocus className="max-w-120" aria-label={t('ads.editor.campaignName')} value={name} maxLength={200} onChange={(e) => setName(e.target.value)} onKeyDown={(e) => (e.key === 'Escape' ? stop() : undefined)} data-testid="ads-editor-name-input" />
        <Button size="icon" variant="ghost" type="submit" aria-label={t('ads.editor.rename')} data-testid="ads-editor-name-save">
          <Icon icon={Check} size="sm" />
        </Button>
        <Button size="icon" variant="ghost" aria-label={t('ads.editor.cancel')} onClick={stop} data-testid="ads-editor-name-cancel">
          <Icon icon={X} size="sm" />
        </Button>
      </form>
    );
  }
  return (
    <div className="flex min-w-0 items-center gap-1">
      <h1 className="truncate text-title-md text-text" data-testid="ads-editor-name">
        {campaign.name}
      </h1>
      {canRename ? (
        <Button
          size="icon-sm"
          variant="ghost"
          aria-label={t('ads.editor.rename')}
          onClick={() => {
            setName(campaign.name);
            setEditing(true);
          }}
          data-testid="ads-editor-rename"
        >
          <Icon icon={Pencil} size="sm" />
        </Button>
      ) : null}
    </div>
  );
}

function Editor({ subAccountId, campaign, sets, ads: running, account, rules }: EditorProps) {
  const { t } = useApp();
  const ads = running.map((a) => (a.askedChange?.creatives ? { ...a, creatives: a.askedChange.creatives } : a));
  const can = useAdCan();
  const mayEdit = can('ad-campaigns.update');
  const act = useAct();
  const navigate = useNavigate();
  const zone = useZone();
  const search: AdEditorSearch = useSearch({ strict: false });
  const [drafts, setDrafts] = useState<Drafts>(NO_DRAFTS);
  const [errors, setErrors] = useState<Record<string, ToolCallError>>({});
  const [busy, setBusy] = useState(false);
  const [scoreOpen, setScoreOpen] = useState(false);
  const review = search.review === true;
  const level: LevelRef = search.ad && ads.some((a) => a.id === search.ad) ? { kind: 'ad', id: search.ad } : search.set && sets.some((s) => s.id === search.set) ? { kind: 'set', id: search.set } : { kind: 'campaign' };
  const score = useToolQuery('ad-campaigns.score', review ? { id: campaign.id } : null);

  const view = merged(campaign, drafts.campaign);
  const levelDirty = (l: LevelRef): boolean => {
    if (l.kind === 'campaign') return isDirty(drafts.campaign, campaign);
    if (l.kind === 'set') {
      const s = sets.find((x) => x.id === l.id);
      return s ? isDirty(drafts.sets[l.id], s) : false;
    }
    const a = ads.find((x) => x.id === l.id);
    return a ? isDirty(drafts.ads[l.id], a) : false;
  };
  const dirty = levelDirty({ kind: 'campaign' }) || sets.some((s) => levelDirty({ kind: 'set', id: s.id })) || ads.some((a) => levelDirty({ kind: 'ad', id: a.id }));
  const seen = (patch: object | undefined, saved: object, fields?: readonly string[]) => Object.keys(changedFields(patch, saved)).some((f) => (fields ? fields.includes(f) : f !== 'name' && f !== 'notes'));
  const asksAgain = ads.some((a) => {
    const set = sets.find((s) => s.id === a.adSetId);
    return (a.approval === 'approved' || a.approval === 'requested')
      && (seen(drafts.campaign, campaign, ['budget', 'budgetAt', 'shareBudget', 'bidding', 'negativeKeywords', 'specialAdCategories']) || (set !== undefined && seen(drafts.sets[set.id], set, ['budget', 'cpcBidMicros', 'startsAt', 'endsAt', 'audienceId', 'targeting'])) || seen(drafts.ads[a.id], a));
  });
  const guard = useLeaveGuard(() => dirty, { save: () => saveAll() });

  const go = (l: LevelRef, keepReview = false) =>
    void navigate({
      to: '/s/$subAccountId/marketing/ad-campaigns/$adCampaignId',
      params: { subAccountId, adCampaignId: campaign.id },
      search: { ...(l.kind === 'set' ? { set: l.id } : {}), ...(l.kind === 'ad' ? { ad: l.id } : {}), ...(keepReview ? { review: true } : {}) },
    });

  const saveAll = async (): Promise<boolean> => {
    setBusy(true);
    const refused: Record<string, ToolCallError> = {};
    const saved: { campaign: boolean; sets: string[]; ads: string[] } = { campaign: false, sets: [], ads: [] };
    const fail = (id: string) => (e: ToolCallError) => {
      refused[id] = e;
      return false;
    };
    const c = changedFields<CampaignPatch>(drafts.campaign, campaign);
    if (Object.keys(c).length > 0) {
      const done = await act({ tool: 'ad-campaigns.update', input: { id: campaign.id, ...c }, done: (r) => t('ads.editor.savedNamed', { name: r.name }), refresh: EDITOR_READS, onError: fail(campaign.id) });
      if (done) saved.campaign = true;
    }
    for (const s of sets) {
      const change = changedFields<SetPatch>(drafts.sets[s.id], s);
      if (Object.keys(change).length === 0) continue;
      const done = await act({ tool: 'ad-sets.update', input: { id: s.id, ...change }, done: (r) => t('ads.editor.savedNamed', { name: r.name }), refresh: EDITOR_READS, onError: fail(s.id) });
      if (done) saved.sets.push(s.id);
    }
    for (const a of ads) {
      const change = changedFields<AdPatch>(drafts.ads[a.id], a);
      if (Object.keys(change).length === 0) continue;
      const done = await act({ tool: 'ads.update', input: { id: a.id, ...change }, done: (r) => t('ads.editor.savedNamed', { name: r.name }), refresh: EDITOR_READS, onError: fail(a.id) });
      if (done) saved.ads.push(a.id);
    }
    setDrafts((now) => ({
      campaign: saved.campaign ? {} : now.campaign,
      sets: Object.fromEntries(Object.entries(now.sets).filter(([id]) => !saved.sets.includes(id))),
      ads: Object.fromEntries(Object.entries(now.ads).filter(([id]) => !saved.ads.includes(id))),
    }));
    setErrors((now) => {
      const next = { ...now };
      for (const id of [...(saved.campaign ? [campaign.id] : []), ...saved.sets, ...saved.ads]) delete next[id];
      return { ...next, ...refused };
    });
    setBusy(false);
    const first = Object.keys(refused)[0];
    if (first !== undefined) {
      go(first === campaign.id ? { kind: 'campaign' } : sets.some((s) => s.id === first) ? { kind: 'set', id: first } : { kind: 'ad', id: first });
      return false;
    }
    return true;
  };

  const openReview = async () => {
    if (dirty && !(await saveAll())) return;
    go(level, true);
  };

  const newSet = async () => {
    setBusy(true);
    const running = campaign.network === 'google-ads' ? sets.find((s) => s.delivery !== 'draft') : undefined;
    const startsAt = running?.startsAt ?? adStart(account, zone);
    const made = await act({
      tool: 'ad-sets.create',
      input: {
        adCampaignId: campaign.id,
        name: t('ads.editor.newSetName', { n: sets.length + 1 }),
        startsAt,
        endsAt: running?.endsAt ?? null,
        pageRef: account.defaultPageRef,
        ...(campaign.budgetAt === 'ad-set' ? { budget: { kind: 'daily' as const, amountMicros: rules.minDailyBudgetMicros } } : {}),
      },
      done: (r) => t('ads.editor.made', { name: r.name }),
      refresh: EDITOR_READS,
    });
    setBusy(false);
    if (made) go({ kind: 'set', id: made.id });
  };
  const newAd = async (setId: string) => {
    setBusy(true);
    const made = await act({ tool: 'ads.create', input: { adSetId: setId, name: t('ads.editor.newAdName', { n: ads.filter((a) => a.adSetId === setId).length + 1 }) }, done: (r) => t('ads.editor.made', { name: r.name }), refresh: EDITOR_READS });
    setBusy(false);
    if (made) go({ kind: 'ad', id: made.id });
  };
  const duplicateSet = async (s: AdSet) => {
    setBusy(true);
    const made = await act({ tool: 'ad-sets.duplicate', input: { id: s.id }, done: (r) => t('ads.editor.made', { name: r.name }), refresh: EDITOR_READS });
    setBusy(false);
    if (made) go({ kind: 'set', id: made.id });
  };
  const duplicateAd = async (a: Ad) => {
    setBusy(true);
    const made = await act({ tool: 'ads.duplicate', input: { id: a.id }, done: (r) => t('ads.editor.made', { name: r.name }), refresh: EDITOR_READS });
    setBusy(false);
    if (made) go({ kind: 'ad', id: made.id });
  };
  const switched = useSwitched();
  const pauseCampaign = (paused: boolean) => void act({ tool: 'ad-campaigns.pause', input: { id: campaign.id, paused }, done: (r) => switched(paused, r), refresh: EDITOR_READS });
  const pauseSet = (s: AdSet, paused: boolean) => void act({ tool: 'ad-sets.pause', input: { id: s.id, paused }, done: (r) => switched(paused, r), refresh: EDITOR_READS });
  const pauseAd = (a: Ad, paused: boolean) => void act({ tool: 'ads.pause', input: { id: a.id, paused }, done: (r) => switched(paused, r), refresh: EDITOR_READS });
  const [removing, setRemoving] = useState<{ kind: 'set'; id: string; name: string; draft: boolean } | { kind: 'ad'; id: string; name: string; draft: boolean } | null>(null);
  const remove = async () => {
    const r = removing;
    setRemoving(null);
    if (r === null) return;
    setBusy(true);
    const input = { id: r.id };
    const done = (x: { name: string }) => t('ads.editor.deletedNamed', { name: x.name });
    const gone = r.kind === 'set' ? await act({ tool: 'ad-sets.delete', input, done, refresh: EDITOR_READS, undoable: false }) : await act({ tool: 'ads.delete', input, done, refresh: EDITOR_READS, undoable: false });
    setBusy(false);
    if (!gone) return;
    setDrafts((now) => {
      const next = { ...now, sets: { ...now.sets }, ads: { ...now.ads } };
      delete next.sets[r.id];
      delete next.ads[r.id];
      return next;
    });
    if (r.draft && (level.kind === 'set' || level.kind === 'ad') && (level.id === r.id || (r.kind === 'set' && ads.some((a) => a.id === level.id && a.adSetId === r.id)))) go({ kind: 'campaign' });
  };

  const fix = (f: ScoreFix) => {
    setScoreOpen(false);
    const id = typeof f.input['id'] === 'string' ? f.input['id'] : null;
    if (f.tool === 'ad-sets.create') void newSet();
    else if (f.tool === 'ads.create') {
      const first = sets[0];
      if (first) void newAd(first.id);
      else void newSet();
    } else if (f.tool === 'ad-sets.update' && id) go({ kind: 'set', id });
    else if (f.tool === 'ads.update' && id) go({ kind: 'ad', id });
    else go({ kind: 'campaign' });
  };

  const live = atNetwork(campaign) && !campaign.outside;
  const openSet = level.kind === 'set' ? sets.find((s) => s.id === level.id) : undefined;
  const openAd = level.kind === 'ad' ? ads.find((a) => a.id === level.id) : undefined;
  const adSet = openAd ? sets.find((s) => s.id === openAd.adSetId) : undefined;
  const levelName = openAd?.name ?? openSet?.name ?? view.name;
  const saveFirst = async () => !dirty || saveAll();

  return (
    <div className="flex h-dvh flex-col bg-bg" data-testid="ads-editor" data-ad-campaign-id={campaign.id} data-review={review || undefined}>
      <header className="z-10 flex h-top-bar shrink-0 items-center gap-3 max-sm:gap-1 bg-surface px-4 shadow-top-bar">
        <BackButton subAccountId={subAccountId} />
        <NameEditor
          key={campaign.name}
          campaign={campaign}
          canRename={mayEdit}
          onRenamed={() =>
            setDrafts((now) => {
              const next = { ...now.campaign };
              delete next.name;
              return { ...now, campaign: next };
            })
          }
        />
        <DeliveryChip delivery={campaign.delivery} />
        <div className="ms-auto flex shrink-0 items-center gap-2">
          {live && can('ad-campaigns.pause') && switchOf(campaign) === 'pause' ? (
            <Button onClick={() => pauseCampaign(true)} data-testid="ads-editor-pause">
              <Icon icon={Pause} size="sm" />
              <span className="max-sm:sr-only">{t('ads.editor.pauseCampaign')}</span>
            </Button>
          ) : null}
          {live && can('ad-campaigns.pause') && switchOf(campaign) === 'resume' ? (
            <Button onClick={() => pauseCampaign(false)} data-testid="ads-editor-resume">
              <Icon icon={Play} size="sm" />
              <span className="max-sm:sr-only">{t('ads.editor.resumeCampaign')}</span>
            </Button>
          ) : null}
          {review ? (
            <Button onClick={() => go(level)} data-testid="ads-editor-back-to-editing">
              <Icon icon={Pencil} size="sm" />
              <span className="max-sm:sr-only">{t('ads.editor.backToEditing')}</span>
            </Button>
          ) : (
            <>
              {mayEdit ? (
              <span className="relative inline-flex">
                <Button disabled={!dirty || busy} onClick={() => void saveAll()} data-testid="ads-editor-save">
                  <Icon icon={Save} size="sm" />
                  <span className="max-sm:sr-only">{t('ads.editor.save')}</span>
                </Button>
                {dirty ? <span className="absolute -end-0.5 -top-0.5 size-2.5 rounded-full bg-accent ring-2 ring-surface" role="img" aria-label={t('ads.editor.unsaved')} data-testid="ads-editor-unsaved" /> : null}
              </span>
              ) : null}
              <Button variant="primary" disabled={busy} onClick={() => void openReview()} data-testid="ads-editor-review-open">
                <Icon icon={Eye} size="sm" className="max-sm:hidden" />
                {t('ads.editor.review')}
              </Button>
            </>
          )}
        </div>
      </header>
      {asksAgain && !review ? <Notice tone="warning" title={t('ads.editor.asksAgain')} className="mx-4 mt-4 shrink-0" data-testid="ads-editor-asks-again" /> : null}
      <div className="flex min-h-0 flex-1 max-lg:flex-col max-lg:overflow-y-auto">
        <aside className="flex w-full shrink-0 flex-col gap-3 p-4 lg:w-92 lg:overflow-y-auto">
          {review ? <ScoreRow query={score} onOpen={() => setScoreOpen(true)} /> : null}
          <EditorTree
            campaign={view}
            sets={sets.map((s) => ({ ...merged(s, drafts.sets[s.id]), ...(drafts.sets[s.id]?.audienceId === undefined ? {} : { audienceLeftOut: null }) }))}
            ads={ads.map((a) => merged(a, drafts.ads[a.id]))}
            open={level}
            dirty={levelDirty}
            onOpen={(l) => go(l)}
            onNewSet={() => void newSet()}
            onNewAd={(id) => void newAd(id)}
            onDuplicateSet={(s) => void duplicateSet(s)}
            onDuplicateAd={(a) => void duplicateAd(a)}
            onPauseSet={pauseSet}
            onPauseAd={pauseAd}
            onRemoveSet={can('ad-sets.delete') ? (s) => setRemoving({ kind: 'set', id: s.id, name: s.name, draft: s.delivery === 'draft' }) : undefined}
            onRemoveAd={can('ads.delete') ? (a) => setRemoving({ kind: 'ad', id: a.id, name: a.name, draft: a.delivery === 'draft' }) : undefined}
            busy={busy}
            readOnly={!mayEdit}
          />
        </aside>
        <main className="min-w-0 flex-1 p-4 lg:overflow-y-auto lg:ps-0" aria-label={levelName}>
          <div className="rounded-lg border border-border bg-surface p-6 max-sm:p-4">
            <div className={level.kind === 'ad' && !review ? 'max-w-312' : 'max-w-212'}>
              <h2 className="sr-only">{levelName}</h2>
              {campaign.outside ? <Notice tone="info" title={t('ads.editor.outside', { network: account.networkLabel })} className="mb-4" /> : null}
              {review ? null : <AskedChange daysIn={adDaysIn(account)} ads={ads.filter((a) => level.kind === 'campaign' || (level.kind === 'set' ? a.adSetId === level.id : a.id === level.id))} />}
              <fieldset disabled={!mayEdit && !review} className="contents" data-read-only={!mayEdit || undefined}>
              {review ? (
                <Review campaign={campaign} sets={sets} ads={running} account={account} rules={rules} onEditAd={(id) => go({ kind: 'ad', id })} onEditSet={(id) => go({ kind: 'set', id })} onEditCampaign={() => go({ kind: 'campaign' })} saveFirst={saveFirst} mayPublish={can('ads.publish')} />
              ) : level.kind === 'campaign' ? (
                <CampaignForm saved={campaign} patch={drafts.campaign} onPatch={(p) => setDrafts((now) => ({ ...now, campaign: p }))} rules={rules} timeZone={account.timeZone} error={errors[campaign.id] ?? null} />
              ) : openSet ? (
                <SetForm key={openSet.id} saved={openSet} patch={drafts.sets[openSet.id] ?? {}} onPatch={(p) => setDrafts((now) => ({ ...now, sets: { ...now.sets, [openSet.id]: p } }))} campaign={view} account={account} rules={rules} error={errors[openSet.id] ?? null} />
              ) : openAd && adSet ? (
                <AdForm
                  key={openAd.id}
                  saved={openAd}
                  patch={drafts.ads[openAd.id] ?? {}}
                  onPatch={(p) => setDrafts((now) => ({ ...now, ads: { ...now.ads, [openAd.id]: p } }))}
                  set={merged(adSet, drafts.sets[adSet.id])}
                  campaign={view}
                  account={account}
                  rules={rules}
                  error={errors[openAd.id] ?? null}
                  saveFirst={saveFirst}
                />
              ) : (
                <Notice tone="warning" title={t('ads.editor.noLevel')} />
              )}
              </fieldset>
            </div>
          </div>
        </main>
      </div>
      <ScoreDrawer open={scoreOpen} onOpenChange={setScoreOpen} query={score} onFix={fix} />
      <Dialog open={removing !== null} onOpenChange={(o) => (o ? null : setRemoving(null))}>
        <DialogContent
          title={t('ads.editor.deleteTitle', { name: removing?.name ?? '' })}
          description={
            removing?.draft
              ? t(removing.kind === 'set' ? 'ads.editor.deleteSetDraft' : 'ads.editor.deleteAdDraft')
              : t(removing?.kind === 'set' ? 'ads.editor.deleteSetLive' : 'ads.editor.deleteAdLive', { network: account.networkLabel })
          }
          closeLabel={t('shell.close')}
          data-testid="ads-editor-delete"
        >
          <div className="flex justify-end gap-2">
            <Button variant="ghost" onClick={() => setRemoving(null)}>
              {t('records.cancel')}
            </Button>
            <Button variant="danger" onClick={() => void remove()} data-testid="ads-editor-delete-confirm">
              {t('ads.editor.delete')}
            </Button>
          </div>
        </DialogContent>
      </Dialog>
      {guard.question}
    </div>
  );
}

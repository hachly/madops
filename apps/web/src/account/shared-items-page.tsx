// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { Badge, Button, Checkbox, Combobox, EmptyState, FieldRow, Icon, Input, Notice, PageHeader, Select, SelectContent, SelectItem, SelectTrigger, SelectValue, Sheet, SheetContent, Switch, fold } from '@mados/ui';
import { Plus, Share2 } from 'lucide-react';
import { useEffect, useState } from 'react';
import { ApiProvider, useApi, useToolQuery, useEvery } from '../api/api-context.tsx';
import { useBoot } from '../api/boot.ts';
import type { ToolCallError } from '../api/tools.ts';
import { useApp } from '../app-context.tsx';
import type { MessageKey } from '../i18n/translator.ts';
import { accountLabel } from '../messaging/phone/types.ts';
import { Pager, useCursorPages } from '../shared/pages.tsx';
import { PersonPicker } from '../shared/people.tsx';
import { useSettingsChange } from '../settings/access.tsx';
import { useToast } from '../shell/toasts.tsx';
import { errorOf, FormDialog, Loaded } from './parts.tsx';

const KINDS = ['pipeline', 'workflow', 'calendar', 'role', 'custom-value', 'email-template', 'snippet', 'form', 'live-ai-agent', 'dashboard', 'project-template', 'ai-skill', 'campaign-template', 'document-template', 'help-article', 'site'] as const;
type Kind = (typeof KINDS)[number];
const CARD_ONLY: readonly string[] = ['site'];

interface Copy {
  subAccountId: string;
  objectId: string;
  version: number;
  state: 'following' | 'overridden';
  readOnly: boolean;
  enabled: boolean;
  bindings: { name: string; kind: string; value: string | null }[];
}

interface LinkResult {
  subAccountId: string;
  ok: boolean;
  error: { message: string } | null;
}

const READS = ['shared-items.list', 'shared-items.get'] as const;
const kindWords = (kind: string) => `shared.kind.${kind}` as MessageKey;
const PUSH_TONE = { running: 'accent', paused: 'warning', finished: 'success', 'rolled-back': 'neutral' } as const;
const RESULT_TONE = { pending: 'neutral', updated: 'success', skipped: 'neutral', failed: 'danger', 'rolled-back': 'neutral' } as const;

function useSubAccountNames() {
  const boot = useBoot();
  const list = boot.data?.may.includes('clients.list') ? boot.data.session.subAccounts : [];
  return { list, name: (id: string) => list.find((c) => c.id === id)?.name ?? id };
}

export function SharedItemsPage() {
  const { t, format } = useApp();
  const [kind, setKind] = useState<Kind | 'all'>('all');
  const items = useToolQuery('shared-items.list', kind === 'all' ? {} : { kind });
  const subAccounts = useSubAccountNames();
  const [sharing, setSharing] = useState(false);
  const [open, setOpen] = useState<string | null>(null);
  return (
    <div className="flex flex-col" data-testid="shared-items">
      <PageHeader
        title={t('shared.title')}
        actions={
          <Button variant="primary" onClick={() => setSharing(true)} disabled={subAccounts.list.length === 0} data-testid="shared-create-open">
            <Icon icon={Plus} size="sm" />
            {t('shared.create')}
          </Button>
        }
      />
      <div className="flex flex-col gap-4 px-4 pt-4 pb-8 md:px-6">
        <Select value={kind} onValueChange={(v) => setKind(KINDS.find((k) => k === v) ?? 'all')}>
          <SelectTrigger className="w-full sm:w-56" aria-label={t('shared.filter')} data-testid="shared-kind-filter">
            <SelectValue />
          </SelectTrigger>
          <SelectContent>
            <SelectItem value="all">{t('shared.allKinds')}</SelectItem>
            {KINDS.map((k) => (
              <SelectItem key={k} value={k}>
                {t(kindWords(k))}
              </SelectItem>
            ))}
          </SelectContent>
        </Select>
        <Loaded query={items} rows={3}>
          {(data) =>
            data.items.length === 0 ? (
              <EmptyState icon={Share2} title={t('shared.empty')} />
            ) : (
              <ul className="flex flex-col divide-y divide-border rounded-md border border-border bg-surface" data-testid="shared-list">
                {data.items.map((i) => (
                  <li key={i.id}>
                    <button type="button" onClick={() => setOpen(i.id)} className="flex w-full flex-wrap items-center gap-x-3 gap-y-1 px-3 py-2.5 text-start hover:bg-surface-hover" data-testid="shared-row" data-item={i.name}>
                      <span className="text-body-medium text-text">{i.name}</span>
                      <Badge>{t(kindWords(i.kind))}</Badge>
                      {i.locked ? <Badge tone="warning">{t('shared.locked')}</Badge> : null}
                      <span className="ms-auto text-small text-text-muted">
                        {t('shared.summary', { version: format.number(i.version), count: format.number(i.copies.length) })}
                      </span>
                    </button>
                  </li>
                ))}
              </ul>
            )
          }
        </Loaded>
      </div>
      {sharing ? <ShareDialog subAccounts={subAccounts.list} onClose={() => setSharing(false)} onMade={(id) => setOpen(id)} /> : null}
      <ItemPanel id={open} name={subAccounts.name} all={subAccounts.list} onClose={() => setOpen(null)} />
    </div>
  );
}

function ShareDialog({ subAccounts, onClose, onMade }: { subAccounts: { id: string; name: string }[]; onClose: () => void; onMade: (id: string) => void }) {
  const { t } = useApp();
  const api = useApi();
  const toast = useToast();
  const [selectedSource, setFrom] = useState(subAccounts[0]?.id ?? '');
  const from = subAccounts.some((c) => c.id === selectedSource) ? selectedSource : '';
  const [kind, setKind] = useState<Kind>('pipeline');
  const [objectId, setObjectId] = useState('');
  const [name, setName] = useState('');
  const sources = useToolQuery('shared-items.sources.list', from ? { subAccountId: from, kind } : null);
  const objects = sources.data?.objects ?? [];
  const pick = (id: string) => {
    setObjectId(id);
    setName(objects.find((o) => o.id === id)?.name ?? '');
  };
  return (
    <FormDialog
      open
      onClose={onClose}
      testId="shared-create"
      title={t('shared.create')}
      submit={t('shared.createSubmit')}
      disabled={!from || !objectId || !name.trim()}
      fields={['name', 'kind']}
      onSubmit={async () => {
        try {
          const { data: made } = await api.change('shared-items.create', { kind, name: name.trim(), from: { subAccountId: from, objectId } });
          api.cache.invalidate(...READS);
          toast({ message: t('shared.made', { name: made.name }) });
          onMade(made.id);
          return null;
        } catch (caught) {
          return errorOf(caught);
        }
      }}
    >
      {(error) => (
        <>
          <FieldRow label={t('shared.from')} htmlFor="shared-from">
            <Combobox
              id="shared-from"
              value={from || null}
              onValueChange={(id) => {
                setFrom(id ?? '');
                pick('');
              }}
              options={subAccounts.map((c) => ({ id: c.id, label: c.name }))}
              text={{ label: t('shared.from'), placeholder: t('menuLayouts.find'), search: t('menuLayouts.find'), empty: t('agency.rebilling.noMatch') }}
            />
          </FieldRow>
          <FieldRow label={t('shared.kind')} htmlFor="shared-kind" error={error?.fieldMessage('kind') ?? null}>
            <Select
              value={kind}
              onValueChange={(v) => {
                setKind(KINDS.find((k) => k === v) ?? 'pipeline');
                pick('');
              }}
            >
              <SelectTrigger id="shared-kind">
                <SelectValue />
              </SelectTrigger>
              <SelectContent>
                {KINDS.map((k) => (
                  <SelectItem key={k} value={k}>
                    {t(kindWords(k))}
                  </SelectItem>
                ))}
              </SelectContent>
            </Select>
          </FieldRow>
          <FieldRow label={t('shared.object')} htmlFor="shared-object" error={sources.error?.message ?? null}>
            <Select value={objectId} onValueChange={pick} disabled={objects.length === 0}>
              <SelectTrigger id="shared-object">
                <SelectValue placeholder={sources.loading ? t('shared.loading') : objects.length === 0 ? t('shared.none') : t('shared.choose')} />
              </SelectTrigger>
              <SelectContent>
                {objects.map((o) => (
                  <SelectItem key={o.id} value={o.id}>
                    {o.name}
                  </SelectItem>
                ))}
              </SelectContent>
            </Select>
          </FieldRow>
          <FieldRow label={t('shared.name')} htmlFor="shared-name" error={error?.fieldMessage('name') ?? null}>
            <Input id="shared-name" value={name} onChange={(e) => setName(e.target.value)} />
          </FieldRow>
        </>
      )}
    </FormDialog>
  );
}

function ItemPanel({ id, name, all, onClose }: { id: string | null; name: (id: string) => string; all: { id: string; name: string }[]; onClose: () => void }) {
  const { t, format } = useApp();
  const api = useApi();
  const toast = useToast();
  const { change } = useSettingsChange();
  const item = useToolQuery('shared-items.get', id ? { id } : null);
  const [filter, setFilter] = useState('');
  const pages = useCursorPages(JSON.stringify([id, filter]));
  const [adding, setAdding] = useState<string[]>([]);
  const [failures, setFailures] = useState<LinkResult[]>([]);
  const [pushId, setPushId] = useState<string | null>(null);
  const [choosing, setChoosing] = useState<string | null>(null);
  const [error, setError] = useState<ToolCallError | null>(null);
  const [busy, setBusy] = useState(false);
  const i = item.data && item.data.id === id ? item.data : null;
  const linked = new Set(i?.copies.map((c) => c.subAccountId) ?? []);
  const unlinked = all.filter((s) => !linked.has(s.id));
  const query = fold(filter.trim());
  const matches = query ? unlinked.filter((s) => fold(s.name).includes(query)) : unlinked;
  const offset = Number(pages.cursor ?? 0);
  const pageSize = 50;
  const selected = new Set(adding);
  const targets = unlinked.filter((s) => selected.has(s.id)).map((s) => s.id);

  const behind = (c: Copy) => c.state === 'following' && (c.version < (i?.version ?? 0) || c.bindings.some((b) => b.kind === 'custom-value' && b.value === null));
  const run = async (fn: () => Promise<void>) => {
    setBusy(true);
    setError(null);
    try {
      await fn();
    } catch (caught) {
      setError(errorOf(caught));
    }
    setBusy(false);
  };
  const link = () =>
    run(async () => {
      if (!i || targets.length === 0) return;
      const { data } = await api.change('shared-items.link', { id: i.id, subAccountIds: targets });
      api.cache.invalidate(...READS);
      setFailures(data.results.filter((r) => !r.ok));
      setAdding([]);
      toast({ message: t('shared.linked', { count: format.number(data.results.filter((r) => r.ok).length) }) });
    });
  const choose = (copy: Copy, chosen: Record<string, string>) =>
    run(async () => {
      if (!i) return;
      try {
        if (copy.state === 'overridden') await api.change('shared-items.follow', { id: i.id, subAccountId: copy.subAccountId, bindings: chosen });
        else await api.change('shared-items.link', { id: i.id, subAccountIds: [copy.subAccountId], bindings: { [copy.subAccountId]: chosen } });
      } finally {
        api.cache.invalidate(...READS);
      }
      setChoosing(null);
      toast({ message: t(copy.state === 'overridden' ? 'shared.followed' : 'shared.chosen', { name: name(copy.subAccountId) }) });
    });
  const push = () =>
    run(async () => {
      if (!i) return;
      const { data } = await api.change('shared-items.push', { id: i.id });
      setPushId(data.push.id);
      api.cache.invalidate(...READS, 'shared-items.pushes.get');
    });
  const publishFrom = (copy: Copy) =>
    run(async () => {
      if (!i) return;
      const { data } = await api.change('shared-items.publish', { id: i.id, fromSubAccountId: copy.subAccountId });
      if (data.push) setPushId(data.push.id);
      api.cache.invalidate(...READS, 'shared-items.pushes.get');
      toast({ message: t('shared.published', { version: format.number(i.version + 1) }) });
    });

  return (
    <Sheet
      open={id !== null}
      onOpenChange={(next) => {
        if (!next) {
          setPushId(null);
          setFailures([]);
          setError(null);
          setAdding([]);
          setChoosing(null);
          setFilter('');
          onClose();
        }
      }}
    >
      <SheetContent title={i?.name ?? t('shared.title')} {...(i ? { description: `${t(kindWords(i.kind))} · ${t('shared.version', { version: format.number(i.version) })}` } : {})} closeLabel={t('shell.close')} className="w-full overflow-y-auto sm:w-120" data-testid="shared-item">
        <Loaded query={item} rows={4}>
          {() =>
            i === null ? null : (
              <div className="flex flex-col gap-5">
                {error ? <Notice tone="danger" title={t('account.refused')} description={error.message} data-testid="shared-refused" /> : null}
                <label className="flex items-start gap-3 text-body text-text">
                  <Switch
                    checked={i.locked}
                    aria-label={t('shared.lock')}
                    data-testid="shared-lock"
                    onCheckedChange={(locked) => void change({ tool: 'shared-items.lock', input: { id: i.id, locked }, refresh: READS, manage: false, done: () => (locked ? t('shared.lockedDone') : t('shared.unlockedDone')) })}
                  />
                  <span className="flex flex-col">
                    {t('shared.lock')}
                    <span className="text-small text-text-muted">{t('shared.lockHint')}</span>
                  </span>
                </label>
                <div className="flex flex-wrap gap-2">
                  <Button variant="primary" disabled={busy || !i.copies.some(behind)} onClick={() => void push()} data-testid="shared-push">
                    {t('shared.push', { version: format.number(i.version) })}
                  </Button>
                  {i.copies.length > 0 && !i.copies.some(behind) ? (
                    <span className="self-center text-small text-text-muted">{t('shared.upToDate')}</span>
                  ) : null}
                </div>
                {pushId ? <PushCard id={pushId} name={name} /> : null}
                {i.copies.length === 0 ? null : (
                <section className="flex flex-col gap-2">
                  <h3 className="text-small-medium text-text-secondary">{t('shared.copies')}</h3>
                  <ul className="flex flex-col divide-y divide-border rounded-md border border-border" data-testid="shared-copies">
                    {i.copies.map((c) => {
                      const missing = (value: boolean) => c.bindings.filter((b) => b.value === null && (b.kind === 'custom-value') === value).map((b) => (b.kind in CHOICES ? t(choiceLabel(b)) : b.name));
                      const waiting = missing(false);
                      const values = missing(true);
                      return (
                        <li key={c.subAccountId} className="flex flex-col gap-2 px-3 py-2" data-testid="shared-copy" data-sub-account={name(c.subAccountId)} data-state={c.state}>
                          <div className="flex flex-wrap items-center gap-2">
                            <span className="text-body-medium text-text">{name(c.subAccountId)}</span>
                            {c.state === 'following' ? null : <Badge tone="warning">{t(`shared.state.${c.state}` as MessageKey)}</Badge>}
                            <span className="text-small text-text-muted">{t('shared.version', { version: format.number(c.version) })}</span>
                          </div>
                          {c.state === 'following' && c.switchedOff ? <p className="text-small text-text-muted">{t('shared.switchedOff')}</p> : null}
                          {c.state === 'following' && waiting.length > 0 ? <p className="text-small text-warning">{t(c.enabled || c.switchedOff ? 'shared.waitingNext' : 'shared.waiting', { bindings: format.list(waiting) })}</p> : null}
                          {c.state === 'following' && waiting.length === 0 && !c.switchedOff && c.whyOff ? <p className="text-small text-warning">{c.whyOff}</p> : null}
                          {values.length > 0 ? <p className="text-small text-warning">{t('shared.values', { names: format.list(values) })}</p> : null}
                          {choosing === c.subAccountId ? (
                            <ApiProvider session={api.session} subAccountId={c.subAccountId}>
                              <CopyChoices copy={c} busy={busy} onSave={(chosen) => void choose(c, chosen)} onCancel={() => setChoosing(null)} />
                            </ApiProvider>
                          ) : (
                            <div className="flex flex-wrap gap-1">
                              {c.state === 'following' && choicesOf(c).length > 0 ? (
                                <Button size="sm" variant={waiting.length > 0 ? 'secondary' : 'ghost'} onClick={() => setChoosing(c.subAccountId)} data-testid="shared-choose">
                                  {t('shared.choices')}
                                </Button>
                              ) : null}
                              {c.state === 'overridden' ? (
                                <Button size="sm" variant="ghost" disabled={busy} onClick={() => (choicesOf(c).some((b) => b.value === null) ? setChoosing(c.subAccountId) : void change({ tool: 'shared-items.follow', input: { id: i.id, subAccountId: c.subAccountId }, refresh: READS, manage: false, done: () => t('shared.followed', { name: name(c.subAccountId) }) }))} data-testid="shared-follow">
                                  {t('shared.follow')}
                                </Button>
                              ) : null}
                              {CARD_ONLY.includes(i.kind) ? null : (
                                <Button size="sm" variant="ghost" disabled={busy} onClick={() => void publishFrom(c)} data-testid="shared-publish-from">
                                  {t('shared.publishFrom')}
                                </Button>
                              )}
                              <Button size="sm" variant="ghost" disabled={busy} onClick={() => void change({ tool: 'shared-items.unlink', input: { id: i.id, subAccountIds: [c.subAccountId] }, refresh: READS, manage: false, done: () => t('shared.unlinked', { name: name(c.subAccountId) }) })} data-testid="shared-unlink">
                                {t('shared.unlink')}
                              </Button>
                            </div>
                          )}
                        </li>
                      );
                    })}
                  </ul>
                </section>
                )}
                {unlinked.length > 0 ? (
                  <section className="flex flex-col gap-2" data-testid="shared-link">
                    <h3 className="text-small-medium text-text-secondary">{t('shared.linkTo')}</h3>
                    <Input value={filter} onChange={(e) => setFilter(e.target.value)} aria-label={t('menuLayouts.find')} placeholder={t('menuLayouts.find')} />
                    <div className="flex flex-col gap-2 rounded-md border border-border p-3">
                      {matches.slice(offset, offset + pageSize).map((s) => (
                        <label key={s.id} className="flex items-center gap-2 text-body text-text">
                          <Checkbox checked={adding.includes(s.id)} onCheckedChange={(on) => setAdding((now) => (on === true ? [...now, s.id] : now.filter((x) => x !== s.id)))} data-sub-account={s.name} />
                          {s.name}
                        </label>
                      ))}
                    </div>
                    <Pager page={pages.page} nextCursor={offset + pageSize < matches.length ? String(offset + pageSize) : null} onNext={pages.next} onPrevious={pages.previous} testId="shared-link-pages" />
                    <Button className="self-start" disabled={busy || targets.length === 0} onClick={() => void link()} data-testid="shared-link-submit">
                      {targets.length === 0 ? t('shared.linkNone') : t('shared.link', { count: format.number(targets.length) })}
                    </Button>
                  </section>
                ) : null}
                {failures.length > 0 ? (
                  <Notice tone="warning" title={t('shared.notLinked')} data-testid="shared-link-failures" description={failures.map((f) => `${name(f.subAccountId)}: ${f.error?.message ?? ''}`).join(' ')} />
                ) : null}
              </div>
            )
          }
        </Loaded>
      </SheetContent>
    </Sheet>
  );
}

const CHOICES = { 'phone-number': 'shared.choice.phone-number', 'channel-account': 'shared.choice.channel-account', user: 'shared.choice.user' } as const satisfies Record<string, MessageKey>;
type Choice = Copy['bindings'][number] & { kind: keyof typeof CHOICES };
const choiceLabel = (b: Copy['bindings'][number]) => (b.name === 'ad-account' ? 'shared.choice.ad-account' : CHOICES[b.kind as Choice['kind']]);
const choicesOf = (copy: Copy) => copy.bindings.filter((b): b is Choice => b.kind in CHOICES);

function AccountPicker({ of, value, onChange, label }: { of: 'sms' | 'channels' | 'ads'; value: string | null; onChange: (id: string | null) => void; label: string }) {
  const { t } = useApp();
  const accounts = useToolQuery('channel-accounts.list', of === 'ads' ? null : of === 'sms' ? { channel: 'sms' } : {});
  const ads = useToolQuery('ad-accounts.list', of === 'ads' ? {} : null);
  const options = [
    ...(accounts.data?.channelAccounts ?? []).filter((a) => a.id === value || (a.status === 'healthy' && (of !== 'sms' || a.abilities.includes('sms')))).map((a) => ({ id: a.id, label: accountLabel(a) })),
    ...(ads.data?.adAccounts ?? []).filter((a) => a.id === value || a.status !== 'disconnected').map((a) => ({ id: a.id, label: `${a.name} (${a.networkLabel})` })),
  ];
  const saved = options.find((o) => o.id === value);
  return (
    <Combobox
      options={options}
      value={value}
      onValueChange={onChange}
      loading={of === 'ads' ? ads.loading : accounts.loading}
      {...(saved ? { valueLabel: saved.label } : {})}
      text={{ label, placeholder: t('shared.choose'), search: t('menuLayouts.find'), empty: (accounts.error ?? ads.error)?.message ?? t('shared.none'), loading: t('shared.loading') }}
    />
  );
}

function CopyChoices({ copy, busy, onSave, onCancel }: { copy: Copy; busy: boolean; onSave: (chosen: Record<string, string>) => void; onCancel: () => void }) {
  const { t } = useApp();
  const [picked, setPicked] = useState<Record<string, string>>({});
  const choices = choicesOf(copy).map((c) => ({ ...c, now: picked[c.name] ?? c.value }));
  const asked = Object.fromEntries(Object.entries(picked).filter(([name]) => choices.some((c) => c.name === name)));
  return (
    <div className="flex flex-col gap-3" data-testid="shared-choices">
      {choices.map((c) => {
        const label = t(choiceLabel(c));
        const pick = { value: c.now, label, onChange: (id: string | null) => (id === null ? undefined : setPicked((all) => ({ ...all, [c.name]: id }))) };
        return (
          <FieldRow key={c.name} label={label}>
            {c.kind === 'user' ? <PersonPicker {...pick} /> : <AccountPicker of={c.name === 'ad-account' ? 'ads' : c.kind === 'phone-number' ? 'sms' : 'channels'} {...pick} />}
          </FieldRow>
        );
      })}
      <div className="flex gap-1">
        <Button size="sm" variant="primary" disabled={busy || choices.some((c) => c.now === null) || choices.every((c) => c.now === c.value)} onClick={() => onSave(asked)} data-testid="shared-choices-save">
          {t(copy.state === 'overridden' ? 'shared.follow' : 'shell.menu.save')}
        </Button>
        <Button size="sm" variant="ghost" onClick={onCancel}>
          {t('records.cancel')}
        </Button>
      </div>
    </div>
  );
}

function PushCard({ id, name }: { id: string; name: (id: string) => string }) {
  const { t, format } = useApp();
  const api = useApi();
  const { change } = useSettingsChange();
  const push = useToolQuery('shared-items.pushes.get', { id });
  const running = push.data?.status === 'running';
  useEvery(running, push.refresh);
  const settled = push.data !== undefined && !running;
  useEffect(() => {
    if (settled) api.cache.invalidate(...READS);
  }, [settled, api]);
  const p = push.data;
  if (!p) return null;
  const refreshAll = [...READS, 'shared-items.pushes.get'];
  return (
    <section className="flex flex-col gap-2 rounded-md border border-border p-3" data-testid="shared-push-card" data-status={p.status}>
      <div className="flex flex-wrap items-center gap-2">
        <span className="text-body-medium text-text">{t('shared.pushOf', { version: format.number(p.version) })}</span>
        <Badge tone={PUSH_TONE[p.status]}>{t(`shared.push.${p.status}` as MessageKey)}</Badge>
      </div>
      <ul className="flex flex-col gap-1">
        {p.results.map((r) => (
          <li key={r.subAccountId} className="flex flex-wrap items-center gap-2 text-small" data-testid="shared-push-result" data-status={r.status}>
            <span className="text-text">{name(r.subAccountId)}</span>
            {r.status === 'updated' ? null : <Badge tone={RESULT_TONE[r.status]}>{t(`shared.result.${r.status}` as MessageKey)}</Badge>}
            {r.reason ? <span className="text-text-muted">{r.reason}</span> : null}
          </li>
        ))}
      </ul>
      <div className="flex flex-wrap gap-1">
        {p.status === 'running' || p.status === 'paused' ? (
          <Button size="sm" variant="ghost" onClick={() => void change({ tool: 'shared-items.pushes.pause', input: { id: p.id, ...(p.status === 'paused' ? { resume: true } : {}) }, refresh: refreshAll, manage: false, done: () => (p.status === 'paused' ? t('shared.resumed') : t('shared.paused')) })} data-testid="shared-push-pause">
            {p.status === 'paused' ? t('shared.resume') : t('shared.pause')}
          </Button>
        ) : null}
        {p.status !== 'rolled-back' ? (
          <Button size="sm" variant="ghost" onClick={() => void change({ tool: 'shared-items.pushes.rollback', input: { id: p.id }, refresh: refreshAll, manage: false, done: () => t('shared.rolledBack') })} data-testid="shared-push-rollback">
            {t('shared.rollback')}
          </Button>
        ) : null}
      </div>
    </section>
  );
}

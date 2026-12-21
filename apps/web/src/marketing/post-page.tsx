// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { Badge, Button, Card, Dialog, DialogContent, Icon, Input, Label, Notice, PageHeader, Select, SelectContent, SelectItem, SelectTrigger, SelectValue, Switch, Tag, Textarea, cn } from '@mados/ui';
import { useNavigate, useParams, useSearch } from '@tanstack/react-router';
import { ArrowLeft, CalendarClock, ExternalLink, ImagePlus, LayoutTemplate, Repeat, RotateCcw, Save, Send, Share2, Trash2, X } from 'lucide-react';
import { useEffect, useRef, useState } from 'react';
import { useApi, useOptionalApi, useToolQuery } from '../api/api-context.tsx';
import type { ToolCallError } from '../api/tools.ts';
import { useApp } from '../app-context.tsx';
import { fromZonedInput, toZonedInput } from '../i18n/format.ts';
import type { MessageKey } from '../i18n/translator.ts';
import { MediaPicker } from '../money/media-picker.tsx';
import { ReadState, errorOf, useAct } from '../money/common.tsx';
import { SaveAsTemplateDialog } from '../shared/templates/save-as-template.tsx';
import { WriteWithAi, textareaAdapter } from '../shared/write-with-ai.tsx';
import { CustomValuePicker, FilledPreview, useFilled } from './post-values.tsx';
import { fieldById } from '../money/email/write-adapters.ts';
import { ModulePage } from '../pages/module-page.tsx';
import { ApprovalBadge, ApprovalCard, ApprovalRequired, StatusBadge, useZone, useZonedFormat } from './common.tsx';
import { PostPreview, type PreviewAccount } from './post-preview.tsx';
import { CAMPAIGN_READS, NOT_GONE, type PostMedia, type SocialPost } from './types.ts';
import { type PostSearch } from './search.ts';
import { mediaInput, optionsOf, tailoredWords, versionsInput, type Options } from './post-versions.ts';
import { PostSettings, type SettingsAccount } from './post-settings.tsx';

const SERIES_OPEN: readonly string[] = ['draft', 'scheduled', 'waiting-approval'];

export function PostScreen() {
  const { subAccountId, postId } = useParams({ strict: false });
  const api = useOptionalApi();
  if (!api || !subAccountId || !postId) return <ModulePage module="marketing" />;
  return <Post key={`${subAccountId}:${postId}`} subAccountId={subAccountId} postId={postId} />;
}

interface Draft {
  accountIds: string[];
  text: string;
  media: PostMedia[];
  link: string;
  firstComment: string;
  tailor: boolean;
  versions: Record<string, string>;
  options: Record<string, Options>;
  notes: string;
  tags: string[];
  at: string;
  repeat: 'none' | 'day' | 'week' | 'month' | 'year';
  repeatCount: number;
}

const emptyDraft = (at: string): Draft => ({ accountIds: [], text: '', media: [], link: '', firstComment: '', tailor: false, versions: {}, options: {}, notes: '', tags: [], at, repeat: 'none', repeatCount: 4 });

function draftOf(post: SocialPost, zone: string): Draft {
  const tailored = Object.entries(post.versions).filter(([, v]) => typeof v.text === 'string');
  return {
    accountIds: post.accountIds,
    text: post.text,
    media: post.media,
    link: post.link ?? '',
    firstComment: post.firstComment ?? '',
    tailor: tailored.length > 0,
    versions: Object.fromEntries(tailored.map(([id, v]) => [id, v.text ?? ''])),
    options: optionsOf(post.versions),
    notes: post.notes,
    tags: post.tags,
    at: post.scheduledAt ? toZonedInput(post.scheduledAt, zone) : '',
    repeat: 'none',
    repeatCount: 4,
  };
}

function Post({ subAccountId, postId }: { subAccountId: string; postId: string }) {
  const { t } = useApp();
  const api = useApi();
  const navigate = useNavigate();
  const act = useAct();
  const search: PostSearch = useSearch({ strict: false });
  const zone = useZone();
  const isNew = postId === 'new';
  const post = useToolQuery('social.posts.get', isNew ? null : { id: postId });
  const accounts = useToolQuery('social-accounts.list', {});
  const networks = useToolQuery('social-accounts.networks', {});
  const [draft, setDraft] = useState<Draft>(() => emptyDraft(search.day ? `${search.day}T09:00` : ''));
  const [loadedVersion, setLoadedVersion] = useState<string | null>(null);
  const [problems, setProblems] = useState<{ accountId: string | null; path: string; message: string }[]>([]);
  const [error, setError] = useState<ToolCallError | null>(null);
  const [busy, setBusy] = useState(false);
  const [picking, setPicking] = useState(false);
  const [deleting, setDeleting] = useState(false);
  const [tagText, setTagText] = useState('');
  const [savingTemplate, setSavingTemplate] = useState(false);
  const [scope, setScope] = useState<'this' | 'following'>('this');

  useEffect(() => {
    const p = post.data;
    if (!p) return;
    const version = `${p.id}:${p.updatedAt}`;
    if (version !== loadedVersion) {
      setDraft(draftOf(p, zone));
      setLoadedVersion(version);
    }
  }, [post.data, zone, loadedVersion]);

  const all = accounts.data?.accounts ?? [];
  const usable = all.filter((a) => a.status !== 'disconnected' || draft.accountIds.includes(a.id));
  const ruleOf = (accountId: string) => {
    const a = all.find((x) => x.id === accountId);
    return networks.data?.networks.find((n) => n.name === a?.network)?.rules;
  };
  const chosenRules = draft.accountIds.map(ruleOf).filter((r) => r !== undefined);
  const maxText = chosenRules.reduce<number | null>((least, r) => (least === null || r.maxText < least ? r.maxText : least), null);
  const takesComment = chosenRules.some((r) => r.firstComment);
  const showsComment = takesComment || (post.data?.firstComment ?? '') !== '';
  const skipsComment = draft.accountIds.filter((id) => ruleOf(id)?.firstComment === false);
  const p = post.data;
  const occurrences = p?.series?.occurrences ?? [];
  const place = occurrences.findIndex((o) => o.id === p?.id);
  const later = place === -1 ? [] : occurrences.slice(place + 1).filter((o) => SERIES_OPEN.includes(o.status));
  const following = scope === 'following' && later.length > 0;
  const settingsAccounts: SettingsAccount[] = draft.accountIds.flatMap((id) => {
    const a = all.find((x) => x.id === id);
    const network = networks.data?.networks.find((n) => n.name === a?.network);
    if (!a || !network || network.settings.length === 0) return [];
    return [{ id, name: a.name, networkLabel: network.label, settings: network.settings, media: [...new Set((p?.versions[id]?.media ?? draft.media).map((m) => m.kind))] }];
  });
  const outside = p?.outside === true;
  const open = isNew || (p !== undefined && NOT_GONE.includes(p.status) && !outside);
  const failedTargets = p?.targets.filter((x) => x.status === 'failed') ?? [];
  const set = (change: Partial<Draft>) => setDraft((d) => ({ ...d, ...change }));
  const draftNow = useRef(draft);
  draftNow.current = draft;
  const textField = useRef<HTMLTextAreaElement | null>(null);
  const writeText = (next: string) => {
    draftNow.current = { ...draftNow.current, text: next };
    set({ text: next });
  };
  const insertField = (field: string) => {
    const el = textField.current;
    const words = draftNow.current.text;
    const from = el?.selectionStart ?? words.length;
    const to = el?.selectionEnd ?? from;
    writeText(`${words.slice(0, from)}${field}${words.slice(to)}`);
    requestAnimationFrame(() => {
      el?.focus();
      el?.setSelectionRange(from + field.length, from + field.length);
    });
  };
  const versionAdapter = (id: string) =>
    textareaAdapter(
      fieldById(`version-${id}`, HTMLTextAreaElement),
      () => draftNow.current.versions[id] ?? draftNow.current.text,
      (next) => {
        const versions = { ...draftNow.current.versions, [id]: next };
        draftNow.current = { ...draftNow.current, versions };
        set({ versions });
      },
    );
  const zf = useZonedFormat(zone);
  const previews: PreviewAccount[] = draft.accountIds.map((id) => {
    const a = all.find((x) => x.id === id);
    const kept = p?.versions[id];
    const comment = kept?.firstComment !== undefined ? kept.firstComment : draft.firstComment.trim() || null;
    return { id, name: a?.name ?? t('marketing.post.unknownAccount'), networkLabel: a?.networkLabel ?? '', rules: ruleOf(id), text: draft.tailor ? (draft.versions[id] ?? draft.text) : draft.text, media: kept?.media ?? draft.media, firstComment: comment };
  });
  const filled = useFilled([draft.text, draft.firstComment, ...previews.flatMap((x) => [x.text, x.firstComment ?? ''])]);
  const asGoes = (words: string) => filled.get(words)?.filled ?? words;
  const counted = (words: string) => [...asGoes(words)].length;
  const previewsAsGoing = previews.map((x) => ({ ...x, text: asGoes(x.text), firstComment: x.firstComment === null ? null : asGoes(x.firstComment) }));
  const previewAt = draft.at ? fromZonedInput(draft.at, zone) : null;
  const nameOf = (id: string) => all.find((a) => a.id === id)?.name ?? t('marketing.post.unknownAccount');
  const networkOf = (id: string) => networks.data?.networks.find((n) => n.name === all.find((a) => a.id === id)?.network)?.label ?? nameOf(id);

  const loaded = p ? draftOf(p, zone) : null;
  const input = () => {
    const versions = versionsInput({
      accountIds: draft.accountIds,
      words: tailoredWords(draft.accountIds, draft.tailor, draft.versions, draft.text),
      loadedWords: loaded ? tailoredWords(loaded.accountIds, loaded.tailor, loaded.versions, loaded.text) : {},
      options: draft.options,
      loadedOptions: loaded?.options ?? {},
      stored: p?.versions ?? {},
    });
    return {
      accountIds: draft.accountIds,
      text: draft.text,
      media: draft.media.map(mediaInput),
      link: draft.link.trim() || null,
      ...(showsComment ? { firstComment: draft.firstComment.trim() || null } : {}),
      ...(versions === undefined ? {} : { versions }),
      notes: draft.notes,
      tags: draft.tags,
    };
  };

  const changed = () => {
    const all = input();
    if (!p) return all;
    const same = (a: unknown, b: unknown) => JSON.stringify(a) === JSON.stringify(b);
    return {
      ...(same(all.accountIds, p.accountIds) ? {} : { accountIds: all.accountIds }),
      ...(all.text === p.text ? {} : { text: all.text }),
      ...(same(all.media, p.media.map(mediaInput)) ? {} : { media: all.media }),
      ...(all.link === (p.link ?? null) ? {} : { link: all.link }),
      ...(all.firstComment === undefined || all.firstComment === (p.firstComment ?? null) ? {} : { firstComment: all.firstComment }),
      ...(all.versions === undefined ? {} : { versions: all.versions }),
      ...(all.notes === p.notes ? {} : { notes: all.notes }),
      ...(same(all.tags, p.tags) ? {} : { tags: all.tags }),
    };
  };

  const fail = (e: ToolCallError) => {
    setError(e);
    return e.code !== 'approval_required' ? false : true;
  };

  const save = async (): Promise<string | null> => {
    setError(null);
    if (outside && p) {
      const done = await act({ tool: 'social.posts.update', input: { id: p.id, notes: draft.notes, tags: draft.tags }, done: () => t('marketing.post.saved'), refresh: [...CAMPAIGN_READS], onError: fail });
      return done ? p.id : null;
    }
    if (isNew) {
      const made = await act({ tool: 'social.posts.create', input: input(), done: () => t('marketing.post.saved'), refresh: [...CAMPAIGN_READS], onError: fail });
      if (!made) return null;
      api.cache.set(`social.posts.get ${JSON.stringify({ id: made.id })}`, made);
      void navigate({ to: '/s/$subAccountId/marketing/posts/$postId', params: { subAccountId, postId: made.id }, replace: true });
      return made.id;
    }
    if (!p) return null;
    if (!open) return p.id;
    const done = await act({
      tool: 'social.posts.update',
      input: { id: p.id, ...changed(), ...(following ? { series: 'following' as const } : {}) },
      done: (r) => (r.alsoChanged.length ? t('marketing.post.savedSeries', { count: r.alsoChanged.length }) : t('marketing.post.saved')),
      refresh: [...CAMPAIGN_READS],
      onError: fail,
    });
    return done ? p.id : null;
  };

  const validate = async (id: string): Promise<boolean> => {
    try {
      const checked = await api.call('social.posts.validate', { id });
      setProblems(checked.problems);
      return checked.ok;
    } catch (caught) {
      setError(errorOf(caught));
      return false;
    }
  };

  const run = async (what: 'draft' | 'now' | 'schedule') => {
    setBusy(true);
    try {
      const id = await save();
      if (!id) return;
      if (what === 'draft') {
        await validate(id);
        return;
      }
      if (!(await validate(id))) return;
      if (what === 'now') {
        await act({ tool: 'social.posts.publish', input: { id }, done: (r: { note: string | null }) => r.note ?? t('marketing.post.publishing'), refresh: [...CAMPAIGN_READS], undoable: false, onError: fail });
        return;
      }
      const at = fromZonedInput(draft.at, zone);
      if (!at) return;
      if (p?.status === 'scheduled' || p?.status === 'waiting-approval') {
        await act({ tool: 'campaigns.reschedule', input: { id, scheduledAt: at }, done: () => t('marketing.post.moved'), refresh: [...CAMPAIGN_READS], onError: fail });
        return;
      }
      await act({
        tool: 'social.posts.schedule',
        input: { id, at, ...(draft.repeat !== 'none' ? { repeat: { every: draft.repeat, count: draft.repeatCount } } : {}) },
        done: (r: { note: string | null }) => r.note ?? t('marketing.post.scheduled'),
        refresh: [...CAMPAIGN_READS],
        undoable: false,
        onError: fail,
      });
    } finally {
      setBusy(false);
    }
  };

  const retry = () =>
    void act({ tool: 'social.posts.publish', input: { id: postId, accountIds: failedTargets.map((x) => x.accountId) }, done: () => t('marketing.post.retrying'), refresh: [...CAMPAIGN_READS], undoable: false, onError: fail });
  const remove = async (series: 'this' | 'following') => {
    const done = await act({
      tool: 'social.posts.delete',
      input: { id: postId, ...(series === 'following' ? { series } : {}) },
      done: (r) => (r.alsoDeleted.length ? t('marketing.post.deletedSeries', { count: r.alsoDeleted.length }) : t('marketing.post.deleted')),
      refresh: [...CAMPAIGN_READS],
      undoable: false,
      onError: fail,
    });
    setDeleting(false);
    if (done) void navigate({ to: '/s/$subAccountId/marketing', params: { subAccountId } });
  };
  const toggle = (id: string) => set({ accountIds: draft.accountIds.includes(id) ? draft.accountIds.filter((x) => x !== id) : [...draft.accountIds, id] });
  const addTag = () => {
    const tag = tagText.trim();
    if (tag && !draft.tags.includes(tag)) set({ tags: [...draft.tags, tag] });
    setTagText('');
  };

  const body = (
    <div className="grid gap-4 px-6 py-4 lg:grid-cols-3" data-testid="post-editor">
      <div className="flex min-w-0 flex-col gap-4 lg:col-span-2">
        <ApprovalRequired error={error} />
        {error && error.code !== 'approval_required' ? <Notice tone="danger" title={error.message} data-testid="post-error" /> : null}
        <Card title={t('marketing.post.accounts')}>
          <div className="flex flex-col gap-2 p-3">
            {accounts.data && usable.length === 0 ? (
              <p className="text-body text-text-muted">
                {t('marketing.noAccounts')}{' '}
                <Button size="sm" variant="ghost" onClick={() => void navigate({ to: '/s/$subAccountId/settings/$section', params: { subAccountId, section: 'social-accounts' } })}>
                  {t('marketing.connectAccounts')}
                </Button>
              </p>
            ) : null}
            {(accounts.data?.groups.length ?? 0) > 0 && open ? (
              <div className="flex flex-wrap gap-1">
                {accounts.data?.groups.map((g) => (
                  <Button key={g.id} size="sm" variant="ghost" onClick={() => set({ accountIds: [...new Set([...draft.accountIds, ...g.accountIds])] })}>
                    {t('marketing.post.addGroup', { name: g.name })}
                  </Button>
                ))}
              </div>
            ) : null}
            <div className="flex flex-wrap gap-2" role="group" aria-label={t('marketing.post.accounts')}>
              {usable.map((a) => {
                const on = draft.accountIds.includes(a.id);
                return (
                  <button
                    key={a.id}
                    type="button"
                    aria-pressed={on}
                    disabled={!open}
                    onClick={() => toggle(a.id)}
                    className={cn('flex min-h-control items-center gap-2 rounded-md border px-2 text-body', on ? 'border-accent-border bg-accent-soft text-text' : 'border-border text-text-secondary hover:bg-hover', a.status !== 'connected' && 'border-danger')}
                    data-testid={`post-account-${a.name}`}
                  >
                    <Icon icon={Share2} size="sm" />
                    <span className="truncate">{a.name}</span>
                    <span className="text-small text-text-muted">{a.networkLabel}</span>
                  </button>
                );
              })}
            </div>
          </div>
        </Card>
        <Card title={t('marketing.post.content')}>
          <div className="flex flex-col gap-3 p-3">
            <div className="flex flex-col gap-1">
              <div className="flex flex-wrap items-center justify-between gap-2">
                <Label htmlFor="post-text">{t('marketing.post.text')}</Label>
                <div className="flex items-center gap-2">
                  {open ? <CustomValuePicker onPick={insertField} /> : null}
                  {maxText !== null ? (
                    <span className={cn('font-mono text-mono-small', counted(draft.text) > maxText ? 'text-danger' : 'text-text-muted')} data-testid="post-count">
                      {counted(draft.text)}/{maxText}
                    </span>
                  ) : null}
                </div>
              </div>
              <div className="flex items-start gap-1">
                <Textarea ref={textField} id="post-text" rows={6} className="flex-1" value={draft.text} readOnly={!open} onChange={(e) => set({ text: e.target.value })} data-testid="post-text" />
                {open ? <WriteWithAi compact adapter={textareaAdapter(() => textField.current, () => draftNow.current.text, writeText)} example={t('marketing.post.writeAiText')} place={maxText === null ? { kind: 'social-post' } : { kind: 'social-post', maxCharacters: maxText }} testId="post-text-write-ai" /> : null}
              </div>
              <FilledPreview
                filled={filled}
                texts={[
                  { key: 'text', label: t('marketing.post.text'), text: draft.text },
                  ...(takesComment ? [{ key: 'comment', label: t('marketing.post.firstComment'), text: draft.firstComment }] : []),
                  ...(draft.tailor ? draft.accountIds.map((id) => ({ key: `version-${nameOf(id)}`, label: nameOf(id), text: draft.versions[id] ?? draft.text })) : []),
                ]}
              />
            </div>
            <div className="flex flex-col gap-2">
              <div className="flex items-center justify-between">
                <span className="text-small-medium text-text-muted">{t('marketing.post.media')}</span>
                {open ? (
                  <Button size="sm" onClick={() => setPicking(true)} data-testid="post-media-add">
                    <Icon icon={ImagePlus} size="sm" />
                    {t('marketing.post.addMedia')}
                  </Button>
                ) : null}
              </div>
              {draft.media.length ? (
                <ul className="flex flex-wrap gap-2">
                  {draft.media.map((m, i) => (
                    <li key={`${m.url}-${String(i)}`} className="relative size-20 overflow-hidden rounded-md border border-border bg-surface-subtle">
                      {m.kind === 'image' ? <img src={m.url} alt={m.name} className="size-full object-cover" /> : <span className="flex size-full items-center justify-center p-1 text-center text-small text-text-muted">{m.name}</span>}
                      {open ? (
                        <button type="button" onClick={() => set({ media: draft.media.filter((_, j) => j !== i) })} aria-label={t('marketing.post.removeMedia', { name: m.name })} className="absolute end-1 top-1 rounded-sm bg-surface p-0.5 text-text-muted hover:text-text">
                          <Icon icon={X} size="xs" />
                        </button>
                      ) : null}
                    </li>
                  ))}
                </ul>
              ) : null}
            </div>
            <div className="grid gap-3 sm:grid-cols-2">
              <div className="flex flex-col gap-1">
                <Label htmlFor="post-link">{t('marketing.post.link')}</Label>
                <Input id="post-link" type="url" value={draft.link} readOnly={!open} onChange={(e) => set({ link: e.target.value })} placeholder={t('marketing.post.linkPlaceholder')} />
              </div>
              {showsComment ? (
                <div className="flex flex-col gap-1">
                  <Label htmlFor="post-comment">{t('marketing.post.firstComment')}</Label>
                  <Input id="post-comment" value={draft.firstComment} readOnly={!open} onChange={(e) => set({ firstComment: e.target.value })} />
                  {draft.firstComment.trim() && skipsComment.length ? (
                    <p className="text-small text-text-muted" data-testid="post-comment-skips">
                      {t('marketing.post.firstCommentSkips', { count: skipsComment.length, names: skipsComment.map(nameOf).join(', ') })}
                    </p>
                  ) : null}
                </div>
              ) : null}
            </div>
            {draft.accountIds.length > 0 ? (
              <label className="flex items-center gap-2 text-body text-text-secondary">
                <Switch checked={draft.tailor} disabled={!open} onCheckedChange={(c) => set({ tailor: c })} data-testid="post-tailor" />
                {t('marketing.post.tailor')}
              </label>
            ) : null}
            {draft.tailor
              ? draft.accountIds.map((id) => {
                  const rules = ruleOf(id);
                  const words = draft.versions[id] ?? draft.text;
                  return (
                    <div key={id} className="flex flex-col gap-1 rounded-md border border-border p-2">
                      <div className="flex items-center justify-between">
                        <Label htmlFor={`version-${id}`}>{nameOf(id)}</Label>
                        {rules ? <span className={cn('font-mono text-mono-small', counted(words) > rules.maxText ? 'text-danger' : 'text-text-muted')}>{counted(words)}/{rules.maxText}</span> : null}
                      </div>
                      <div className="flex items-start gap-1">
                        <Textarea id={`version-${id}`} rows={3} className="flex-1" value={words} readOnly={!open} onChange={(e) => set({ versions: { ...draft.versions, [id]: e.target.value } })} data-testid={`version-${nameOf(id)}`} />
                        {open ? (
                          <WriteWithAi
                            compact
                            adapter={versionAdapter(id)}
                            place={rules ? { kind: 'social-post', maxCharacters: rules.maxText, network: networkOf(id) } : { kind: 'social-post' }}
                            example={rules ? t('marketing.post.writeAiVersion', { account: nameOf(id), max: rules.maxText }) : t('marketing.post.writeAiText')}
                            testId={`version-${nameOf(id)}-write-ai`}
                          />
                        ) : null}
                      </div>
                    </div>
                  );
                })
              : null}
            {problems.length ? (
              <Notice
                tone="danger"
                title={t('marketing.post.problems')}
                description={problems.map((x) => (x.accountId && !x.message.startsWith(nameOf(x.accountId)) ? `${nameOf(x.accountId)}: ${x.message}` : x.message)).join(' · ')}
                data-testid="post-problems"
              />
            ) : null}
          </div>
        </Card>
        {!outside ? <PostSettings accounts={settingsAccounts} options={draft.options} problems={problems} readOnly={!open} onChange={(id, next) => set({ options: { ...draft.options, [id]: next } })} /> : null}
        {p && p.targets.length ? (
          <Card
            title={t('marketing.post.results')}
            actions={
              failedTargets.length ? (
                <Button size="sm" onClick={retry} data-testid="post-retry">
                  <Icon icon={RotateCcw} size="sm" />
                  {t('marketing.post.retry')}
                </Button>
              ) : null
            }
          >
            <ul className="flex flex-col">
              {p.targets.map((x) => (
                <li key={x.accountId} className="flex flex-wrap items-center gap-2 border-b border-border px-3 py-2 last:border-b-0" data-testid={`target-${nameOf(x.accountId)}`}>
                  <span className="min-w-0 flex-1 truncate text-body">{nameOf(x.accountId)}</span>
                  <StatusBadge status={x.status} />
                  {x.url ? (
                    <a href={x.url} target="_blank" rel="noreferrer" className="inline-flex items-center gap-1 text-small text-text-accent">
                      {t('marketing.post.view')}
                      <Icon icon={ExternalLink} size="xs" />
                    </a>
                  ) : null}
                  {x.reason ? <p className="w-full text-small text-danger">{x.reason}</p> : null}
                </li>
              ))}
            </ul>
          </Card>
        ) : null}
      </div>
      <div className="flex min-w-0 flex-col gap-4">
        {!outside ? (
          <Card title={t('marketing.post.when')}>
            <div className="flex flex-col gap-2 p-3">
              <Label htmlFor="post-at">{t('marketing.post.time', { zone })}</Label>
              <Input id="post-at" type="datetime-local" value={draft.at} readOnly={!open} onChange={(e) => set({ at: e.target.value })} data-testid="post-at" />
              {p?.series && place !== -1 ? (
                <div className="flex flex-col gap-2 rounded-md border border-border bg-surface-subtle p-2" data-testid="post-series">
                  <p className="flex items-center gap-2 text-small text-text-secondary">
                    <Icon icon={Repeat} size="sm" className="shrink-0 text-text-muted" />
                    {t('marketing.post.series', { index: place + 1, count: occurrences.length })}
                    {later[0]?.scheduledAt ? ` · ${t('marketing.post.seriesNext', { when: zf.dateTime(new Date(later[0].scheduledAt)) })}` : ''}
                  </p>
                  {open && later.length > 0 ? (
                    <>
                      <Select value={scope} onValueChange={(v) => setScope(v === 'following' ? 'following' : 'this')}>
                        <SelectTrigger aria-label={t('marketing.post.seriesScope')} data-testid="post-series-scope">
                          <SelectValue />
                        </SelectTrigger>
                        <SelectContent>
                          <SelectItem value="this">{t('marketing.post.seriesThis')}</SelectItem>
                          <SelectItem value="following">{t('marketing.post.seriesFollowing', { count: later.length })}</SelectItem>
                        </SelectContent>
                      </Select>
                    </>
                  ) : null}
                </div>
              ) : null}
              {open && p?.status !== 'scheduled' && !p?.seriesId ? (
                <div className="flex items-center gap-2">
                  <Select value={draft.repeat} onValueChange={(v) => set({ repeat: v as Draft['repeat'] })}>
                    <SelectTrigger className="flex-1" aria-label={t('marketing.post.repeat')}>
                      <SelectValue />
                    </SelectTrigger>
                    <SelectContent>
                      {(['none', 'day', 'week', 'month', 'year'] as const).map((r) => (
                        <SelectItem key={r} value={r}>
                          {t(`marketing.post.repeat.${r}` as MessageKey)}
                        </SelectItem>
                      ))}
                    </SelectContent>
                  </Select>
                  {draft.repeat !== 'none' ? (
                    <Input className="w-20" type="number" min={2} max={52} aria-label={t('marketing.post.repeatCount')} value={draft.repeatCount} onChange={(e) => set({ repeatCount: Number(e.target.value) || 2 })} />
                  ) : null}
                </div>
              ) : null}
            </div>
          </Card>
        ) : null}
        {!outside ? <PostPreview accounts={previewsAsGoing} link={draft.link} when={previewAt ? zf.dateTime(new Date(previewAt)) : null} /> : null}
        {p && !isNew ? <ApprovalCard campaignId={p.id} request={p.approvalRequest} contentVersion={p.contentVersion} open={open} beforeAsk={async () => (await save()) !== null} /> : null}
        <Card title={t('marketing.post.notes')}>
          <div className="flex flex-col gap-2 p-3">
            <Textarea aria-label={t('marketing.post.notes')} rows={3} value={draft.notes} onChange={(e) => set({ notes: e.target.value })} data-testid="post-notes" />
            <div className="flex flex-wrap gap-1">
              {draft.tags.map((tag) => (
                <Tag key={tag} removeLabel={t('marketing.post.removeTag', { tag })} onRemove={() => set({ tags: draft.tags.filter((x) => x !== tag) })}>
                  {tag}
                </Tag>
              ))}
            </div>
            <form
              className="flex gap-2"
              onSubmit={(e) => {
                e.preventDefault();
                addTag();
              }}
            >
              <Input aria-label={t('marketing.post.tag')} placeholder={t('marketing.post.tag')} value={tagText} onChange={(e) => setTagText(e.target.value)} />
              <Button type="submit" disabled={!tagText.trim()}>
                {t('marketing.post.addTag')}
              </Button>
            </form>
          </div>
        </Card>
      </div>
    </div>
  );

  return (
    <div className="flex min-h-full flex-col" data-testid="post-page">
      <PageHeader
        title={
          <span className="flex items-center gap-2">
            <Button size="icon-sm" variant="ghost" onClick={() => void navigate({ to: '/s/$subAccountId/marketing', params: { subAccountId } })} aria-label={t('marketing.back')}>
              <Icon icon={ArrowLeft} size="sm" className="rtl:-scale-x-100" />
            </Button>
            {isNew ? t('marketing.post.new') : t('marketing.post.title')}
            {p ? <StatusBadge status={p.outside ? 'published' : p.status} /> : null}
            {p && p.status !== 'waiting-approval' ? <ApprovalBadge approval={p.approval} /> : null}
            {outside ? <Badge>{t('marketing.outside')}</Badge> : null}
          </span>
        }
        actions={
          <>
            {!isNew && p ? (
              <Button variant="ghost" onClick={() => setSavingTemplate(true)} aria-label={t('templates.save.title')} title={t('templates.save.title')} data-testid="post-template">
                <Icon icon={LayoutTemplate} size="sm" />
              </Button>
            ) : null}
            {!isNew && p ? (
              <Button variant="ghost" onClick={() => setDeleting(true)} aria-label={t('marketing.post.delete')} data-testid="post-delete">
                <Icon icon={Trash2} size="sm" />
              </Button>
            ) : null}
            {open || outside ? (
              <Button disabled={busy} onClick={() => void run('draft')} data-testid="post-save">
                <Icon icon={Save} size="sm" />
                {outside ? t('marketing.post.saveNotes') : t('marketing.post.saveDraft')}
              </Button>
            ) : null}
            {open ? (
              <>
                <Button disabled={busy || draft.accountIds.length === 0} onClick={() => void run('now')} data-testid="post-now">
                  <Icon icon={Send} size="sm" />
                  {t('marketing.post.now')}
                </Button>
                <Button variant="primary" disabled={busy || draft.accountIds.length === 0 || !draft.at} onClick={() => void run('schedule')} data-testid="post-schedule">
                  <Icon icon={CalendarClock} size="sm" />
                  {p?.status === 'scheduled' || p?.status === 'waiting-approval' ? t('marketing.post.move') : t('marketing.post.schedule')}
                </Button>
              </>
            ) : null}
          </>
        }
      />
      {isNew ? (
        body
      ) : (
        <ReadState query={post} empty={() => false} icon={Share2} emptyTitle="" testId="post">
          {() => body}
        </ReadState>
      )}
      <MediaPicker
        open={picking}
        onOpenChange={setPicking}
        multiple
        accept="image/*,video/*"
        onPick={(files) => set({ media: [...draft.media, ...files.map((f) => ({ fileId: f.id, url: f.url, kind: f.contentType.startsWith('video/') ? ('video' as const) : ('image' as const), seconds: null, bytes: f.sizeBytes, name: f.name }))] })}
      />
      <SaveAsTemplateDialog
        open={savingTemplate}
        onClose={() => setSavingTemplate(false)}
        defaultName={draft.text.trim().split('\n')[0]?.slice(0, 80) ?? ''}
        tool="campaign-templates.create"
        input={(name) => ({ name, campaignId: postId })}
        refresh={['campaign-templates.list']}
        testPrefix="template"
      >
      </SaveAsTemplateDialog>
      <Dialog open={deleting} onOpenChange={setDeleting}>
        <DialogContent title={t('marketing.post.delete')} {...(p && !NOT_GONE.includes(p.status) ? { description: t('marketing.post.deletePublished') } : {})} closeLabel={t('shell.close')}>
          <div className="flex flex-wrap justify-end gap-2">
            <Button variant="ghost" onClick={() => setDeleting(false)}>
              {t('records.cancel')}
            </Button>
            {later.length > 0 ? (
              <Button variant="danger" onClick={() => void remove('following')} data-testid="post-delete-following">
                {t('marketing.post.deleteFollowing', { count: later.length })}
              </Button>
            ) : null}
            <Button variant="danger" onClick={() => void remove('this')} data-testid="post-delete-confirm">
              {later.length > 0 ? t('marketing.post.deleteThis') : t('marketing.post.delete')}
            </Button>
          </div>
        </DialogContent>
      </Dialog>
    </div>
  );
}


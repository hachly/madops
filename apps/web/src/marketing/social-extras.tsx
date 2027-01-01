// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { Badge, Button, Card, Checkbox, Dialog, DialogContent, FieldRow, FileDrop, Icon, Input, Notice, Select, SelectContent, SelectItem, SelectTrigger, SelectValue, Switch, Textarea, cn } from '@mados/ui';
import { Download, LayoutTemplate, ListOrdered, Plus, Rss, Trash2 } from 'lucide-react';
import { useEffect, useRef, useState } from 'react';
import { useToast, type ToastMessage } from '../shell/toasts.tsx';
import { useApi, useToolQuery } from '../api/api-context.tsx';
import { useApp } from '../app-context.tsx';
import type { MessageKey } from '../i18n/translator.ts';
import { ReadState, errorOf, saveBlob, useAct } from '../money/common.tsx';
import type { ToolOutput } from '../api/tools.generated.ts';
import { useNavigate, useParams } from '@tanstack/react-router';
import { csvText } from '../shared/csv-text.ts';
import { CreateFooter } from '../shared/create-dialog.tsx';
import { TemplatePickerButton } from '../shared/templates/template-picker.tsx';
import { CAMPAIGN_READS, type SocialAccount } from './types.ts';

type Slot = { weekday: number; time: string };
const WEEKDAYS = [1, 2, 3, 4, 5, 6, 0] as const;

function useAccounts(enabled = true): SocialAccount[] {
  return useToolQuery('social-accounts.list', enabled ? {} : null).data?.accounts.filter((a) => a.status !== 'disconnected') ?? [];
}

function AccountBoxes({ value, onChange }: { value: string[]; onChange: (ids: string[]) => void }) {
  const { t } = useApp();
  const accounts = useAccounts();
  return (
    <fieldset className="flex flex-col gap-1">
      <legend className="pb-1 text-small-medium text-text-muted">{t('marketing.post.accounts')}</legend>
      {accounts.map((a) => (
        <label key={a.id} className="flex min-h-control items-center gap-2 text-body">
          <Checkbox checked={value.includes(a.id)} onCheckedChange={(c) => onChange(c === true ? [...value, a.id] : value.filter((x) => x !== a.id))} />
          {a.name} <span className="text-text-muted">· {a.networkLabel}</span>
        </label>
      ))}
    </fieldset>
  );
}

function SlotsEditor({ value, onChange }: { value: Slot[]; onChange: (slots: Slot[]) => void }) {
  const { t } = useApp();
  return (
    <fieldset className="flex flex-col gap-2">
      <legend className="pb-1 text-small-medium text-text-muted">{t('marketing.slots.title')}</legend>
      {value.map((s, i) => (
        <div key={`${String(i)}-${String(s.weekday)}`} className="flex items-center gap-2">
          <Select value={String(s.weekday)} onValueChange={(v) => onChange(value.map((x, j) => (j === i ? { ...x, weekday: Number(v) } : x)))}>
            <SelectTrigger className="w-36" aria-label={t('marketing.slots.day')}>
              <SelectValue />
            </SelectTrigger>
            <SelectContent>
              {WEEKDAYS.map((d) => (
                <SelectItem key={d} value={String(d)}>
                  {t(`marketing.slots.weekday.${String(d)}` as MessageKey)}
                </SelectItem>
              ))}
            </SelectContent>
          </Select>
          <Input className="w-32" type="time" aria-label={t('marketing.slots.time')} value={s.time} onChange={(e) => onChange(value.map((x, j) => (j === i ? { ...x, time: e.target.value } : x)))} />
          <Button size="icon-sm" variant="ghost" aria-label={t('marketing.slots.remove')} onClick={() => onChange(value.filter((_, j) => j !== i))}>
            <Icon icon={Trash2} size="sm" />
          </Button>
        </div>
      ))}
      <Button size="sm" className="self-start" onClick={() => onChange([...value, { weekday: 1, time: '09:00' }])}>
        <Icon icon={Plus} size="sm" />
        {t('marketing.slots.add')}
      </Button>
    </fieldset>
  );
}

const slotWords = (t: (k: MessageKey) => string, slots: Slot[]) => slots.map((s) => `${t(`marketing.slots.weekday.${String(s.weekday)}` as MessageKey)} ${s.time}`).join(', ');

interface Feed {
  id: string;
  url: string;
  title: string;
  accountIds: string[];
  mode: 'draft' | 'schedule';
  format: string;
  slots: Slot[];
  timeZone: string;
  active: boolean;
  checkedAt: string | null;
  failingSince: string | null;
  lastError: string | null;
}

export function SocialFeeds() {
  const { t } = useApp();
  const act = useAct();
  const list = useToolQuery('social.feeds.list', {});
  const [making, setMaking] = useState(false);
  const [editing, setEditing] = useState<string | null>(null);
  const blankFeed = { url: '', accountIds: [] as string[], mode: 'draft' as 'draft' | 'schedule', format: '', slots: [] as Slot[] };
  const [form, setForm] = useState(blankFeed);
  const [error, setError] = useState<string | null>(null);
  const reads = ['social.feeds.list', ...CAMPAIGN_READS];
  const startNew = () => {
    setEditing(null);
    setForm(blankFeed);
    setError(null);
    setMaking(true);
  };
  const startEdit = (f: Feed) => {
    setEditing(f.id);
    setForm({ url: f.url, accountIds: f.accountIds, mode: f.mode, format: f.format, slots: f.slots });
    setError(null);
    setMaking(true);
  };
  const make = async () => {
    const shared = { accountIds: form.accountIds, mode: form.mode, ...(form.format.trim() ? { format: form.format.trim() } : {}), ...(form.mode === 'schedule' ? { slots: form.slots } : {}) };
    const out = await act({
      tool: editing ? 'social.feeds.update' : 'social.feeds.create',
      input: editing ? { id: editing, ...shared } : { url: form.url.trim(), ...shared },
      done: () => (editing ? t('marketing.feeds.saved') : t('marketing.feeds.made')),
      refresh: reads,
      onError: (e) => {
        setError(e.message);
        return true;
      },
    });
    if (out) setMaking(false);
  };
  return (
    <div className="flex flex-col gap-3" data-testid="social-feeds">
      <div className="flex justify-end">
        <Button variant="primary" onClick={startNew} data-testid="feed-new">
          <Icon icon={Plus} size="sm" />
          {t('marketing.feeds.new')}
        </Button>
      </div>
      <ReadState query={list} empty={(d) => d.feeds.length === 0} icon={Rss} emptyTitle={t('marketing.feeds.empty')} testId="feeds">
        {(d) => (
          <div className="grid gap-3 lg:grid-cols-2">
            {d.feeds.map((f) => (
              <Card key={f.id} title={f.title || f.url} actions={<Badge tone={f.failingSince ? 'danger' : f.active ? 'success' : 'neutral'}>{f.failingSince ? t('marketing.feeds.failing') : f.active ? t('marketing.status.active') : t('marketing.status.paused')}</Badge>}>
                <div className="flex flex-col gap-2 p-3">
                  <p className="truncate text-small text-text-muted">{f.url}</p>
                  <p className="text-body">{f.mode === 'schedule' ? t('marketing.feeds.schedules', { slots: slotWords(t, f.slots) }) : t('marketing.feeds.drafts')}</p>
                  {f.lastError ? <Notice tone="danger" title={f.lastError} /> : null}
                  <div className="flex flex-wrap gap-2">
                    <Button size="sm" onClick={() => startEdit(f)} data-testid={`feed-edit-${f.id}`}>
                      {t('marketing.edit')}
                    </Button>
                    <Button size="sm" onClick={() => void act({ tool: 'social.feeds.update', input: { id: f.id, active: !f.active }, done: () => (f.active ? t('marketing.feeds.paused') : t('marketing.feeds.resumed')), refresh: reads })}>
                      {f.active ? t('marketing.ads.pause') : t('marketing.ads.resume')}
                    </Button>
                    <Button size="sm" variant="ghost" onClick={() => void act({ tool: 'social.feeds.delete', input: { id: f.id }, done: () => t('marketing.feeds.removed'), refresh: reads })}>
                      {t('marketing.feeds.remove')}
                    </Button>
                  </div>
                </div>
              </Card>
            ))}
          </div>
        )}
      </ReadState>
      <Dialog open={making} onOpenChange={setMaking}>
        <DialogContent title={editing ? t('marketing.feeds.edit') : t('marketing.feeds.new')} closeLabel={t('shell.close')} data-testid="feed-dialog">
          <form
            className="flex flex-col gap-4"
            onSubmit={(e) => {
              e.preventDefault();
              void make();
            }}
          >
            {error ? <Notice tone="danger" title={error} /> : null}
            <FieldRow label={t('marketing.feeds.url')} htmlFor="feed-url">
              <Input id="feed-url" type="url" value={form.url} readOnly={editing !== null} onChange={(e) => setForm({ ...form, url: e.target.value })} data-testid="feed-url" />
            </FieldRow>
            <AccountBoxes value={form.accountIds} onChange={(accountIds) => setForm({ ...form, accountIds })} />
            <FieldRow label={t('marketing.feeds.format')} htmlFor="feed-format">
              <Input id="feed-format" value={form.format} onChange={(e) => setForm({ ...form, format: e.target.value })} />
            </FieldRow>
            <label className="flex items-center gap-2 text-body text-text-secondary">
              <Switch checked={form.mode === 'schedule'} onCheckedChange={(c) => setForm({ ...form, mode: c ? 'schedule' : 'draft', slots: c && form.slots.length === 0 ? [{ weekday: 1, time: '09:00' }] : form.slots })} />
              {t('marketing.feeds.scheduleThem')}
            </label>
            {form.mode === 'schedule' ? <SlotsEditor value={form.slots} onChange={(slots) => setForm({ ...form, slots })} /> : null}
            <CreateFooter onCancel={() => setMaking(false)} action={editing ? t('marketing.save') : t('marketing.feeds.link')} disabled={!form.url.trim() || form.accountIds.length === 0} testId="feed-save" />
          </form>
        </DialogContent>
      </Dialog>
    </div>
  );
}

interface Queue {
  id: string;
  name: string;
  accountIds: string[];
  slots: Slot[];
  posts: { text: string; media: unknown[]; link: string | null; firstComment: string | null }[];
  recycle: boolean;
  nextIndex: number;
  active: boolean;
  nextAt: string | null;
}

export function SocialQueues() {
  const { t, format } = useApp();
  const act = useAct();
  const list = useToolQuery('social.queues.list', {});
  const [making, setMaking] = useState(false);
  const [editing, setEditing] = useState<string | null>(null);
  const [was, setWas] = useState<Queue['posts']>([]);
  const blankQueue = { name: '', accountIds: [] as string[], slots: [{ weekday: 1, time: '09:00' }] as Slot[], posts: '', recycle: true };
  const [form, setForm] = useState(blankQueue);
  const [error, setError] = useState<string | null>(null);
  const reads = ['social.queues.list', ...CAMPAIGN_READS];
  const startNew = () => {
    setEditing(null);
    setForm(blankQueue);
    setError(null);
    setMaking(true);
  };
  const startEdit = (q: Queue) => {
    setEditing(q.id);
    setWas(q.posts);
    setForm({ name: q.name, accountIds: q.accountIds, slots: q.slots, posts: q.posts.map((p) => p.text).join('\n\n'), recycle: q.recycle });
    setError(null);
    setMaking(true);
  };
  const make = async () => {
    const posts = form.posts
      .split(/\n\s*\n/)
      .map((p) => p.trim())
      .filter(Boolean)
      .map((text) => ({ text }));
    const same = editing !== null && posts.map((p) => p.text).join('\n\n') === was.map((p) => p.text).join('\n\n');
    const kept = posts.map((p, i) => ({ ...p, ...(was[i]?.link ? { link: was[i].link } : {}), ...(was[i]?.firstComment ? { firstComment: was[i].firstComment } : {}) }));
    const fields = { name: form.name.trim(), accountIds: form.accountIds, slots: form.slots, recycle: form.recycle };
    const onError = (e: { message: string }) => {
      setError(e.message);
      return true;
    };
    const out = editing
      ? await act({ tool: 'social.queues.update', input: { id: editing, ...fields, ...(same ? {} : { posts: kept }) }, done: () => t('marketing.queues.saved'), refresh: reads, onError })
      : await act({ tool: 'social.queues.create', input: { ...fields, posts }, done: () => t('marketing.queues.made'), refresh: reads, onError });
    if (out) setMaking(false);
  };
  return (
    <div className="flex flex-col gap-3" data-testid="social-queues">
      <div className="flex justify-end">
        <Button variant="primary" onClick={startNew} data-testid="queue-new">
          <Icon icon={Plus} size="sm" />
          {t('marketing.queues.new')}
        </Button>
      </div>
      <ReadState query={list} empty={(d) => d.queues.length === 0} icon={ListOrdered} emptyTitle={t('marketing.queues.empty')} testId="queues">
        {(d) => (
          <div className="grid gap-3 lg:grid-cols-2">
            {d.queues.map((q) => (
              <Card key={q.id} title={q.name} actions={<Badge tone={q.active ? 'success' : 'neutral'}>{q.active ? t('marketing.status.active') : t('marketing.status.paused')}</Badge>}>
                <div className="flex flex-col gap-2 p-3">
                  <p className="text-body">{t('marketing.queues.describe', { count: q.posts.length, slots: slotWords(t, q.slots) })}</p>
                  {q.nextAt ? <p className="text-small text-text-muted">{t('marketing.queues.next', { index: q.nextIndex + 1, when: format.dateTime(new Date(q.nextAt)) })}</p> : null}
                  <div className="flex flex-wrap gap-2">
                    <Button size="sm" onClick={() => startEdit(q)} data-testid={`queue-edit-${q.id}`}>
                      {t('marketing.edit')}
                    </Button>
                    <Button size="sm" onClick={() => void act({ tool: 'social.queues.update', input: { id: q.id, active: !q.active }, done: () => (q.active ? t('marketing.feeds.paused') : t('marketing.feeds.resumed')), refresh: reads })}>
                      {q.active ? t('marketing.ads.pause') : t('marketing.ads.resume')}
                    </Button>
                    <Button size="sm" variant="ghost" onClick={() => void act({ tool: 'social.queues.delete', input: { id: q.id }, done: () => t('marketing.queues.deleted'), refresh: reads })}>
                      {t('marketing.queues.delete')}
                    </Button>
                  </div>
                </div>
              </Card>
            ))}
          </div>
        )}
      </ReadState>
      <Dialog open={making} onOpenChange={setMaking}>
        <DialogContent title={editing ? t('marketing.queues.edit') : t('marketing.queues.new')} closeLabel={t('shell.close')} data-testid="queue-dialog">
          <form
            className="flex flex-col gap-4"
            onSubmit={(e) => {
              e.preventDefault();
              void make();
            }}
          >
            {error ? <Notice tone="danger" title={error} /> : null}
            <FieldRow label={t('marketing.queues.name')} htmlFor="queue-name">
              <Input id="queue-name" value={form.name} onChange={(e) => setForm({ ...form, name: e.target.value })} data-testid="queue-name" />
            </FieldRow>
            <AccountBoxes value={form.accountIds} onChange={(accountIds) => setForm({ ...form, accountIds })} />
            <SlotsEditor value={form.slots} onChange={(slots) => setForm({ ...form, slots })} />
            <FieldRow label={t('marketing.queues.posts')} htmlFor="queue-posts">
              <Textarea id="queue-posts" rows={6} value={form.posts} readOnly={editing !== null && was.some((p) => p.media.length > 0)} onChange={(e) => setForm({ ...form, posts: e.target.value })} placeholder={t('marketing.queues.postsHint')} data-testid="queue-posts" />
              {editing !== null && was.some((p) => p.media.length > 0) ? <p className="pt-1 text-small text-text-muted">{t('marketing.queues.mediaKept')}</p> : null}
            </FieldRow>
            <label className="flex items-center gap-2 text-body text-text-secondary">
              <Switch checked={form.recycle} onCheckedChange={(c) => setForm({ ...form, recycle: c })} />
              {t('marketing.queues.recycle')}
            </label>
            <CreateFooter onCancel={() => setMaking(false)} action={t('marketing.queues.save')} disabled={!form.name.trim() || form.accountIds.length === 0 || !form.posts.trim()} testId="queue-save" />
          </form>
        </DialogContent>
      </Dialog>
    </div>
  );
}

type ImportResult = ToolOutput<'social.posts.import'>;
type ImportRow = ImportResult['rows'][number];

const ROW_TONE: Record<ImportRow['status'], 'success' | 'accent' | 'neutral' | 'danger'> = { scheduled: 'success', ready: 'accent', drafted: 'neutral', rejected: 'danger' };

function ImportRowItem({ row, accounts }: { row: ImportRow; accounts: SocialAccount[] }) {
  const { t, format } = useApp();
  const nameOf = (id: string) => accounts.find((a) => a.id === id)?.name ?? t('marketing.post.unknownAccount');
  return (
    <li className="flex flex-col gap-1 border-b border-border px-3 py-2 last:border-b-0" data-testid={`import-row-${String(row.row)}`} data-status={row.status}>
      <div className="flex flex-wrap items-center gap-2">
        <span className="font-mono text-mono-small text-text-muted">{t('marketing.import.rowNumber', { row: row.row })}</span>
        <Badge tone={ROW_TONE[row.status]}>{t(`marketing.import.status.${row.status}` as MessageKey)}</Badge>
        <span className="ms-auto font-mono text-mono-small text-text-muted">{row.at ? format.dateTime(new Date(row.at)) : ''}</span>
      </div>
      {row.words ? <p className="line-clamp-2 text-body text-text">{row.words}</p> : null}
      {row.accountIds.length ? (
        <p className="text-small text-text-muted">
          {row.accountIds.map((id) => (row.tailored.includes(id) ? t('marketing.import.ownVersion', { name: nameOf(id) }) : nameOf(id))).join(' · ')}
        </p>
      ) : null}
      {row.reason ? <p className={cn('text-small', row.status === 'rejected' ? 'text-danger' : 'text-text-muted')}>{row.reason}</p> : null}
    </li>
  );
}

export function ImportDialog({ open, onClose }: { open: boolean; onClose: () => void }) {
  const { t } = useApp();
  const api = useApi();
  const act = useAct();
  const toast = useToast();
  const [receipt, setReceipt] = useState<ToastMessage | null>(null);
  const importRequest = useRef(0);
  useEffect(() => () => { importRequest.current++; }, []);
  const accounts = useAccounts(open);
  const [csv, setCsv] = useState<{ text: string; name: string } | null>(null);
  const [accountIds, setAccountIds] = useState<string[]>([]);
  const [result, setResult] = useState<ImportResult | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);
  const input = () => ({ csv: csv?.text ?? '', ...(accountIds.length ? { accountIds } : {}) });
  const template = async () => {
    try {
      const out = await api.call('social.posts.import.template', {});
      saveBlob(new Blob([out.csv], { type: out.contentType }), out.filename);
    } catch (caught) {
      setError(errorOf(caught).message);
    }
  };
  const check = async () => {
    setError(null);
    setBusy(true);
    try {
      setResult(await api.call('social.posts.import', { ...input(), preview: true }));
    } catch (caught) {
      setResult(null);
      setError(errorOf(caught).message);
    } finally {
      setBusy(false);
    }
  };
  const run = async () => {
    const request = ++importRequest.current;
    setBusy(true);
    const out = await act({
      tool: 'social.posts.import',
      input: input(),
      done: (r) => t('marketing.import.done', { scheduled: r.scheduled, drafted: r.drafted, rejected: r.rejected }),
      onDone: (notice) => importRequest.current === request ? setReceipt(notice) : toast(notice),
      refresh: [...CAMPAIGN_READS],
      onError: (e) => {
        if (importRequest.current !== request) return false;
        setError(e.message);
        return true;
      },
    });
    if (importRequest.current !== request) return;
    setBusy(false);
    if (out) setResult(out);
  };
  const ready = result?.preview ? result.rows.filter((r) => r.status === 'ready').length : 0;
  const imported = result !== null && !result.preview;
  const rejectedFile = result?.rejectedCsv ? (
    <Button variant="ghost" onClick={() => saveBlob(new Blob([result.rejectedCsv ?? ''], { type: 'text/csv' }), 'rejected-rows.csv')} data-testid="import-rejected">
      <Icon icon={Download} size="sm" />
      {t('marketing.import.rejectedFile', { count: result.rejected })}
    </Button>
  ) : null;
  const dismiss = () => {
    importRequest.current++;
    setBusy(false);
    setReceipt(null);
    setCsv(null);
    setResult(null);
    setError(null);
    onClose();
  };
  const close = () => {
    if (receipt?.onAction) toast(receipt);
    dismiss();
  };
  return (
    <Dialog
      open={open}
      onOpenChange={(o) => {
        if (!o) close();
      }}
    >
      <DialogContent title={t('marketing.import.title')} closeLabel={t('shell.close')} className="sm:max-w-2xl" data-testid="import-dialog">
        <div className="flex min-w-0 flex-col gap-3">
          <div className="flex flex-wrap items-center gap-2">
            <Button size="sm" onClick={() => void template()} data-testid="import-template">
              <Icon icon={Download} size="sm" />
              {t('marketing.import.template')}
            </Button>
          </div>
          {imported ? null : (
            <>
              <FileDrop
                accept=".csv,text/csv"
                text={{ choose: t('marketing.import.drop'), hint: t('marketing.import.hint') }}
                onFiles={(files) => {
                  const file = files[0];
                  if (file)
                    void csvText(file).then((text) => {
                      setCsv({ text, name: file.name });
                      setResult(null);
                      setError(null);
                    });
                }}
              />
              {csv !== null ? (
                <p className="flex min-w-0 items-center gap-2 text-small text-text-muted">
                  <span className="truncate">{csv.name}</span>
                  <Badge tone="accent">{t('marketing.import.rows', { count: Math.max(0, csv.text.trim().split('\n').length - 1) })}</Badge>
                </p>
              ) : null}
              <AccountBoxes
                value={accountIds}
                onChange={(ids) => {
                  setAccountIds(ids);
                  setResult(null);
                }}
              />
              <p className="text-small text-text-muted">{t('marketing.import.accountsHint')}</p>
            </>
          )}
          {result ? (
            <Notice
              tone={imported ? 'success' : result.rejected > 0 ? 'warning' : 'info'}
              title={imported ? t('marketing.import.done', { scheduled: result.scheduled, drafted: result.drafted, rejected: result.rejected }) : t('marketing.import.checked', { ready, rejected: result.rejected })}
              {...(!imported && ready === 0 ? { description: t('marketing.import.nothingReady') } : {})}
              data-testid="import-summary"
            />
          ) : null}
          {imported && receipt?.onAction ? (
            <Button className="self-start" variant="secondary" onClick={() => {
              dismiss();
              receipt.onAction?.();
            }}>
              {receipt.actionLabel}
            </Button>
          ) : null}
          {result && result.ignoredColumns.length ? <Notice tone="warning" title={t('marketing.import.ignored', { columns: result.ignoredColumns.join(', ') })} data-testid="import-ignored" /> : null}
          {result && result.rows.length ? (
            <ul className="flex max-h-96 flex-col overflow-y-auto rounded-md border border-border" aria-label={t('marketing.import.rowsTitle')} data-testid="import-rows">
              {result.rows.map((r) => (
                <ImportRowItem key={r.row} row={r} accounts={accounts} />
              ))}
            </ul>
          ) : null}
          {rejectedFile ? <div className="flex justify-end">{rejectedFile}</div> : null}
          {error ? <Notice tone="danger" title={error} data-testid="import-error" /> : null}
          {imported ? (
            <CreateFooter onCancel={close} noCancel action={t('create.done')} onAction={close} testId="import-done" />
          ) : (
            <CreateFooter
              onCancel={close}
              secondary={
                <Button disabled={csv === null || busy} onClick={() => void check()} data-testid="import-preview">
                  {t('marketing.import.preview')}
                </Button>
              }
              action={ready > 0 ? t('marketing.import.runCount', { count: ready }) : t('marketing.import.run')}
              disabled={ready === 0}
              busy={busy}
              onAction={() => void run()}
              testId="import-run"
            />
          )}
        </div>
      </DialogContent>
    </Dialog>
  );
}

export function CampaignTemplates() {
  const { t, format } = useApp();
  const act = useAct();
  const navigate = useNavigate();
  const { subAccountId = '' } = useParams({ strict: false });
  const list = useToolQuery('campaign-templates.list', {});
  const use = async (tpl: { id: string }) => {
    const post = await act({ tool: 'campaign-templates.use', input: { id: tpl.id }, done: () => t('marketing.templates.started'), refresh: [...CAMPAIGN_READS, 'templates.list'] });
    if (post) void navigate({ to: '/s/$subAccountId/marketing/posts/$postId', params: { subAccountId, postId: post.id } });
  };
  return (
    <div className="flex flex-col gap-3">
    <div className="flex justify-end">
      <TemplatePickerButton type="social" chooseLabel={t('marketing.templates.use')} onChoose={(card) => void use(card)} testId="campaign-templates-library" />
    </div>
    <ReadState query={list} empty={(d) => d.templates.length === 0} icon={LayoutTemplate} emptyTitle={t('marketing.templates.empty')} testId="templates">
      {(d) => (
        <div className="grid gap-3 lg:grid-cols-2" data-testid="campaign-templates">
          {d.templates.map((tpl) => (
            <Card key={tpl.id} title={tpl.name}>
              <div className="flex flex-col gap-2 p-3">
                <p className="line-clamp-3 text-body text-text-secondary">{tpl.definition.text}</p>
                <p className="text-small text-text-muted">{format.date(new Date(tpl.updatedAt))}</p>
                <div className="flex gap-2">
                  <Button size="sm" variant="primary" onClick={() => void use(tpl)}>
                    {t('marketing.templates.use')}
                  </Button>
                  <Button size="sm" variant="ghost" onClick={() => void act({ tool: 'campaign-templates.delete', input: { id: tpl.id }, done: () => t('marketing.templates.deleted'), refresh: ['campaign-templates.list', 'templates.list'] })}>
                    {t('marketing.templates.delete')}
                  </Button>
                </div>
              </div>
            </Card>
          ))}
        </div>
      )}
    </ReadState>
    </div>
  );
}

// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import {
  Badge,
  Button,
  Card,
  Checkbox,
  Combobox,
  Dialog,
  DialogContent,
  EmptyState,
  FieldRow,
  Icon,
  Input,
  Menu,
  MenuContent,
  MenuItem,
  MenuSeparator,
  MenuTrigger,
  Notice,
  PageHeader,
  Table,
  TableBody,
  TableCell,
  TableHead,
  TableHeader,
  TableRow,
  fold,
} from '@mados/ui';
import { useNavigate, useParams, useSearch } from '@tanstack/react-router';
import { Camera, Download, History, Layers, Link2, MoreHorizontal, Plus, RefreshCw, Send, Trash2 } from 'lucide-react';
import { useEffect, useRef, useState } from 'react';
import { useApi, useOptionalApi, useToolQuery } from '../api/api-context.tsx';
import { useBoot } from '../api/boot.ts';
import type { ToolOutput } from '../api/tools.generated.ts';
import type { ToolCallError } from '../api/tools.ts';
import { useApp } from '../app-context.tsx';
import { Pager, useCursorPages } from '../money/payments/list-parts.tsx';
import { ModulePage } from '../pages/module-page.tsx';
import { useSettingsChange } from '../settings/access.tsx';
import { mayShow, useMay } from '../shared/may.tsx';
import { MoneyInput } from '../shared/money-input.tsx';
import { TemplatePickerButton } from '../shared/templates/template-picker.tsx';
import { AccountScope, useStaff } from '../shell/scope.tsx';
import { useToast } from '../shell/toasts.tsx';
import { errorOf, FormDialog, Loaded, SkeletonRows } from './parts.tsx';
import { type SnapshotsSearch } from './search.ts';
import { ItemsPicker, itemsOf, kindWord, skipLeavesNothing, skipOf, type PickKind } from './snapshot-items.tsx';
import { CardFields, useCardStep } from './billing-card.tsx';

const ITEM_KINDS = [
  'pipeline', 'workflow', 'calendar', 'calendar-group', 'form', 'site', 'email-template', 'snippet', 'document-template', 'ad-template', 'campaign-template', 'trigger-link', 'custom-field', 'custom-object', 'custom-value',
  'role', 'live-ai-agent', 'knowledge-base', 'ai-skill', 'dashboard', 'project-template', 'help-article', 'review-widget', 'course', 'product', 'membership-offer', 'tag', 'setting',
  'chat-widget', 'review-settings',
] as const;

interface SnapshotVersion {
  version: number;
  createdAt: string;
  fromSubAccountId: string | null;
  counts: Record<string, number>;
}

interface Snapshot {
  id: string;
  name: string;
  latestVersion: number;
  versions: SnapshotVersion[];
  source: { kind: 'own' | 'shared' | 'purchased' | 'starter'; name: string | null };
  protected: boolean;
  deletedAt: string | null;
}

interface Starter {
  id: string;
  name: string;
  businessType: string;
}

type Preview = ToolOutput<'snapshots.apply.preview'>;
type UpdatePreview = ToolOutput<'snapshots.update-applied.preview'>;
type SharedLink = ToolOutput<'snapshots.share-links.list'>['links'][number];

type Job = ToolOutput<'snapshots.jobs.pause'>;

const GATED_TOOLS = [
  'snapshots.apply',
  'snapshots.update',
  'snapshots.update-applied',
  'snapshots.jobs.pause',
  'snapshots.share-links.create',
  'snapshots.share-links.revoke',
  'snapshots.delete',
] as const;
type GatedTool = (typeof GATED_TOOLS)[number];
type Allowed = (tool: GatedTool) => boolean;

function PauseButton({ job, allowed }: { job: Job; allowed: Allowed }) {
  const { t } = useApp();
  const { change } = useSettingsChange();
  const [busy, setBusy] = useState(false);
  if (!allowed('snapshots.jobs.pause') || (job.status !== 'running' && job.status !== 'paused')) return null;
  const resume = job.status === 'paused';
  return (
    <Button
      size="sm"
      variant="secondary"
      disabled={busy}
      data-testid={resume ? 'snapshot-job-resume' : 'snapshot-job-pause'}
      onClick={() => {
        setBusy(true);
        void change({
          tool: 'snapshots.jobs.pause',
          input: { jobId: job.jobId, ...(resume ? { resume: true } : {}) },
          done: () => (resume ? t('snapshots.job.resumed') : t('snapshots.job.paused')),
          refresh: ['snapshots.history.get'],
          manage: false,
        }).finally(() => setBusy(false));
      }}
    >
      {resume ? t('snapshots.job.resume') : t('snapshots.job.pause')}
    </Button>
  );
}

function JobView({ started, name, allowed, testId }: { started: Job; name: (id: string) => string; allowed: Allowed; testId: string }) {
  const { t } = useApp();
  const api = useApi();
  const read = useToolQuery('snapshots.history.get', { jobId: started.jobId });
  const job = read.data?.jobs[0] ?? started;
  const going = job.status === 'running';
  useEffect(() => {
    if (!going) return;
    const timer = window.setInterval(() => api.cache.invalidate('snapshots.history.get'), 3000);
    return () => window.clearInterval(timer);
  }, [going, api]);
  return (
    <>
      <Notice tone={job.status === 'failed' ? 'danger' : 'success'} title={t('snapshots.jobStatus', { status: t(`snapshots.status.${job.status}`) })} data-testid={testId} />
      <div className="flex justify-end">
        <PauseButton job={job} allowed={allowed} />
      </div>
      <ul className="flex flex-col divide-y divide-border">
        {job.results.map((r) => (
          <li key={r.subAccountId} className="flex flex-col gap-0.5 py-2">
            <span className="flex items-center gap-2 text-body-medium text-text">
              {name(r.subAccountId)}
              {r.status === 'done' ? null : <Badge tone={r.status === 'failed' ? 'danger' : 'neutral'}>{r.status}</Badge>}
            </span>
            <span className="text-small text-text-muted">{t('snapshots.copiedKept', { copied: r.copied.length, kept: r.kept.length })}</span>
            {r.warnings.map((w) => (
              <span key={w} className="text-small text-text-muted">
                {w}
              </span>
            ))}
            {r.error ? <span className="text-small text-danger">{r.error}</span> : null}
          </li>
        ))}
      </ul>
    </>
  );
}

export function SnapshotsScreen() {
  const { subAccountId } = useParams({ strict: false });
  const { t } = useApp();
  const api = useOptionalApi();
  const { staff, probe } = useStaff();
  if (!api || !subAccountId) return <ModulePage module="home" />;
  return (
    <>
      {probe}
      {staff === null ? (
        <div className="px-4 py-5 md:px-6">
          <SkeletonRows rows={4} />
        </div>
      ) : staff ? (
        <AccountScope>
          <SnapshotsPage from={subAccountId} />
        </AccountScope>
      ) : (
        <EmptyState className="py-16" icon={Camera} title={t('snapshots.agencyOnly')} description={t('snapshots.agencyOnlyDescription')} />
      )}
    </>
  );
}

const DEFAULT_KINDS: readonly string[] = ['pipeline', 'workflow', 'calendar', 'custom-field', 'custom-value', 'tag'];

const kindOrder = (kind: string) => {
  const at = (ITEM_KINDS as readonly string[]).indexOf(kind);
  return at === -1 ? ITEM_KINDS.length : at;
};

function CreateDialog({ open, onClose, from, clients }: { open: boolean; onClose: () => void; from: string | null; clients: { id: string; name: string }[] }) {
  const { t } = useApp();
  const api = useApi();
  const toast = useToast();
  const [name, setName] = useState('');
  const [selectedSource, setSource] = useState<string | null>(null);
  const source = selectedSource ?? from ?? clients[0]?.id ?? '';
  const listed = useToolQuery('snapshots.items.list', open && source ? { subAccountId: source } : null);
  const kinds: PickKind[] = (listed.data?.kinds ?? []).map((k) => ({ kind: k.kind, items: k.items })).sort((a, b) => kindOrder(a.kind) - kindOrder(b.kind));
  const [off, setOff] = useState<Set<string>>(new Set());
  const [listFor, setListFor] = useState<string | null>(null);
  if (listed.data !== undefined && listFor !== source) {
    setListFor(source);
    setOff(new Set((listed.data?.kinds ?? []).filter((k) => !DEFAULT_KINDS.includes(k.kind)).flatMap((k) => k.items.map((i) => i.id))));
  }
  const items = itemsOf(kinds, off);
  return (
    <FormDialog
      open={open}
      onClose={onClose}
      testId="snapshot-create"
      title={t('snapshots.create')}
      submit={t('snapshots.createSubmit')}
      disabled={!name.trim() || !source || listed.data === undefined || items.length === 0}
      fields={['name', 'items']}
      onSubmit={async () => {
        try {
          await api.change('snapshots.create', { name: name.trim(), fromSubAccountId: source, items });
          api.cache.invalidate('snapshots.list');
          toast({ message: t('snapshots.created', { name: name.trim() }) });
          setName('');
          return null;
        } catch (caught) {
          return errorOf(caught);
        }
      }}
    >
      {(error) => (
        <>
          <FieldRow label={t('snapshots.name')} htmlFor="snapshot-name" error={error?.fieldMessage('name') ?? null}>
            <Input id="snapshot-name" autoFocus value={name} onChange={(e) => setName(e.target.value)} />
          </FieldRow>
          <FieldRow label={t('snapshots.from')} htmlFor="snapshot-from">
            <Combobox
              id="snapshot-from"
              value={source || null}
              onValueChange={setSource}
              options={clients.map((c) => ({ id: c.id, label: c.name }))}
              text={{ label: t('snapshots.from'), placeholder: t('menuLayouts.find'), search: t('menuLayouts.find'), empty: t('agency.rebilling.noMatch') }}
            />
          </FieldRow>
          <fieldset className="flex flex-col gap-1">
            <legend className="pb-1 text-body-medium text-text">{t('snapshots.items')}</legend>
            {error?.fieldMessage('items') ? <p className="pb-1 text-small text-danger">{error.fieldMessage('items')}</p> : null}
            <Loaded query={listed}>
              {() =>
                kinds.length === 0 ? (
                  <p className="text-body text-text-muted">{t('snapshots.pick.nothing')}</p>
                ) : (
                  <div className="max-h-80 overflow-y-auto">
                    <ItemsPicker kinds={kinds} off={off} onChange={setOff} testId="snapshot-create-items" />
                  </div>
                )
              }
            </Loaded>
          </fieldset>
        </>
      )}
    </FormDialog>
  );
}

function PushDialog({ target, onClose, clients, allowed }: { target: { snapshot?: Snapshot; starter?: Starter } | null; onClose: () => void; clients: { id: string; name: string }[]; allowed: Allowed }) {
  const { t } = useApp();
  const api = useApi();
  const toast = useToast();
  const [chosen, setChosen] = useState<string[]>([]);
  const [filter, setFilter] = useState('');
  const pages = useCursorPages(JSON.stringify([target?.snapshot?.id ?? target?.starter?.id ?? null, filter]));
  const offset = Number(pages.cursor ?? 0);
  const query = fold(filter.trim());
  const matches = target ? clients.filter((c) => !query || fold(c.name).includes(query)) : [];
  const pageSize = 50;
  const [picked, setPicked] = useState<PickKind[] | null>(null);
  const [off, setOff] = useState<Set<string>>(new Set());
  const [preview, setPreview] = useState<Preview | null>(null);
  const [replace, setReplace] = useState<string[]>([]);
  const [job, setJob] = useState<Job | null>(null);
  const [problem, setProblem] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);
  const [seen, setSeen] = useState(target);
  if (target !== seen) {
    setSeen(target);
    setChosen([]);
    setFilter('');
    setPicked(null);
    setOff(new Set());
    setPreview(null);
    setReplace([]);
    setJob(null);
    setProblem(null);
  }
  const name = (id: string) => clients.find((c) => c.id === id)?.name ?? id;
  const what = target?.snapshot ? { id: target.snapshot.id } : target?.starter ? { starterId: target.starter.id } : {};
  const skip = picked ? skipOf(picked, off) : [];
  const run = async (work: () => Promise<void>) => {
    setBusy(true);
    setProblem(null);
    try {
      await work();
    } catch (caught) {
      setProblem(errorOf(caught).message);
    } finally {
      setBusy(false);
    }
  };
  const ask = () =>
    run(async () => {
      const out = await api.call('snapshots.apply.preview', { ...what, subAccountIds: chosen });
      setOff(new Set());
      setPicked(out.kinds.map((k) => ({ kind: k.kind, items: k.items.map((i) => ({ id: i.sourceId, name: i.name, needs: i.needs })) })));
    });
  const review = () =>
    run(async () => {
      setReplace([]);
      setPreview(await api.call('snapshots.apply.preview', { ...what, subAccountIds: chosen, ...(skip.length ? { skip } : {}) }));
    });
  const push = async () => {
    if (!preview) return;
    setBusy(true);
    setProblem(null);
    const replaceList = preview.results.flatMap((r) => r.clashes.filter((c) => replace.includes(`${r.subAccountId}:${c.kind}:${c.name}`)).map((c) => ({ subAccountId: r.subAccountId, kind: c.kind, name: c.name })));
    try {
      const { data } = await api.change('snapshots.apply', { ...what, subAccountIds: chosen, ...(replaceList.length ? { replace: replaceList } : {}), ...(skip.length ? { skip } : {}) });
      setJob(data);
      api.cache.invalidate('snapshots.history.get', 'snapshots.list');
      toast({ message: t('snapshots.pushed', { count: chosen.length }) });
    } catch (caught) {
      setProblem(errorOf(caught).message);
    } finally {
      setBusy(false);
    }
  };
  return (
    <Dialog open={target !== null} onOpenChange={(open) => (open ? null : onClose())}>
      <DialogContent title={t('snapshots.pushTitle', { name: target?.snapshot?.name ?? target?.starter?.name ?? '' })} closeLabel={t('shell.close')} data-testid="snapshot-push" className="max-w-160">
        <div className="flex flex-col gap-3">
          {problem ? <Notice tone="danger" title={t('account.refused')} description={problem} /> : null}
          {job ? (
            <>
              <JobView started={job} name={name} allowed={allowed} testId="snapshot-push-result" />
              <div className="flex justify-end">
                <Button variant="primary" onClick={onClose}>
                  {t('snapshots.done')}
                </Button>
              </div>
            </>
          ) : preview ? (
            <>
              {preview.results.map((r) => (
                <Card key={r.subAccountId} title={name(r.subAccountId)} data-flat>
                  <div className="flex flex-col gap-2 px-4 pb-3 text-body">
                    <span className="text-text">{t('snapshots.adds', { count: r.add.length })}</span>
                    {r.clashes.length ? (
                      <div className="flex flex-col gap-1">
                        <span className="text-text">{t('snapshots.clashes', { count: r.clashes.length })}</span>
                        {r.clashes.map((c) => {
                          const key = `${r.subAccountId}:${c.kind}:${c.name}`;
                          return (
                            <label key={key} className="flex items-center gap-2 text-text-secondary">
                              <Checkbox checked={replace.includes(key)} onCheckedChange={(on) => setReplace((all) => (on === true ? [...all, key] : all.filter((x) => x !== key)))} />
                              {t('snapshots.replace', { name: c.name, kind: t(kindWord(c.kind)) })}
                              {c.editedLocally ? <Badge tone="warning">{t('snapshots.editedLocally')}</Badge> : null}
                            </label>
                          );
                        })}
                      </div>
                    ) : null}
                    {r.bindings.length ? <span className="text-small text-text-muted">{t('snapshots.bindings', { list: r.bindings.map((b) => b.name).join(', ') })}</span> : null}
                  </div>
                </Card>
              ))}
              <div className="flex justify-end gap-2">
                <Button variant="ghost" onClick={() => setPreview(null)}>
                  {t('snapshots.back')}
                </Button>
                <Button variant="primary" disabled={busy} onClick={() => void push()} data-testid="snapshot-push-submit">
                  <Icon icon={Send} size="sm" />
                  {t('snapshots.pushTo', { count: chosen.length })}
                </Button>
              </div>
            </>
          ) : picked ? (
            <>
              <div className="max-h-96 overflow-y-auto">
                <ItemsPicker kinds={picked} off={off} onChange={setOff} testId="snapshot-items" />
              </div>
              <div className="flex justify-end gap-2">
                <Button variant="ghost" onClick={() => setPicked(null)}>
                  {t('snapshots.back')}
                </Button>
                <Button variant="primary" disabled={busy || skipLeavesNothing(picked, off)} onClick={() => void review()} data-testid="snapshot-items-next">
                  {t('snapshots.pick.continue')}
                </Button>
              </div>
            </>
          ) : (
            <>
              <Input value={filter} onChange={(event) => setFilter(event.target.value)} aria-label={t('menuLayouts.find')} placeholder={t('menuLayouts.find')} />
              <div className="flex max-h-72 flex-col gap-1 overflow-y-auto" role="group" aria-label={t('snapshots.pushPick')}>
                {matches.slice(offset, offset + pageSize).map((c) => (
                  <label key={c.id} className="flex items-center gap-2 text-body text-text">
                    <Checkbox checked={chosen.includes(c.id)} onCheckedChange={(on) => setChosen((all) => (on === true ? [...all, c.id] : all.filter((x) => x !== c.id)))} aria-label={c.name} />
                    {c.name}
                  </label>
                ))}
              </div>
              <Pager page={pages.page} nextCursor={offset + pageSize < matches.length ? String(offset + pageSize) : null} onNext={pages.next} onPrevious={pages.previous} testId="snapshot-target-pages" />
              <div className="flex justify-end gap-2">
                <Button variant="ghost" onClick={onClose}>
                  {t('records.cancel')}
                </Button>
                <Button variant="primary" disabled={chosen.length === 0 || busy} onClick={() => void ask()} data-testid="snapshot-preview">
                  {t('snapshots.preview')}
                </Button>
              </div>
            </>
          )}
        </div>
      </DialogContent>
    </Dialog>
  );
}

function UpdateDialog({ snapshot, onClose, clients, allowed }: { snapshot: Snapshot | null; onClose: () => void; clients: { id: string; name: string }[]; allowed: Allowed }) {
  const { t } = useApp();
  const api = useApi();
  const toast = useToast();
  const preview = useToolQuery('snapshots.update-applied.preview', snapshot ? { id: snapshot.id, version: snapshot.latestVersion } : null);
  const [replace, setReplace] = useState<string[]>([]);
  const [job, setJob] = useState<Job | null>(null);
  const [problem, setProblem] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);
  const [seen, setSeen] = useState(snapshot);
  if (snapshot !== seen) {
    setSeen(snapshot);
    setReplace([]);
    setJob(null);
    setProblem(null);
  }
  const name = (id: string) => clients.find((c) => c.id === id)?.name ?? id;
  const keyOf = (subAccountId: string, item: { kind: string; name: string }) => `${subAccountId}:${item.kind}:${item.name}`;
  const update = async (results: UpdatePreview['results']) => {
    if (!snapshot) return;
    setBusy(true);
    setProblem(null);
    const replaceList = results.flatMap((r) => r.editedLocally.filter((c) => replace.includes(keyOf(r.subAccountId, c))).map((c) => ({ subAccountId: r.subAccountId, kind: c.kind, name: c.name })));
    try {
      const { data } = await api.change('snapshots.update-applied', {
        id: snapshot.id,
        version: snapshot.latestVersion,
        subAccountIds: results.map((r) => r.subAccountId),
        ...(replaceList.length ? { replace: replaceList } : {}),
      });
      setJob(data);
      api.cache.invalidate('snapshots.history.get', 'snapshots.update-applied.preview');
      toast({ message: t('snapshots.updatePushed', { count: data.results.length }) });
    } catch (caught) {
      setProblem(errorOf(caught).message);
    } finally {
      setBusy(false);
    }
  };
  return (
    <Dialog open={snapshot !== null} onOpenChange={(open) => (open ? null : onClose())}>
      <DialogContent title={t('snapshots.updateTitle', { name: snapshot?.name ?? '', version: snapshot?.latestVersion ?? '' })} closeLabel={t('shell.close')} data-testid="snapshot-update" className="max-w-160">
        <div className="flex flex-col gap-3">
          {problem ? <Notice tone="danger" title={t('account.refused')} description={problem} /> : null}
          {job ? (
            <>
              <JobView started={job} name={name} allowed={allowed} testId="snapshot-update-result" />
              <div className="flex justify-end">
                <Button variant="primary" onClick={onClose}>
                  {t('snapshots.done')}
                </Button>
              </div>
            </>
          ) : (
            <Loaded query={preview}>
              {(data) =>
                data.results.length === 0 ? (
                  <EmptyState icon={RefreshCw} title={t('snapshots.update.nothing')} />
                ) : (
                  <>
                    {data.results.map((r) => {
                      const edited = new Set(r.editedLocally.map((c) => keyOf(r.subAccountId, c)));
                      const added = new Set(r.added.map((c) => keyOf(r.subAccountId, c)));
                      const changes = r.changed.filter((c) => !edited.has(keyOf(r.subAccountId, c)) && !added.has(keyOf(r.subAccountId, c)));
                      const itemList = (items: UpdatePreview['results'][number]['changed']) => items.map((c) => t('snapshots.update.item', { name: c.name, kind: t(kindWord(c.kind)) })).join(', ');
                      return (
                        <Card key={r.subAccountId} title={name(r.subAccountId)} data-testid="snapshot-update-preview" data-flat>
                          <div className="flex flex-col gap-2 px-4 pb-3 text-body">
                            <span className="text-small text-text-muted">{t('snapshots.update.from', { version: r.from })}</span>
                            {r.added.length ? (
                              <div className="flex flex-col gap-1" data-testid="snapshot-update-added">
                                <span className="text-text">{t('snapshots.update.adds', { count: r.added.length })}</span>
                                <span className="text-small text-text-muted">{itemList(r.added)}</span>
                              </div>
                            ) : null}
                            {changes.length ? (
                              <div className="flex flex-col gap-1" data-testid="snapshot-update-changed">
                                <span className="text-text">{t('snapshots.update.changes', { count: changes.length })}</span>
                                <span className="text-small text-text-muted">{itemList(changes)}</span>
                              </div>
                            ) : null}
                            {r.editedLocally.length ? (
                              <div className="flex flex-col gap-1">
                                <span className="text-text">{t('snapshots.update.edited', { count: r.editedLocally.length })}</span>
                                {r.editedLocally.map((c) => {
                                  const key = keyOf(r.subAccountId, c);
                                  return (
                                    <label key={key} className="flex items-center gap-2 text-text-secondary">
                                      <Checkbox checked={replace.includes(key)} onCheckedChange={(on) => setReplace((all) => (on === true ? [...all, key] : all.filter((x) => x !== key)))} />
                                      {t('snapshots.replace', { name: c.name, kind: t(kindWord(c.kind)) })}
                                    </label>
                                  );
                                })}
                              </div>
                            ) : null}
                            {r.changed.length === 0 ? <span className="text-small text-text-muted">{t('snapshots.update.versionOnly')}</span> : null}
                            {r.warnings.length ? (
                              <Notice
                                tone="warning"
                                title={t('snapshots.update.warnings', { count: r.warnings.length })}
                                description={
                                  <ul className="flex flex-col gap-1">
                                    {r.warnings.map((w) => (
                                      <li key={w}>{w}</li>
                                    ))}
                                  </ul>
                                }
                                data-testid="snapshot-update-warnings"
                              />
                            ) : null}
                          </div>
                        </Card>
                      );
                    })}
                    <div className="flex justify-end gap-2">
                      <Button variant="ghost" onClick={onClose}>
                        {t('records.cancel')}
                      </Button>
                      <Button variant="primary" disabled={busy} onClick={() => void update(data.results)} data-testid="snapshot-update-submit">
                        <Icon icon={RefreshCw} size="sm" />
                        {t('snapshots.update.submit', { count: data.results.length })}
                      </Button>
                    </div>
                  </>
                )
              }
            </Loaded>
          )}
        </div>
      </DialogContent>
    </Dialog>
  );
}

function SnapshotDialog({ snapshot, onClose, names }: { snapshot: Snapshot | null; onClose: () => void; names: Map<string, string> }) {
  const { t, format } = useApp();
  const read = useToolQuery('snapshots.get', snapshot ? { id: snapshot.id } : null);
  return (
    <Dialog open={snapshot !== null} onOpenChange={(open) => (open ? null : onClose())}>
      <DialogContent title={snapshot?.name ?? ''} closeLabel={t('shell.close')} data-testid="snapshot-detail" className="max-w-160">
        <Loaded query={read}>
          {(data) => (
            <div className="flex max-h-96 flex-col gap-3 overflow-y-auto">
              {[...data.versions].reverse().map((v) => {
                const kinds = [...new Set(v.items.map((i) => i.kind))].sort((a, b) => kindOrder(a) - kindOrder(b));
                const from = v.fromSubAccountId ? (names.get(v.fromSubAccountId) ?? null) : null;
                return (
                  <Card key={v.version} title={t('snapshots.detail.version', { version: v.version })} data-testid={`snapshot-version-${v.version}`} data-flat>
                    <div className="flex flex-col gap-2 px-4 pb-3 text-body">
                      <span className="text-small text-text-muted">{from ? t('snapshots.detail.madeFrom', { date: format.date(new Date(v.createdAt)), name: from }) : format.date(new Date(v.createdAt))}</span>
                      {kinds.length === 0 ? <span className="text-text-muted">{t('snapshots.detail.empty')}</span> : null}
                      {kinds.map((kind) => (
                        <div key={kind} className="flex flex-col gap-0.5">
                          <span className="text-body-medium text-text">{t(kindWord(kind))}</span>
                          <span className="text-small text-text-muted">
                            {v.items
                              .filter((i) => i.kind === kind)
                              .map((i) => i.name)
                              .join(', ')}
                          </span>
                        </div>
                      ))}
                      {v.bindings.length ? <span className="text-small text-text-muted">{t('snapshots.bindings', { list: v.bindings.map((b) => b.name).join(', ') })}</span> : null}
                    </div>
                  </Card>
                );
              })}
            </div>
          )}
        </Loaded>
      </DialogContent>
    </Dialog>
  );
}

function ShareDialog({ snapshot, onClose, allowed }: { snapshot: Snapshot | null; onClose: () => void; allowed: Allowed }) {
  const { t, format } = useApp();
  const api = useApi();
  const toast = useToast();
  const [price, setPrice] = useState<number | null>(null);
  const [isProtected, setProtected] = useState(false);
  const [link, setLink] = useState<string | null>(null);
  const [shownFor, setShownFor] = useState<string | null>(snapshot?.id ?? null);
  if ((snapshot?.id ?? null) !== shownFor) {
    setShownFor(snapshot?.id ?? null);
    setPrice(null);
    setProtected(false);
    setLink(null);
  }
  const listed = useToolQuery('snapshots.share-links.list', snapshot && allowed('snapshots.share-links.create') ? { id: snapshot.id } : null);
  const [revokedHere, setRevokedHere] = useState<SharedLink[]>([]);
  const revokedIds = new Set(revokedHere.map((l) => l.id));
  const mine: SharedLink[] = [...(listed.data?.links ?? []).filter((l) => !revokedIds.has(l.id)), ...revokedHere.filter((l) => l.snapshotId === snapshot?.id)].sort(
    (a, b) => b.createdAt.localeCompare(a.createdAt) || b.id.localeCompare(a.id),
  );
  const revoke = async (l: SharedLink) => {
    try {
      const { data } = await api.change('snapshots.share-links.revoke', { id: l.id });
      setRevokedHere((all) => [...all.filter((x) => x.id !== l.id), { ...l, ...data, createdAt: l.createdAt }]);
      api.cache.invalidate('snapshots.share-links.list');
      if (link !== null && link === l.url) setLink(null);
      toast({ message: t('snapshots.links.revoked') });
    } catch (caught) {
      toast({ message: errorOf(caught).message, tone: 'danger' });
    }
  };
  return (
    <FormDialog
      open={snapshot !== null}
      onClose={() => {
        setLink(null);
        onClose();
      }}
      testId="snapshot-share"
      keepOpen
      title={t('snapshots.shareTitle', { name: snapshot?.name ?? '' })}
      description={t('snapshots.shareDescription')}
      submit={link ? t('snapshots.another') : price ? t('snapshots.sell') : t('snapshots.share')}
      fields={['price', 'expiresAt']}
      onSubmit={async () => {
        if (!snapshot) return null;
        try {
          const { data } = await api.change('snapshots.share-links.create', {
            id: snapshot.id,
            ...(isProtected ? { protected: true } : {}),
            ...(price ? { price: { amountMicros: price, currency: 'USD' } } : {}),
          });
          setLink(data.url);
          api.cache.invalidate('snapshots.share-links.list');
          return null;
        } catch (caught) {
          return errorOf(caught);
        }
      }}
    >
      {(error) => (
        <>
          {link ? (
            <div className="flex items-center gap-2" data-testid="snapshot-link">
              <Input readOnly value={link} aria-label={t('snapshots.link')} onFocus={(e) => e.currentTarget.select()} />
              <Button onClick={() => void navigator.clipboard.writeText(link)}>{t('snapshots.copy')}</Button>
            </div>
          ) : null}
          <FieldRow label={t('snapshots.price')} htmlFor="share-price" error={error?.fieldMessage('price') ?? null}>
            <MoneyInput id="share-price" value={price} onChange={setPrice} currency="USD" />
          </FieldRow>
          <label className="flex items-center gap-2 text-body text-text">
            <Checkbox checked={isProtected} onCheckedChange={(on) => setProtected(on === true)} />
            {t('snapshots.protected')}
          </label>
          {mine.length ? (
            <section className="flex flex-col gap-1" aria-label={t('snapshots.links.title')} data-testid="snapshot-links">
              <span className="text-body-medium text-text">{t('snapshots.links.title')}</span>
              <ul className="flex flex-col divide-y divide-border">
                {mine.map((l) => (
                  <li key={l.id} className="flex items-center justify-between gap-2 py-2" data-link-status={l.status}>
                    <span className="flex min-w-0 flex-col gap-0.5">
                      <span className="truncate text-small text-text">{l.url ?? ''}</span>
                      <span className="flex items-center gap-2 text-small text-text-muted">
                        {l.price ? format.micros(l.price.amountMicros, l.price.currency) : t('snapshots.links.free')}
                        {l.protected ? <Badge>{t('snapshots.protectedBadge')}</Badge> : null}
                        {l.status === 'active' ? null : <Badge>{t(`snapshots.links.status.${l.status}`)}</Badge>}
                        <span>{t('snapshots.links.created', { date: format.date(new Date(l.createdAt)) })}</span>
                      </span>
                    </span>
                    <span className="flex shrink-0 gap-1">
                      {l.status === 'active' && l.url !== null ? (
                        <Button size="sm" variant="ghost" onClick={() => void navigator.clipboard.writeText(l.url ?? '')}>
                          {t('snapshots.copy')}
                        </Button>
                      ) : null}
                      {l.status === 'active' && allowed('snapshots.share-links.revoke') ? (
                        <Button size="sm" variant="danger" onClick={() => void revoke(l)} data-testid="snapshot-link-revoke">
                          {t('snapshots.links.revoke')}
                        </Button>
                      ) : null}
                    </span>
                  </li>
                ))}
              </ul>
              <p className="text-small text-text-muted">{t('snapshots.links.note')}</p>
            </section>
          ) : null}
        </>
      )}
    </FormDialog>
  );
}

const forSale = (error: ToolCallError | null) => error !== null && error.code === 'invalid_input' && (error.fieldMessage('token') ?? '').includes('snapshots.purchase');

const tokenOf = (link: string) => link.trim().split('/').filter(Boolean).pop() ?? '';

const BUY_TOOLS = ['snapshots.purchase'] as const;

function BuyShared({ token }: { token: string }) {
  const { t, format } = useApp();
  const api = useApi();
  const toast = useToast();
  const shared = useToolQuery('snapshots.shared.get', { token });
  const { may, probe } = useMay(BUY_TOOLS);
  const step = useCardStep(true, { fieldsUrl: shared.data ? shared.data.fieldsUrl : shared.error ? null : undefined });
  const [busy, setBusy] = useState(false);
  const [problem, setProblem] = useState<string | null>(null);
  const [pending, setPending] = useState(false);
  const offer = shared.data;
  const waiting = pending || offer?.purchase === 'pending';
  const ended = useRef<(paid: boolean) => void>(() => undefined);
  ended.current = (paid) => {
    setPending(false);
    if (paid) toast({ message: t('snapshots.buy.done', { name: offer?.snapshotName ?? '' }) });
    else setProblem(t('snapshots.buy.failed'));
    api.cache.invalidate('snapshots.shared.get', 'snapshots.list');
  };
  useEffect(() => {
    if (!waiting) return;
    let over = false;
    const timer = window.setInterval(() => {
      void api
        .call('snapshots.shared.get', { token })
        .then((now) => {
          if (over || now.purchase === 'pending') return;
          over = true;
          window.clearInterval(timer);
          ended.current(now.purchase === 'paid');
        })
        .catch(() => undefined);
    }, 2000);
    return () => {
      over = true;
      window.clearInterval(timer);
    };
  }, [waiting, api, token]);
  const buy = async () => {
    setBusy(true);
    setProblem(null);
    try {
      const data = await step.withCard((card, operationId) => api.change('snapshots.purchase', { token, card }, { operationId }).then((r) => r.data));
      api.cache.invalidate('snapshots.shared.get', 'snapshots.list');
      if (data.status === 'paid') toast({ message: t('snapshots.buy.done', { name: data.snapshot?.name ?? offer?.snapshotName ?? '' }) });
      else setPending(true);
    } catch (caught) {
      setProblem(errorOf(caught).message);
    } finally {
      setBusy(false);
    }
  };
  if (shared.error) return <Notice tone="danger" title={t('account.refused')} description={shared.error.message} />;
  if (!offer) return <SkeletonRows rows={2} />;
  const price = offer.price ? format.micros(offer.price.amountMicros, offer.price.currency) : '';
  return (
    <section className="flex flex-col gap-3" aria-label={t('snapshots.buy.title')} data-testid="snapshot-buy">
      {probe}
      <p className="text-body text-text">{t('snapshots.buy.offer', { name: offer.snapshotName, seller: offer.accountName, price })}</p>
      {offer.protected ? <p className="text-small text-text-muted">{t('snapshots.buy.protected')}</p> : null}
      {offer.purchase === 'paid' ? (
        <Notice tone="success" title={t('snapshots.buy.bought')} data-testid="snapshot-buy-bought" />
      ) : waiting ? (
        <Notice tone="info" title={t('snapshots.buy.pending')} description={t('snapshots.buy.pendingDescription')} data-testid="snapshot-buy-pending" />
      ) : offer.status !== 'active' ? (
        <Notice tone="warning" title={t(`snapshots.buy.closed.${offer.status}`)} data-testid="snapshot-buy-closed" />
      ) : may === undefined ? (
        <SkeletonRows rows={2} />
      ) : !mayShow(may, 'snapshots.purchase') || !offer.mayPay ? (
        <Notice tone="warning" title={t('snapshots.buy.notAllowed')} description={t('snapshots.buy.notAllowedDescription')} data-testid="snapshot-buy-not-allowed" />
      ) : (
        <>
          <CardFields step={step} />
          <p className="text-small text-text-muted">{t('account.billing.card.never')}</p>
          {problem ? <Notice tone="danger" title={t('account.refused')} description={problem} data-testid="snapshot-buy-problem" /> : null}
          <div className="flex justify-end">
            <Button type="button" variant="primary" disabled={busy || !step.fieldsUrl || step.check !== null} onClick={() => void buy()} data-testid="snapshot-buy-submit">
              {t('snapshots.buy.submit', { price })}
            </Button>
          </div>
        </>
      )}
    </section>
  );
}

function ImportDialog({ open, onClose, filled = '' }: { open: boolean; onClose: () => void; filled?: string }) {
  const { t } = useApp();
  const api = useApi();
  const toast = useToast();
  const [link, setLink] = useState(filled);
  const [given, setGiven] = useState(filled);
  if (filled !== given) {
    setGiven(filled);
    if (filled) setLink(filled);
  }
  return (
    <FormDialog
      open={open}
      onClose={onClose}
      testId="snapshot-import"
      title={t('snapshots.import')}
      submit={t('snapshots.import')}
      disabled={!link.trim()}
      fields={['token']}
      onSubmit={async () => {
        const token = tokenOf(link);
        try {
          const { data } = await api.change('snapshots.import', { token });
          api.cache.invalidate('snapshots.list');
          toast({ message: t('snapshots.imported', { name: data.name }) });
          setLink('');
          return null;
        } catch (caught) {
          return errorOf(caught);
        }
      }}
    >
      {(error) => (
        <>
          {forSale(error) ? <Notice tone="warning" title={t('snapshots.forSale')} data-testid="snapshot-import-for-sale" /> : null}
          <FieldRow label={t('snapshots.link')} htmlFor="import-link" error={forSale(error) ? null : (error?.fieldMessage('token') ?? null)}>
            <Input id="import-link" autoFocus value={link} onChange={(e) => setLink(e.target.value)} />
          </FieldRow>
          {forSale(error) && tokenOf(link) ? <BuyShared key={tokenOf(link)} token={tokenOf(link)} /> : null}
        </>
      )}
    </FormDialog>
  );
}

function HistoryDialog({ snapshot, onClose, names, allowed }: { snapshot: Snapshot | null; onClose: () => void; names: Map<string, string>; allowed: Allowed }) {
  const { t, format } = useApp();
  const history = useToolQuery('snapshots.history.get', snapshot ? { snapshotId: snapshot.id } : null);
  return (
    <Dialog open={snapshot !== null} onOpenChange={(open) => (open ? null : onClose())}>
      <DialogContent title={t('snapshots.historyTitle', { name: snapshot?.name ?? '' })} closeLabel={t('shell.close')} data-testid="snapshot-history">
        <Loaded query={history}>
          {(data) =>
            data.jobs.length === 0 ? (
              <EmptyState icon={History} title={t('snapshots.noHistory')} />
            ) : (
              <ul className="flex flex-col divide-y divide-border">
                {data.jobs.map((j) => (
                  <li key={j.jobId} className="flex flex-col gap-0.5 py-2" data-job-status={j.status}>
                    <span className="flex items-center gap-2 text-body text-text">
                      {j.kind === 'apply' ? t('snapshots.pushedJob', { version: j.version ?? '' }) : t('snapshots.updatedJob', { version: j.version ?? '' })}
                      {j.status === 'finished' ? null : <Badge>{t(`snapshots.status.${j.status}`)}</Badge>}
                      <PauseButton job={j} allowed={allowed} />
                    </span>
                    <span className="text-small text-text-muted">
                      {format.dateTime(new Date(j.at))} · {j.results.map((r) => names.get(r.subAccountId) ?? '').join(', ')}
                    </span>
                  </li>
                ))}
              </ul>
            )
          }
        </Loaded>
      </DialogContent>
    </Dialog>
  );
}

export function SnapshotsPage({ from = null }: { from?: string | null }) {
  const { t, format } = useApp();
  const navigate = useNavigate();
  const { change } = useSettingsChange();
  const search: SnapshotsSearch = useSearch({ strict: false });
  const list = useToolQuery('snapshots.list', {});
  const starters = useToolQuery('snapshots.starters.list', {});
  const boot = useBoot();
  const clients = boot.data?.may.includes('clients.list') ? boot.data.session.subAccounts : [];
  const names = new Map(clients.map((c) => [c.id, c.name]));
  const [creating, setCreating] = useState(Boolean(search.create));
  const [pushing, setPushing] = useState<{ snapshot?: Snapshot; starter?: Starter } | null>(null);
  const [starting, setStarting] = useState<Starter | null>(null);
  const [sharing, setSharing] = useState<Snapshot | null>(null);
  const [importing, setImporting] = useState(search.import !== undefined);
  const [linkSeen, setLinkSeen] = useState(search.import);
  if (search.import !== linkSeen) {
    setLinkSeen(search.import);
    if (search.import !== undefined) setImporting(true);
  }
  const [history, setHistory] = useState<Snapshot | null>(null);
  const [updating, setUpdating] = useState<Snapshot | null>(null);
  const [opened, setOpened] = useState<Snapshot | null>(null);
  const { may, probe } = useMay(GATED_TOOLS);
  const allowed: Allowed = (tool) => may !== undefined && mayShow(may, tool);
  const live = (list.data?.snapshots ?? []).filter((s) => !s.deletedAt);

  return (
    <div className="flex flex-col" data-testid="snapshots">
      {probe}
      <PageHeader
        title={t('snapshots.title')}
        actions={
          <>
            <Button onClick={() => setImporting(true)} data-testid="snapshot-import-open">
              <Icon icon={Download} size="sm" />
              {t('snapshots.import')}
            </Button>
            <Button variant="primary" onClick={() => setCreating(true)} disabled={clients.length === 0} data-testid="snapshot-create-open">
              <Icon icon={Plus} size="sm" />
              {t('snapshots.create')}
            </Button>
          </>
        }
      />
      <div className="flex flex-col gap-4 px-4 pt-4 pb-8 md:px-6">
        <Loaded query={list}>
          {() =>
            live.length === 0 ? (
              <EmptyState icon={Camera} title={t('snapshots.empty')} />
            ) : (
              <Table data-testid="snapshots-table">
                <TableHeader>
                  <TableRow>
                    <TableHead>{t('snapshots.name')}</TableHead>
                    <TableHead>{t('snapshots.source')}</TableHead>
                    <TableHead>{t('snapshots.version')}</TableHead>
                    <TableHead>{t('snapshots.holds')}</TableHead>
                    <TableHead>{t('snapshots.updated')}</TableHead>
                    <TableHead className="text-end">
                      <span className="sr-only">{t('agency.clients.actions')}</span>
                    </TableHead>
                  </TableRow>
                </TableHeader>
                <TableBody>
                  {live.map((s) => {
                    const latest = s.versions.find((v) => v.version === s.latestVersion) ?? s.versions[s.versions.length - 1];
                    const counts = Object.entries(latest?.counts ?? {}).filter(([, n]) => n > 0);
                    return (
                      <TableRow key={s.id} data-snapshot={s.name}>
                        <TableCell className="font-medium">
                          <Button size="sm" variant="ghost" onClick={() => setOpened(s)} data-testid={`open-${s.name}`}>
                            {s.name}
                          </Button>
                          {s.protected ? <Badge className="ms-2">{t('snapshots.protectedBadge')}</Badge> : null}
                        </TableCell>
                        <TableCell>{t(`snapshots.source.${s.source.kind}`)}{s.source.name ? ` · ${s.source.name}` : ''}</TableCell>
                        <TableCell className="font-mono">v{s.latestVersion}</TableCell>
                        <TableCell className="text-text-muted">{counts.length ? counts.map(([k, n]) => `${format.number(n)} ${k}`).join(', ') : '—'}</TableCell>
                        <TableCell className="text-text-muted">{latest ? format.date(new Date(latest.createdAt)) : ''}</TableCell>
                        <TableCell className="text-end">
                          <div className="flex justify-end gap-1">
                            {allowed('snapshots.apply') ? (
                              <Button size="sm" variant="secondary" onClick={() => setPushing({ snapshot: s })} data-testid={`push-${s.name}`}>
                                <Icon icon={Send} size="sm" />
                                {t('snapshots.push')}
                              </Button>
                            ) : null}
                            <Menu>
                              <MenuTrigger asChild>
                                <Button size="icon-sm" variant="ghost" aria-label={t('snapshots.more', { name: s.name })}>
                                  <Icon icon={MoreHorizontal} />
                                </Button>
                              </MenuTrigger>
                              <MenuContent>
                                <MenuItem onSelect={() => setOpened(s)}>
                                  <Icon icon={Layers} size="sm" />
                                  {t('snapshots.open')}
                                </MenuItem>
                                {allowed('snapshots.update-applied') ? (
                                  <MenuItem onSelect={() => setUpdating(s)}>
                                    <Icon icon={RefreshCw} size="sm" />
                                    {t('snapshots.updateApplied')}
                                  </MenuItem>
                                ) : null}
                                {s.source.kind === 'own' && allowed('snapshots.update') ? (
                                  <MenuItem
                                    onSelect={() =>
                                      void change({ tool: 'snapshots.update', input: { id: s.id }, done: () => t('snapshots.newVersion', { name: s.name }), refresh: ['snapshots.list', 'snapshots.get'], manage: false })
                                    }
                                  >
                                    <Icon icon={Camera} size="sm" />
                                    {t('snapshots.refresh')}
                                  </MenuItem>
                                ) : null}
                                {s.protected || !allowed('snapshots.share-links.create') ? null : (
                                  <MenuItem onSelect={() => setSharing(s)}>
                                    <Icon icon={Link2} size="sm" />
                                    {t('snapshots.shareOrSell')}
                                  </MenuItem>
                                )}
                                <MenuItem onSelect={() => setHistory(s)}>
                                  <Icon icon={History} size="sm" />
                                  {t('snapshots.history')}
                                </MenuItem>
                                {allowed('snapshots.delete') ? (
                                  <>
                                    <MenuSeparator />
                                    <MenuItem
                                      className="text-danger"
                                      onSelect={() => void change({ tool: 'snapshots.delete', input: { id: s.id }, done: () => t('snapshots.deleted', { name: s.name }), refresh: ['snapshots.list'], manage: false })}
                                    >
                                      <Icon icon={Trash2} size="sm" />
                                      {t('snapshots.delete')}
                                    </MenuItem>
                                  </>
                                ) : null}
                              </MenuContent>
                            </Menu>
                          </div>
                        </TableCell>
                      </TableRow>
                    );
                  })}
                </TableBody>
              </Table>
            )
          }
        </Loaded>

        <section className="flex flex-wrap items-center justify-between gap-3 border-t border-border pt-4" aria-label={t('snapshots.starters')} data-testid="snapshot-starters">
          <TemplatePickerButton
            type="snapshot-starter"
            label={t('snapshots.starters.browse')}
            title={t('snapshots.starters.title')}
            chooseLabel={t('snapshots.starters.choose')}
            empty={{ title: t('snapshots.starters.empty') }}
            onChoose={(card) => setStarting(starters.data?.starters.find((s) => s.id === card.id) ?? null)}
            testPrefix="snapshot-starter"
            testId="snapshot-starters-browse"
          />
        </section>
      </div>
      <Dialog open={starting !== null} onOpenChange={(next) => (next ? null : setStarting(null))}>
        <DialogContent title={starting?.name ?? ''} closeLabel={t('shell.close')} data-testid="snapshot-starter-chosen">
          <div className="flex justify-end gap-2">
            <Button
              onClick={() => {
                const s = starting;
                setStarting(null);
                if (s) void change({ tool: 'snapshots.copy', input: { starterId: s.id }, done: () => t('snapshots.copied', { name: s.name }), refresh: ['snapshots.list'], manage: false });
              }}
              data-testid="snapshot-starter-copy"
            >
              {t('snapshots.copyStarter')}
            </Button>
            <Button
              variant="primary"
              onClick={() => {
                const s = starting;
                setStarting(null);
                if (s) setPushing({ starter: s });
              }}
              data-testid="snapshot-starter-push"
            >
              {t('snapshots.push')}
            </Button>
          </div>
        </DialogContent>
      </Dialog>
      <CreateDialog
        open={creating}
        onClose={() => {
          setCreating(false);
          if (search.create) void navigate({ to: '.', search: {} });
        }}
        from={from}
        clients={clients}
      />
      <PushDialog target={pushing} onClose={() => setPushing(null)} clients={clients} allowed={allowed} />
      <UpdateDialog snapshot={updating} onClose={() => setUpdating(null)} clients={clients} allowed={allowed} />
      <SnapshotDialog snapshot={opened} onClose={() => setOpened(null)} names={names} />
      <ShareDialog snapshot={sharing} onClose={() => setSharing(null)} allowed={allowed} />
      <ImportDialog
        open={importing}
        onClose={() => {
          setImporting(false);
          if (search.import !== undefined) void navigate({ to: '.', search: {} });
        }}
        {...(search.import === undefined ? {} : { filled: search.import })}
      />
      <HistoryDialog snapshot={history} onClose={() => setHistory(null)} names={names} allowed={allowed} />
    </div>
  );
}

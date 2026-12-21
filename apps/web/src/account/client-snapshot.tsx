// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { Badge, Button, Checkbox, Dialog, DialogContent, EmptyState, FieldRow, Icon, Notice, Select, SelectContent, SelectGroup, SelectItem, SelectTrigger, SelectValue } from '@mados/ui';
import { Camera, History } from 'lucide-react';
import { useState } from 'react';
import { useApi, useToolQuery } from '../api/api-context.tsx';
import type { ToolOutput } from '../api/tools.generated.ts';
import { useApp } from '../app-context.tsx';
import type { ClientDetails } from './client-parts.ts';
import { errorOf, Loaded } from './parts.tsx';
import { ItemsPicker, kindWord, skipLeavesNothing, skipOf, sourceWord, type PickKind } from './snapshot-items.tsx';

type Preview = ToolOutput<'snapshots.apply.preview'>['results'][number];
type Job = ToolOutput<'snapshots.apply'>;

function useSources() {
  const snapshots = useToolQuery('snapshots.list', {});
  const starters = useToolQuery('snapshots.starters.list', {});
  const own = (snapshots.data?.snapshots ?? []).filter((s) => s.deletedAt === null);
  const nameOf = (job: { snapshotId: string | null; starterId: string | null }) =>
    (job.snapshotId ? snapshots.data?.snapshots.find((s) => s.id === job.snapshotId)?.name : starters.data?.starters.find((s) => s.id === job.starterId)?.name) ?? null;
  return { own, starters: starters.data?.starters ?? [], loaded: snapshots.data !== undefined && starters.data !== undefined, nameOf };
}

export function LoadSnapshotDialog({ client, open, onClose }: { client: ClientDetails; open: boolean; onClose: () => void }) {
  const { t } = useApp();
  const api = useApi();
  const sources = useSources();
  const [picked, setPicked] = useState('');
  const [kinds, setKinds] = useState<PickKind[] | null>(null);
  const [off, setOff] = useState<Set<string>>(new Set());
  const [preview, setPreview] = useState<Preview | null>(null);
  const [replace, setReplace] = useState<string[]>([]);
  const [job, setJob] = useState<Job | null>(null);
  const [problem, setProblem] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);
  const [seen, setSeen] = useState(open);
  if (open !== seen) {
    setSeen(open);
    if (open) {
      setPicked('');
      setKinds(null);
      setOff(new Set());
      setPreview(null);
      setReplace([]);
      setJob(null);
      setProblem(null);
    }
  }
  const [from, id] = picked.split(':');
  const what = from === 'own' && id ? { id } : from === 'starter' && id ? { starterId: id } : null;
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
  const skip = kinds ? skipOf(kinds, off) : [];
  const choose = () =>
    run(async () => {
      if (!what) return;
      const out = await api.call('snapshots.apply.preview', { ...what, subAccountIds: [client.id] });
      setOff(new Set());
      setKinds(out.kinds.map((k) => ({ kind: k.kind, items: k.items.map((i) => ({ id: i.sourceId, name: i.name, needs: i.needs })) })));
    });
  const review = () =>
    run(async () => {
      if (!what) return;
      const { results } = await api.call('snapshots.apply.preview', { ...what, subAccountIds: [client.id], ...(skip.length ? { skip } : {}) });
      setReplace([]);
      setPreview(results.find((r) => r.subAccountId === client.id) ?? { subAccountId: client.id, add: [], clashes: [], bindings: [] });
    });
  const load = () =>
    run(async () => {
      if (!what || !preview) return;
      const replaceList = preview.clashes.filter((c) => replace.includes(`${c.kind}:${c.name}`)).map((c) => ({ subAccountId: client.id, kind: c.kind, name: c.name }));
      const { data } = await api.change('snapshots.apply', { ...what, subAccountIds: [client.id], ...(replaceList.length ? { replace: replaceList } : {}), ...(skip.length ? { skip } : {}) });
      setJob(data);
      api.cache.invalidate('snapshots.history.get', 'snapshots.list');
    });
  const result = job?.results.find((r) => r.subAccountId === client.id) ?? null;
  const adds = preview ? [...new Set(preview.add.map((a) => a.kind))].map((kind) => ({ kind, count: preview.add.filter((a) => a.kind === kind).length })) : [];

  return (
    <Dialog open={open} onOpenChange={(next) => (next ? null : onClose())}>
      <DialogContent title={t('agency.client.snapshot.title', { name: client.name })} closeLabel={t('shell.close')} className="max-w-160" data-testid="client-snapshot-load">
        <div className="flex flex-col gap-4">
          {problem ? <Notice tone="danger" title={t('account.refused')} description={problem} /> : null}
          {job ? (
            <>
              <Notice
                tone={job.status === 'failed' || result?.status === 'failed' ? 'danger' : 'success'}
                title={t(`agency.client.snapshot.status.${job.status}`)}
                description={result ? (result.error ?? t('snapshots.copiedKept', { copied: result.copied.length, kept: result.kept.length })) : undefined}
                data-testid="client-snapshot-result"
              />
              {result && result.warnings.length > 0 ? (
                <ul className="list-disc ps-5 text-small text-text-muted">
                  {result.warnings.map((w) => (
                    <li key={w}>{w}</li>
                  ))}
                </ul>
              ) : null}
              <div className="flex justify-end">
                <Button variant="primary" onClick={onClose}>
                  {t('snapshots.done')}
                </Button>
              </div>
            </>
          ) : preview ? (
            <>
              <div className="flex flex-col gap-3 text-body" data-testid="client-snapshot-review">
                <span className="text-body-medium text-text">{t('snapshots.adds', { count: preview.add.length })}</span>
                {adds.length > 0 ? (
                  <ul className="flex flex-wrap gap-2">
                    {adds.map((a) => (
                      <li key={a.kind}>
                        <Badge>
                          {t(kindWord(a.kind))} · {a.count}
                        </Badge>
                      </li>
                    ))}
                  </ul>
                ) : null}
                {preview.clashes.length > 0 ? (
                  <div className="flex flex-col gap-2">
                    <span className="text-body-medium text-text">{t('snapshots.clashes', { count: preview.clashes.length })}</span>
                    {preview.clashes.map((c) => {
                      const key = `${c.kind}:${c.name}`;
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
                {preview.bindings.length > 0 ? <span className="text-small text-text-muted">{t('snapshots.bindings', { list: preview.bindings.map((b) => b.name).join(', ') })}</span> : null}
              </div>
              <div className="flex justify-end gap-2">
                <Button variant="ghost" onClick={() => setPreview(null)}>
                  {t('snapshots.back')}
                </Button>
                <Button variant="primary" disabled={busy} onClick={() => void load()} data-testid="client-snapshot-submit">
                  {t('agency.client.snapshot.load')}
                </Button>
              </div>
            </>
          ) : kinds ? (
            <>
              <div className="max-h-96 overflow-y-auto">
                <ItemsPicker kinds={kinds} off={off} onChange={setOff} testId="client-snapshot-items" />
              </div>
              <div className="flex justify-end gap-2">
                <Button variant="ghost" onClick={() => setKinds(null)}>
                  {t('snapshots.back')}
                </Button>
                <Button variant="primary" disabled={busy || skipLeavesNothing(kinds, off)} onClick={() => void review()} data-testid="client-snapshot-items-next">
                  {t('snapshots.pick.continue')}
                </Button>
              </div>
            </>
          ) : (
            <>
              {sources.loaded && sources.own.length + sources.starters.length === 0 ? (
                <EmptyState icon={Camera} title={t('agency.client.snapshot.none')} />
              ) : (
                <FieldRow label={t('agency.client.snapshot.pick')} htmlFor="client-snapshot-pick">
                  <Select value={picked} onValueChange={setPicked}>
                    <SelectTrigger id="client-snapshot-pick" data-testid="client-snapshot-pick">
                      <SelectValue placeholder={t('agency.client.snapshot.step.pick')} />
                    </SelectTrigger>
                    <SelectContent>
                      {sources.own.length > 0 ? (
                        <SelectGroup aria-label={t('snapshots.title')}>
                          {sources.own.map((s) => {
                            const word = sourceWord(s.source);
                            return (
                              <SelectItem key={s.id} value={`own:${s.id}`}>
                                {word ? t('snapshots.pick.named', { name: s.name, source: t(word) }) : s.name}
                              </SelectItem>
                            );
                          })}
                        </SelectGroup>
                      ) : null}
                      {sources.starters.length > 0 ? (
                        <SelectGroup aria-label={t('snapshots.starters')}>
                          {sources.starters.map((s) => (
                            <SelectItem key={s.id} value={`starter:${s.id}`}>
                              {t('snapshots.pick.named', { name: s.name, source: t('snapshots.pick.source.starter') })}
                            </SelectItem>
                          ))}
                        </SelectGroup>
                      ) : null}
                    </SelectContent>
                  </Select>
                </FieldRow>
              )}
              <div className="flex justify-end gap-2">
                <Button variant="ghost" onClick={onClose}>
                  {t('records.cancel')}
                </Button>
                <Button variant="primary" disabled={!what || busy} onClick={() => void choose()} data-testid="client-snapshot-review-open">
                  {t('agency.client.snapshot.continue')}
                </Button>
              </div>
            </>
          )}
        </div>
      </DialogContent>
    </Dialog>
  );
}

export function SnapshotHistoryDialog({ client, open, onClose }: { client: ClientDetails; open: boolean; onClose: () => void }) {
  const { t, format } = useApp();
  const sources = useSources();
  const history = useToolQuery('snapshots.history.get', open ? { subAccountId: client.id } : null);
  return (
    <Dialog open={open} onOpenChange={(next) => (next ? null : onClose())}>
      <DialogContent title={t('agency.client.snapshot.historyTitle', { name: client.name })} closeLabel={t('shell.close')} className="max-w-160" data-testid="client-snapshot-history">
        <Loaded query={history}>
          {(data) =>
            data.jobs.length === 0 ? (
              <EmptyState icon={History} title={t('agency.client.snapshot.noHistory')} />
            ) : (
              <ul className="flex flex-col divide-y divide-border">
                {data.jobs.map((j) => {
                  const mine = j.results.find((r) => r.subAccountId === client.id);
                  const state = mine?.status ?? j.status;
                  return (
                    <li key={j.jobId} className="flex items-center gap-3 py-2.5" data-testid="client-snapshot-job">
                      <Icon icon={Camera} size="sm" className="shrink-0 text-text-muted" />
                      <div className="flex min-w-0 flex-1 flex-col gap-0.5">
                        <span className="truncate text-body-medium text-text">{sources.nameOf(j) ?? t('agency.client.snapshot.removed')}</span>
                        <span className="text-small text-text-muted">
                          {j.kind === 'apply' ? t('snapshots.pushedJob', { version: j.version ?? '' }) : t('snapshots.updatedJob', { version: j.version ?? '' })} · {format.dateTime(new Date(j.at))}
                        </span>
                      </div>
                      {state === 'done' || state === 'finished' ? null : <Badge tone={state === 'failed' ? 'danger' : 'neutral'}>{t(`agency.client.snapshot.result.${state}`)}</Badge>}
                    </li>
                  );
                })}
              </ul>
            )
          }
        </Loaded>
      </DialogContent>
    </Dialog>
  );
}

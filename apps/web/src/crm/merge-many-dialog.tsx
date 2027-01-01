// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { Button, Dialog, DialogContent, Icon, Notice, Skeleton } from '@mados/ui';
import { useNavigate } from '@tanstack/react-router';
import { GitMerge } from 'lucide-react';
import { useEffect, useMemo, useState } from 'react';
import { useApi, useToolQuery } from '../api/api-context.tsx';
import { useApp } from '../app-context.tsx';
import { kindWord } from '../records/kinds.ts';
import { useNamedChange } from '../records/page/side-cards.tsx';
import type { RecordKindConfig, RecordRow } from '../records/types.ts';
import { allFields, isEmpty, Value, type FieldRef } from '../records/values.tsx';

const BATCH = 100;
export const MERGE_MANY_MOST = BATCH + 1;

export function MergeManyDialog({ kind, subAccountId, ids, onClose }: { kind: RecordKindConfig; subAccountId: string; ids: string[] | null; onClose: (merged: boolean) => void }) {
  const { t, format } = useApp();
  const api = useApi();
  const change = useNamedChange();
  const navigate = useNavigate();
  const tools = kind.tools.duplicates;
  const [rows, setRows] = useState<ReadonlyMap<string, RecordRow>>(new Map());
  const [keepId, setKeepId] = useState<string | null>(null);
  const [left, setLeft] = useState<ReadonlySet<string>>(new Set());
  const [pick, setPick] = useState<Record<string, string>>({});
  const [problem, setProblem] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);
  const fieldsQuery = useToolQuery('custom-fields.list', ids ? { kind: kind.kind } : null);
  const fields = useMemo(() => allFields(kind, fieldsQuery.data?.fields ?? []).filter((ref) => ref.source === 'custom' || ref.field.editable), [kind, fieldsQuery.data]);
  const key = ids?.join(',') ?? '';

  useEffect(() => {
    setKeepId(ids?.[0] ?? null);
    setLeft(new Set());
    setPick({});
    setProblem(null);
    setRows(new Map());
    if (!ids) return;
    let live = true;
    void Promise.all(ids.map((id) => api.callNamed<RecordRow>(kind.tools.get, { id }).then((row) => [id, row] as const, () => null))).then((found) => {
      if (live) setRows(new Map(found.filter((f): f is readonly [string, RecordRow] => f !== null)));
    });
    return () => {
      live = false;
    };
  }, [api, kind, key]);

  const records = kindWord(t, kind, 'many');
  const record = kindWord(t, kind, 'one');
  const nameOf = (id: string) => {
    const row = rows.get(id);
    return row ? kind.name(row) || t('records.unnamed') : '';
  };
  const valueOf = (row: RecordRow | undefined, ref: FieldRef) => (row ? (ref.source === 'custom' ? row.fields[ref.field.key] : row[ref.field.key]) : undefined);
  const merged = (ids ?? []).filter((id) => id !== keepId && !left.has(id));
  const taking = keepId ? [keepId, ...merged] : merged;
  const choices = fields
    .map((ref) => {
      const seen: { id: string; text: string }[] = [];
      for (const id of taking) {
        const value = valueOf(rows.get(id), ref);
        const text = JSON.stringify(value);
        if (!isEmpty(value) && !seen.some((s) => s.text === text)) seen.push({ id, text });
      }
      return { ref, options: seen };
    })
    .filter((c) => c.options.length > 1);
  const chosen = (field: string, options: { id: string }[]) => {
    const picked = pick[field];
    return picked && options.some((o) => o.id === picked) ? picked : (options[0]?.id ?? '');
  };

  const apply = async () => {
    if (!tools?.many || !keepId || merged.length === 0) return;
    setBusy(true);
    setProblem(null);
    const winners: Record<string, string> = {};
    for (const c of choices) {
      const id = chosen(c.ref.field.key, c.options);
      if (id) winners[c.ref.field.key] = id;
    }
    let done = 0;
    for (let at = 0; at < merged.length; at += BATCH) {
      const batch = merged.slice(at, at + BATCH);
      const pickHere = Object.fromEntries(Object.entries(winners).filter(([, id]) => id === keepId || batch.includes(id)));
      const result = await change<{ contact: RecordRow; mergedIds: string[] }>({
        tool: tools.many,
        input: { keepId, mergeIds: batch, pick: pickHere },
        done: t('crm.mergeMany.done', { count: format.number(done + batch.length), records, name: nameOf(keepId) }),
        after: () => undefined,
        onError: (error) => {
          setProblem(error.message);
          return true;
        },
      });
      if (!result) break;
      done += result.mergedIds.length;
    }
    setBusy(false);
    if (done > 0) {
      api.cache.invalidate(kind.tools.list, kind.tools.get, tools.list);
      onClose(true);
      void navigate({ to: kind.route, params: { subAccountId, recordId: keepId } });
    }
  };

  const loading = ids !== null && rows.size === 0;
  return (
    <Dialog open={ids !== null} onOpenChange={(open) => (open ? undefined : onClose(false))}>
      <DialogContent
        title={t('crm.mergeMany.title', { count: format.number(ids?.length ?? 0), records })}
        description={t('crm.mergeMany.description', { record })}
        closeLabel={t('shell.close')}
        className="max-w-2xl"
        data-testid="merge-many-dialog"
      >
        <div className="flex flex-col gap-3">
          <fieldset className="flex max-h-72 flex-col overflow-y-auto rounded-md border border-border" disabled={busy}>
            <legend className="sr-only">{t('crm.mergeMany.keep')}</legend>
            {loading
              ? Array.from({ length: 3 }, (_, i) => (
                  <div key={i} className="p-3">
                    <Skeleton className="w-40" />
                  </div>
                ))
              : (ids ?? []).map((id) => {
                  const row = rows.get(id);
                  const keeping = id === keepId;
                  const contact = row ? [row['email'], row['phone']].filter((v): v is string => typeof v === 'string' && v !== '').join(' · ') : '';
                  return (
                    <div key={id} className="flex flex-wrap items-center gap-x-3 gap-y-1 border-b border-border px-3 py-2 last:border-b-0" data-testid="merge-many-member">
                      <label className="flex shrink-0 items-center gap-1 text-small text-text-secondary">
                        <input type="radio" name="merge-many-keep" checked={keeping} onChange={() => setKeepId(id)} data-testid="merge-many-keep" />
                        {t('crm.mergeMany.keep')}
                      </label>
                      <label className="flex shrink-0 items-center gap-1 text-small text-text-secondary">
                        <input
                          type="checkbox"
                          disabled={keeping}
                          checked={keeping || !left.has(id)}
                          onChange={(e) =>
                            setLeft((now) => {
                              const next = new Set(now);
                              if (e.target.checked) next.delete(id);
                              else next.add(id);
                              return next;
                            })
                          }
                          data-testid="merge-many-include"
                        />
                        {t('crm.mergeMany.include')}
                      </label>
                      <span className="flex min-w-0 flex-col">
                        <span className="truncate text-body-medium text-text">{nameOf(id)}</span>
                        {contact ? <span className="break-words text-small text-text-muted">{contact}</span> : null}
                      </span>
                      {row && typeof row['createdAt'] === 'string' ? <span className="ms-auto shrink-0 text-small text-text-muted">{t('crm.mergeMany.added', { date: format.date(new Date(row['createdAt'])) })}</span> : null}
                    </div>
                  );
                })}
          </fieldset>
          {choices.length ? (
            <fieldset className="flex flex-col gap-1" disabled={busy}>
              <legend className="pb-1 text-small-medium text-text-muted">{t('crm.merge.pick')}</legend>
              {choices.map(({ ref, options }) => {
                const fieldKey = ref.field.key;
                const now = chosen(fieldKey, options);
                return (
                  <div key={fieldKey} className="flex flex-wrap items-center gap-x-4 gap-y-1 rounded-sm px-1 py-1 hover:bg-hover">
                    <span className="w-32 shrink-0 text-body text-text-secondary">{ref.source === 'standard' ? t(ref.field.label) : ref.field.name}</span>
                    {options.map((option) => {
                      const row = rows.get(option.id);
                      return (
                        <label key={option.id} className="flex min-w-0 items-center gap-2 text-body text-text">
                          <input type="radio" name={`merge-many-${fieldKey}`} checked={now === option.id} onChange={() => setPick((p) => ({ ...p, [fieldKey]: option.id }))} />
                          <span className="min-w-0 truncate">{row ? <Value of={ref} row={row} /> : null}</span>
                        </label>
                      );
                    })}
                  </div>
                );
              })}
            </fieldset>
          ) : null}
          {problem ? <Notice tone="danger" title={t('crm.merge.problem')} description={problem} /> : null}
          <div className="flex justify-end gap-2">
            <Button variant="ghost" onClick={() => onClose(false)}>
              {t('records.cancel')}
            </Button>
            <Button variant="primary" disabled={busy || loading || !keepId || merged.length === 0} onClick={() => void apply()} data-testid="merge-many-apply">
              <Icon icon={GitMerge} size="sm" />
              {t('crm.mergeMany.apply', { count: format.number(merged.length), name: keepId ? nameOf(keepId) : '' })}
            </Button>
          </div>
        </div>
      </DialogContent>
    </Dialog>
  );
}

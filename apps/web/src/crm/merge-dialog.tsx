// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { Button, Dialog, DialogContent, Icon, Mono, Notice } from '@mados/ui';
import { useNavigate } from '@tanstack/react-router';
import { ArrowLeftRight, GitMerge } from 'lucide-react';
import { useEffect, useMemo, useRef, useState } from 'react';
import { useApi, useNamedToolQuery, useToolQuery } from '../api/api-context.tsx';
import { useApp } from '../app-context.tsx';
import type { MessageKey } from '../i18n/translator.ts';
import { kindWord } from '../records/kinds.ts';
import { useNamedChange } from '../records/page/side-cards.tsx';
import type { RecordKindConfig, RecordRow } from '../records/types.ts';
import { allFields, isEmpty, Value, type FieldRef } from '../records/values.tsx';

interface Preview {
  id: string;
  keepId: string;
  mergeId: string;
  values: Record<string, unknown>;
  moves: Record<string, number>;
  blockers: string[];
}

const NO_PICKS: Record<string, 'keep' | 'merge'> = {};

export function MergeDialog({ kind, subAccountId, ids, onClose, onMerged }: { kind: RecordKindConfig; subAccountId: string; ids: [string, string] | null; onClose: (merged: boolean) => void; onMerged?: (keptId: string) => void }) {
  const { t, format } = useApp();
  const api = useApi();
  const change = useNamedChange();
  const navigate = useNavigate();
  const tools = kind.tools.duplicates;
  const [swap, setSwap] = useState(false);
  const sideChosen = useRef(false);
  const turn = () => {
    sideChosen.current = true;
    setSwap((s) => !s);
  };
  const [pick, setPick] = useState(NO_PICKS);
  const [problem, setProblem] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);

  const keepId = ids ? (swap ? ids[1] : ids[0]) : null;
  const mergeId = ids ? (swap ? ids[0] : ids[1]) : null;
  const input = useMemo(() => ({ keepId, mergeId, pick }), [keepId, mergeId, pick]);
  const [result, setResult] = useState<{ input: typeof input; preview: Preview } | null>(null);
  const preview = result?.input === input ? result.preview : null;
  const canApply = !busy && preview !== null && preview.blockers.length === 0;
  const keep = useNamedToolQuery<RecordRow>(kind.tools.get, keepId ? { id: keepId } : null);
  const other = useNamedToolQuery<RecordRow>(kind.tools.get, mergeId ? { id: mergeId } : null);
  const fieldsQuery = useToolQuery('custom-fields.list', ids ? { kind: kind.kind } : null);
  const fields = useMemo(() => allFields(kind, fieldsQuery.data?.fields ?? []).filter((ref) => ref.source === 'custom' || ref.field.editable), [kind, fieldsQuery.data]);

  useEffect(() => {
    setSwap(false);
    sideChosen.current = false;
    setPick(NO_PICKS);
    setResult(null);
    setProblem(null);
  }, [ids?.[0], ids?.[1]]);

  useEffect(() => {
    if (!tools || !input.keepId || !input.mergeId) return;
    let live = true;
    setProblem(null);
    api
      .callNamed<Preview>(tools.preview, input)
      .then((preview) => {
        if (!live) return;
        if (preview.blockers.length === 0 || sideChosen.current) return setResult({ input, preview });
        turn();
      })
      .catch((error: Error) => live && setProblem(error.message));
    return () => {
      live = false;
    };
  }, [api, tools, input]);

  const valueOf = (row: RecordRow | undefined, ref: FieldRef) => (row ? (ref.source === 'custom' ? row.fields[ref.field.key] : row[ref.field.key]) : undefined);
  const differing = fields.filter((ref) => {
    const a = valueOf(keep.data, ref);
    const b = valueOf(other.data, ref);
    return !isEmpty(b) && JSON.stringify(a) !== JSON.stringify(b);
  });

  const apply = async () => {
    if (!tools || !canApply) return;
    setBusy(true);
    const merged = await change<RecordRow>({
      tool: tools.apply,
      input: { previewId: preview.id },
      done: t('crm.merge.done', { name: keep.data ? kind.name(keep.data) : '' }),
      after: (kept) => {
        if (kept) api.cache.set(`${kind.tools.get} ${JSON.stringify({ id: kept.id })}`, kept);
        api.cache.invalidate(kind.tools.list, tools.list);
      },
      onError: (error) => {
        setProblem(error.message);
        return true;
      },
    });
    setBusy(false);
    if (merged) {
      onClose(true);
      if (onMerged) onMerged(merged.id);
      else void navigate({ to: kind.route, params: { subAccountId, recordId: merged.id } });
    }
  };

  const nameOf = (row: RecordRow | undefined) => (row ? kind.name(row) || t('records.unnamed') : '');
  const moves = preview ? Object.entries(preview.moves).filter(([, n]) => n > 0) : [];

  return (
    <Dialog open={ids !== null} onOpenChange={(open) => (open ? undefined : onClose(false))}>
      <DialogContent title={t('crm.merge.title', { records: kindWord(t, kind, 'many') })} description={t('crm.merge.description')} closeLabel={t('shell.close')} className="max-w-2xl" data-testid="merge-dialog">
        <div className="flex flex-col gap-3">
          <div className="flex items-center justify-between gap-2 rounded-md border border-border p-3">
            <div className="flex min-w-0 flex-col">
              <span className="text-small text-text-muted">{t('crm.merge.keeps')}</span>
              <span className="break-words text-body-medium text-text" data-testid="merge-keep">
                {nameOf(keep.data)}
              </span>
            </div>
            <Button variant="ghost" size="sm" disabled={busy} onClick={turn} aria-label={t('crm.merge.swap')}>
              <Icon icon={ArrowLeftRight} size="sm" />
              {t('crm.merge.swap')}
            </Button>
            <div className="flex min-w-0 flex-col items-end text-end">
              <span className="text-small text-text-muted">{t('crm.merge.removes')}</span>
              <span className="break-words text-body-medium text-text">{nameOf(other.data)}</span>
            </div>
          </div>
          {differing.length ? (
            <fieldset className="flex flex-col gap-1" disabled={busy}>
              <legend className="pb-1 text-small-medium text-text-muted">{t('crm.merge.pick')}</legend>
              {differing.map((ref) => {
                const key = ref.field.key;
                const onlyOther = isEmpty(valueOf(keep.data, ref));
                const chosen = onlyOther ? 'merge' : (pick[key] ?? 'keep');
                return (
                  <div key={key} className="grid grid-cols-2 items-center gap-x-2 gap-y-1 rounded-sm px-1 py-1 hover:bg-hover md:grid-cols-3">
                    <span className="col-span-2 text-small text-text-secondary md:col-span-1 md:text-body">{ref.source === 'standard' ? t(ref.field.label) : ref.field.name}</span>
                    {(['keep', 'merge'] as const).map((side) => (
                      <label key={side} className="flex min-w-0 items-center gap-2 text-body text-text">
                        <input type="radio" name={`merge-${key}`} checked={chosen === side} disabled={onlyOther && side === 'keep'} onChange={() => setPick((p) => ({ ...p, [key]: side }))} />
                        <span className="min-w-0 break-words">{(side === 'keep' ? keep.data : other.data) ? <Value of={ref} row={(side === 'keep' ? keep.data : other.data) as RecordRow} /> : null}</span>
                      </label>
                    ))}
                  </div>
                );
              })}
            </fieldset>
          ) : null}
          {moves.length ? (
            <p className="text-body text-text-secondary" data-testid="merge-moves">
              {t('crm.merge.moves')}{' '}
              {moves.map(([what, n]) => (
                <Mono key={what} className="me-2 whitespace-nowrap">
                  {`${t(`crm.merge.move.${what}` as MessageKey)} ${format.number(n)}`}
                </Mono>
              ))}
            </p>
          ) : null}
          {preview?.blockers.length ? <Notice tone="warning" title={t('crm.merge.blocked')} description={preview.blockers.join(' ')} /> : null}
          {problem ? <Notice tone="danger" title={t('crm.merge.problem')} description={problem} /> : null}
          <div className="flex justify-end gap-2">
            <Button variant="ghost" onClick={() => onClose(false)}>
              {t('records.cancel')}
            </Button>
            <Button variant="primary" disabled={!canApply} onClick={() => void apply()} data-testid="merge-apply">
              <Icon icon={GitMerge} size="sm" />
              {t('crm.merge.apply')}
            </Button>
          </div>
        </div>
      </DialogContent>
    </Dialog>
  );
}

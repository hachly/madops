// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { Button, Checkbox, Dialog, DialogContent, FieldRow, FileDrop, Mono, Notice, Select, SelectContent, SelectItem, SelectTrigger, SelectValue, Stepper, Table, TableBody, TableCell, TableHead, TableHeader, TableRow } from '@mados/ui';
import { parse } from 'csv-parse/browser/esm/sync';
import { useParams } from '@tanstack/react-router';
import { useEffect, useMemo, useRef, useState, type ReactNode } from 'react';
import { track } from '../api/analytics.ts';
import { dateOrderOf, writtenDate, type LocalDate } from '@mados/shared/local-time';
import { useApi, useToolQuery } from '../api/api-context.tsx';
import { useBootSession } from '../api/boot.ts';
import { useApp } from '../app-context.tsx';
import { useUnitPrice } from '../account/selling-parts.tsx';
import { TagsPicker } from '../shared/tag-picker.tsx';

export interface ImportTarget {
  key: string;
  label: string;
  aliases?: readonly string[];
  standsInFor?: string;
  date?: true;
}

export interface ImportResult {
  id: string;
  status: 'queued' | 'running' | 'finished' | 'cancelled';
  rows: number;
  added: number;
  updated: number;
  rejected: number;
  warned?: number;
  rejectedFileId: string | null;
  rejections?: { row: number; reason: string }[];
  warnedRows?: { row: number; warnings: string[] }[];
  warnings?: string[];
  verification?: ImportVerification | null;
}

export interface ImportVerification {
  status: 'pending' | 'waiting' | 'finished';
  waiting: string | null;
  total: number;
  done: number;
  deliverable: number;
  undeliverable: number;
  risky: number;
  unknown: number;
}

export const VERIFICATION_COUNTS = ['deliverable', 'undeliverable', 'risky', 'unknown'] as const;

export interface ImportConfig {
  kind: string;
  customFields?: false;
  tools: { start: string; get?: string; cancel?: string };
  rowResults?: true;
  maxBytes?: number;
  fileHint?: string;
  standard: readonly ImportTarget[];
  scope?: Record<string, unknown>;
  options: 'contacts' | 'update-existing' | 'none';
  newFields?: true;
  refresh: readonly string[];
  title: string;
}

const NONE = '__skip__';
const NEW_FIELD = '__new__';
const POLL_MS = 800;
const VERIFY_POLL_MS = 2000;
const SAMPLE_ROWS = 3;
const SHOWN_ROWS = 100;

const simple = (text: string) => text.toLowerCase().replace(/[^a-z0-9]/g, '');

const mappingKey = (place: string, kind: string, header: readonly string[]) => `madops.import-mapping.${place}.${kind}.${JSON.stringify([...header].map((h) => h.trim()).sort())}`;

function rememberedMapping(place: string, kind: string, header: readonly string[]): Record<string, string> | null {
  try {
    const saved: unknown = JSON.parse(window.localStorage.getItem(mappingKey(place, kind, header)) ?? 'null');
    if (typeof saved !== 'object' || saved === null) return null;
    return Object.fromEntries(Object.entries(saved).filter((entry): entry is [string, string] => typeof entry[1] === 'string'));
  } catch {
    return null;
  }
}

function rememberMapping(place: string, kind: string, header: readonly string[], mapping: Record<string, string>): void {
  try {
    window.localStorage.setItem(mappingKey(place, kind, header), JSON.stringify(mapping));
  } catch {
  }
}

export function guessMapping(header: readonly string[], targets: readonly ImportTarget[]): Record<string, string> {
  const names = (column: string, x: ImportTarget) => {
    const word = simple(column);
    return simple(x.label) === word || simple(x.key) === word || (x.aliases ?? []).some((a) => simple(a) === word);
  };
  const named = new Set(targets.filter((x) => header.some((column) => names(column, x))).map((x) => x.key));
  const taken = new Set<string>();
  return Object.fromEntries(
    header.map((column) => {
      let found = targets.find((x) => !taken.has(x.key) && names(column, x));
      const instead = found?.standsInFor;
      if (instead !== undefined && !named.has(instead) && !taken.has(instead)) found = targets.find((x) => x.key === instead) ?? found;
      if (found) taken.add(found.key);
      return [column, found?.key ?? NONE];
    }),
  );
}

function longDate(date: LocalDate | 'ambiguous' | null, locale: string): string {
  return date === null || date === 'ambiguous' ? '' : new Intl.DateTimeFormat(locale, { dateStyle: 'long', timeZone: 'UTC' }).format(new Date(`${date}T00:00:00Z`));
}

function ambiguousDate(all: readonly string[][], columns: readonly string[]): string | null {
  const indexes = (all[0] ?? []).flatMap((h, i) => (columns.includes(h.trim()) ? [i] : []));
  for (const row of all.slice(1)) {
    for (const i of indexes) {
      const cell = (row[i] ?? '').trim();
      if (cell !== '' && writtenDate(cell, null) === 'ambiguous') return cell;
    }
  }
  return null;
}

async function base64Of(file: File): Promise<string> {
  const bytes = new Uint8Array(await file.arrayBuffer());
  let binary = '';
  for (let i = 0; i < bytes.length; i += 0x8000) binary += String.fromCharCode(...bytes.subarray(i, i + 0x8000));
  return btoa(binary);
}

export function ImportDialog({ config, open, onClose }: { config: ImportConfig; open: boolean; onClose: () => void }) {
  const { t, format, prefs } = useApp();
  const api = useApi();
  const place = useParams({ strict: false }).subAccountId ?? 'account';
  const fieldsQuery = useToolQuery('custom-fields.list', open && config.customFields !== false ? { kind: config.kind } : null);
  const [step, setStep] = useState(0);
  const [file, setFile] = useState<File | null>(null);
  const [rows, setRows] = useState<string[][]>([]);
  const [mapping, setMapping] = useState<Record<string, string>>({});
  const [mode, setMode] = useState<'add' | 'update' | 'add-update'>('add-update');
  const [updateExisting, setUpdateExisting] = useState(true);
  const [tags, setTags] = useState<string[]>([]);
  const [problem, setProblem] = useState<string | null>(null);
  const [result, setResult] = useState<ImportResult | null>(null);
  const [remembered, setRemembered] = useState(false);
  const [busy, setBusy] = useState(false);
  const [cancelling, setCancelling] = useState(false);
  const [verifyEmails, setVerifyEmails] = useState(false);
  const [emailCount, setEmailCount] = useState<number | null>(null);
  const [ambiguous, setAmbiguous] = useState<string | null>(null);
  const countryOrder = dateOrderOf(useBootSession().data?.country);
  const knownOrder = countryOrder === 'dmy' || countryOrder === 'mdy' ? countryOrder : null;
  const [dateOrder, setDateOrder] = useState<'dmy' | 'mdy' | null>(knownOrder);
  const asksDateOrder = config.newFields === true;
  const settings = useToolQuery('contacts.settings.get', open && config.options === 'contacts' ? {} : null);
  const verification = settings.data?.emailVerification ?? null;
  const canVerify = config.options === 'contacts' && verification?.available === true;
  const unitPrice = useUnitPrice();
  const alive = useRef(false);
  useEffect(() => {
    alive.current = open;
  }, [open]);

  useEffect(() => {
    if (!open) return;
    setStep(0);
    setFile(null);
    setRows([]);
    setMapping({});
    setTags([]);
    setProblem(null);
    setResult(null);
    setRemembered(false);
    setVerifyEmails(false);
    setEmailCount(null);
    setAmbiguous(null);
    setDateOrder(knownOrder);
  }, [open, knownOrder]);

  const targets = useMemo<ImportTarget[]>(
    () => [
      ...config.standard,
      ...(fieldsQuery.data?.fields ?? [])
        .filter((f) => f.type !== 'calculated' && !config.standard.some((s) => s.key === f.key))
        .map((f): ImportTarget => ({ key: f.key, label: f.name, ...(f.type === 'date' ? { date: true } : {}) })),
    ],
    [config.standard, fieldsQuery.data],
  );
  const isDate = (key: string) => targets.some((x) => x.key === key && x.date === true);
  const emailColumn = Object.entries(mapping).find(([, key]) => key === 'email')?.[0] ?? null;
  const dateColumns = asksDateOrder ? Object.entries(mapping).flatMap(([column, key]) => (isDate(key) ? [column.trim()] : [])) : [];
  const dateColumnsKey = dateColumns.join('\n');
  useEffect(() => {
    const counting = step === 2 && canVerify && file !== null && emailColumn !== null;
    const dating = step === 2 && file !== null && dateColumnsKey !== '';
    if (!counting) setEmailCount(null);
    if (!dating) setAmbiguous(null);
    if (!file || (!counting && !dating)) return;
    let stale = false;
    void file.text().then(
      (text) => {
        if (stale) return;
        try {
          const all: string[][] = parse(text, { relax_column_count: true, skip_empty_lines: true, bom: true });
          if (counting) {
            const index = (all[0] ?? []).findIndex((h) => h.trim() === emailColumn);
            setEmailCount(index < 0 ? 0 : all.slice(1).filter((r) => (r[index] ?? '').trim() !== '').length);
          }
          if (dating) setAmbiguous(ambiguousDate(all, dateColumnsKey.split('\n')));
        } catch {
          setEmailCount(null);
          setAmbiguous(null);
        }
      },
      () => {
        setEmailCount(null);
        setAmbiguous(null);
      },
    );
    return () => {
      stale = true;
    };
  }, [step, canVerify, file, emailColumn, dateColumnsKey]);

  const header = rows[0] ?? [];

  const choose = async (files: File[]) => {
    const chosen = files[0];
    if (!chosen) return;
    setProblem(null);
    try {
      if (config.maxBytes && chosen.size > config.maxBytes) throw new Error(config.fileHint ?? t('crm.import.problem'));
      const head = await chosen.slice(0, config.maxBytes ?? 64 * 1024).text();
      const parsed: string[][] = parse(head, { to: SAMPLE_ROWS + 1, relax_column_count: true, skip_empty_lines: true, bom: true });
      if (!parsed[0]?.length) throw new Error(t('crm.import.noHeader'));
      setFile(chosen);
      setRows(parsed);
      const guessed = guessMapping(parsed[0], targets);
      const last = rememberedMapping(place, config.kind, parsed[0]);
      const known = (key: string | undefined) => key === NONE || key === NEW_FIELD || targets.some((x) => x.key === key);
      const usable = last !== null && parsed[0].every((column) => known(last[column]));
      const made = (column: string) => targets.find((x) => !config.standard.some((s) => s.key === x.key) && x.label.trim().toLowerCase() === column.trim().toLowerCase())?.key;
      const again = (column: string, key: string | undefined) => (key !== NEW_FIELD ? (key ?? NONE) : (made(column) ?? (config.newFields ? NEW_FIELD : NONE)));
      setMapping(usable ? Object.fromEntries(parsed[0].map((column) => [column, again(column, last[column])])) : guessed);
      setRemembered(usable);
      setStep(1);
    } catch (error) {
      setProblem((error as Error).message);
    }
  };

  const poll = async (started: ImportResult) => {
    let current = started;
    setResult(current);
    const get = config.tools.get;
    while (get && current.status !== 'finished' && current.status !== 'cancelled') {
      await new Promise((resolve) => setTimeout(resolve, POLL_MS));
      current = await api.callNamed<ImportResult>(get, { id: current.id });
      setResult(current);
    }
    api.cache.invalidate(...config.refresh);
    if (config.kind === 'contact' && current.status === 'finished') track('contacts-import.completed', { rows: current.rows });
    let rowsSaid: Pick<ImportResult, 'rejections' | 'warnedRows' | 'warnings'> = started.warnings ? { warnings: started.warnings } : {};
    if (get && config.rowResults && current.status === 'finished') {
      try {
        const full = await api.callNamed<ImportResult & { results?: { row: number; outcome: string; reason: string | null; warnings?: string[] }[] }>(get, { id: current.id, results: true });
        const rows = full.results ?? [];
        rowsSaid = {
          ...rowsSaid,
          rejections: rows.filter((r) => r.outcome === 'rejected').map((r) => ({ row: r.row, reason: r.reason ?? '' })),
          warnedRows: rows.flatMap((r) => (r.outcome !== 'rejected' && r.warnings?.length ? [{ row: r.row, warnings: r.warnings }] : [])),
        };
        current = { ...current, ...rowsSaid };
        setResult(current);
      } catch {
      }
    }
    while (get && alive.current && current.verification?.status === 'pending') {
      await new Promise((resolve) => setTimeout(resolve, VERIFY_POLL_MS));
      current = { ...(await api.callNamed<ImportResult>(get, { id: current.id })), ...rowsSaid };
      setResult(current);
    }
    if (current.verification) api.cache.invalidate(...config.refresh);
  };

  const start = async () => {
    if (!file) return;
    setBusy(true);
    setProblem(null);
    try {
      const options =
        config.options === 'contacts'
          ? { mode, tags, ...(canVerify && verifyEmails ? { verifyEmails: true } : {}) }
          : config.options === 'update-existing'
            ? { updateExisting }
            : {};
      rememberMapping(place, config.kind, header, mapping);
      const started = await api.callNamed<ImportResult>(config.tools.start, {
        ...config.scope,
        fileName: file.name,
        contentBase64: await base64Of(file),
        mapping: Object.fromEntries(Object.entries(mapping).map(([column, key]) => [column, key === NONE ? null : key === NEW_FIELD ? { newField: { name: column.trim(), type: 'text' } } : key])),
        ...options,
        ...(ambiguous !== null && dateOrder !== null ? { dateOrder } : {}),
      });
      if (config.kind === 'contact') track('contacts-import.started');
      setStep(3);
      await poll(started);
    } catch (error) {
      setProblem((error as Error).message);
    } finally {
      setBusy(false);
    }
  };

  const cancel = async (id: string) => {
    if (!config.tools.cancel) return;
    setCancelling(true);
    try {
      setResult(await api.callNamed<ImportResult>(config.tools.cancel, { id }));
    } catch (error) {
      setProblem((error as Error).message);
    } finally {
      setCancelling(false);
    }
  };

  const download = async (fileId: string) => {
    try {
      const link = await api.call('records.files.link', { fileId });
      window.location.assign(link.url);
    } catch (error) {
      setProblem((error as Error).message);
    }
  };

  const mapped = Object.values(mapping).filter((key) => key !== NONE).length;
  const steps = [t('crm.import.step.file'), t('crm.import.step.map'), t('crm.import.step.options'), t('crm.import.step.result')];

  return (
    <Dialog open={open} onOpenChange={(next) => (next ? undefined : onClose())}>
      <DialogContent title={config.title} description={t('crm.import.description')} closeLabel={t('shell.close')} className="max-w-3xl" data-testid="import-dialog">
        <div className="flex flex-col gap-4">
          <Stepper steps={steps} current={step} label={t('crm.import.steps')} />
          {problem ? <Notice tone="danger" title={t('crm.import.problem')} description={problem} /> : null}

          {step === 0 ? (
            <>
              <FileDrop accept=".csv,text/csv" onFiles={(files) => void choose(files)} text={{ choose: t('crm.import.choose'), hint: config.fileHint ?? t('crm.import.hint') }} />
              {config.options === 'contacts' ? <PastImports /> : null}
            </>
          ) : null}

          {step === 1 ? (
            <>
              <p className="text-body text-text-secondary">
                {t('crm.import.mapHint', { file: file?.name ?? '', mapped: format.number(mapped), columns: format.number(header.length) })}
              </p>
              {remembered ? <p className="text-small text-text-muted" data-testid="import-remembered">{t('crm.import.remembered')}</p> : null}
              <div className="max-h-96 overflow-y-auto rounded-md border border-border">
                <Table aria-label={t('crm.import.step.map')}>
                  <TableHeader>
                    <tr>
                      <TableHead>{t('crm.import.column')}</TableHead>
                      <TableHead>{t('crm.import.sample')}</TableHead>
                      <TableHead>{t('crm.import.field')}</TableHead>
                    </tr>
                  </TableHeader>
                  <TableBody>
                    {header.map((column, index) => (
                      <TableRow key={`${column}-${index}`} data-testid="import-column" data-column={column}>
                        <TableCell className="text-body-medium">{column}</TableCell>
                        <TableCell className="max-w-48 truncate text-text-secondary">
                          {rows
                            .slice(1)
                            .map((r) => r[index] ?? '')
                            .filter(Boolean)
                            .join(', ')}
                        </TableCell>
                        <TableCell>
                          <Select value={mapping[column] ?? NONE} onValueChange={(key) => setMapping((m) => ({ ...m, [column]: key }))}>
                            <SelectTrigger className="w-56" aria-label={t('crm.import.fieldFor', { column })}>
                              <SelectValue />
                            </SelectTrigger>
                            <SelectContent>
                              <SelectItem value={NONE}>{t('crm.import.skip')}</SelectItem>
                              {config.newFields && column.trim() !== '' ? (
                                <SelectItem value={NEW_FIELD} data-testid="import-new-field">
                                  {t('crm.import.newField')}
                                </SelectItem>
                              ) : null}
                              {targets.map((target) => (
                                <SelectItem key={target.key} value={target.key}>
                                  {target.label}
                                </SelectItem>
                              ))}
                            </SelectContent>
                          </Select>
                          {mapping[column] === NEW_FIELD ? <p className="pt-1 text-small text-text-muted">{t('crm.import.newFieldHint', { name: column.trim() })}</p> : null}
                        </TableCell>
                      </TableRow>
                    ))}
                  </TableBody>
                </Table>
              </div>
              <div className="flex justify-end gap-2">
                <Button variant="ghost" onClick={() => setStep(0)}>
                  {t('crm.import.back')}
                </Button>
                <Button variant="primary" disabled={mapped === 0} onClick={() => setStep(2)} data-testid="import-next">
                  {t('records.bulk.next')}
                </Button>
              </div>
            </>
          ) : null}

          {step === 2 ? (
            <>
              {config.options === 'contacts' ? (
                <>
                  <FieldRow label={t('crm.import.mode')} htmlFor="import-mode">
                    <Select value={mode} onValueChange={(m) => setMode(m as typeof mode)}>
                      <SelectTrigger id="import-mode" aria-label={t('crm.import.mode')}>
                        <SelectValue />
                      </SelectTrigger>
                      <SelectContent>
                        <SelectItem value="add-update">{t('crm.import.mode.add-update')}</SelectItem>
                        <SelectItem value="add">{t('crm.import.mode.add')}</SelectItem>
                        <SelectItem value="update">{t('crm.import.mode.update')}</SelectItem>
                      </SelectContent>
                    </Select>
                  </FieldRow>
                  <FieldRow label={t('crm.import.tags')} htmlFor="import-tags">
                    <TagsPicker id="import-tags" value={tags} onChange={setTags} creatable text={{ label: t('crm.import.tags') }} />
                  </FieldRow>
                  {canVerify && verification ? (
                    <div className="flex flex-col gap-1" data-testid="import-verify">
                      <label htmlFor="import-verify" className="flex items-center gap-2 text-body text-text">
                        <Checkbox id="import-verify" checked={verifyEmails} onCheckedChange={(v) => setVerifyEmails(v === true)} />
                        {t('crm.import.verify')}
                      </label>
                      {verification.priceMicros === null ? null : <p className="ps-6 text-small text-text-secondary">
                        {emailCount === null
                          ? t('crm.import.verifyPrice', { price: unitPrice({ amountMicros: verification.priceMicros, currency: 'USD' }) })
                          : t('crm.import.verifyEstimate', {
                              price: unitPrice({ amountMicros: verification.priceMicros, currency: 'USD' }),
                              count: format.number(emailCount),
                              total: unitPrice({ amountMicros: verification.priceMicros * emailCount, currency: 'USD' }),
                            })}
                      </p>}
                    </div>
                  ) : null}
                </>
              ) : null}
              {ambiguous !== null ? (
                <FieldRow label={t('crm.import.dateOrder', { example: ambiguous })} htmlFor="import-date-order" data-testid="import-date-order">
                  <Select value={dateOrder ?? ''} onValueChange={(v) => setDateOrder(v === 'mdy' ? 'mdy' : 'dmy')}>
                    <SelectTrigger id="import-date-order" aria-label={t('crm.import.dateOrder', { example: ambiguous })}>
                      <SelectValue placeholder={t('crm.import.dateOrderPick')} />
                    </SelectTrigger>
                    <SelectContent>
                      {(['dmy', 'mdy'] as const).map((order) => (
                        <SelectItem key={order} value={order}>
                          {t(`crm.import.dateOrder.${order}`, { date: longDate(writtenDate(ambiguous, order), prefs.locale) })}
                        </SelectItem>
                      ))}
                    </SelectContent>
                  </Select>
                </FieldRow>
              ) : null}
              {config.options === 'update-existing' ? (
                <label htmlFor="import-update" className="flex items-center gap-2 text-body text-text">
                  <Checkbox id="import-update" checked={updateExisting} onCheckedChange={(v) => setUpdateExisting(v === true)} />
                  {t('crm.import.updateExisting')}
                </label>
              ) : null}
              <p className="text-body text-text-secondary">{t('crm.import.ready', { file: file?.name ?? '', mapped: format.number(mapped) })}</p>
              <div className="flex justify-end gap-2">
                <Button variant="ghost" onClick={() => setStep(1)}>
                  {t('crm.import.back')}
                </Button>
                <Button variant="primary" disabled={busy || (ambiguous !== null && dateOrder === null)} onClick={() => void start()} data-testid="import-start">
                  {t('crm.import.start')}
                </Button>
              </div>
            </>
          ) : null}

          {step === 3 && result ? (
            <>
              <p className="text-body text-text" role="status" data-testid="import-result">
                {result.status === 'finished'
                  ? result.warned
                    ? t('crm.import.finishedWarned', { added: format.number(result.added), updated: format.number(result.updated), rejected: format.number(result.rejected), warned: format.number(result.warned) })
                    : t('crm.import.finished', { added: format.number(result.added), updated: format.number(result.updated), rejected: format.number(result.rejected) })
                  : result.status === 'cancelled'
                    ? t('crm.import.cancelled', {
                        done: format.number(result.added + result.updated + result.rejected),
                        rows: format.number(result.rows),
                        added: format.number(result.added),
                        updated: format.number(result.updated),
                        rejected: format.number(result.rejected),
                      })
                    : t('crm.import.progress', { done: format.number(result.added + result.updated + result.rejected), rows: format.number(result.rows) })}
              </p>
              <dl className="grid grid-cols-4 gap-2">
                {(['rows', 'added', 'updated', 'rejected'] as const).map((what) => (
                  <div key={what} className="flex flex-col rounded-md border border-border p-2">
                    <dt className="text-small text-text-muted">{t(`crm.import.count.${what}`)}</dt>
                    <dd>
                      <Mono className="text-title-sm">{format.number(result[what])}</Mono>
                    </dd>
                  </div>
                ))}
              </dl>
              {result.warnings?.length ? <Notice tone="warning" title={t('crm.import.skipped')} description={result.warnings.join(' ')} data-testid="import-skipped" /> : null}
              {result.rejections?.length ? (
                <RowList title={t('crm.import.rejectedRows')} count={result.rejections.length} testId="import-rejections">
                  {result.rejections.slice(0, SHOWN_ROWS).map(({ row, reason }) => (
                    <li key={row}>{t('crm.import.rowReason', { row: format.number(row), reason })}</li>
                  ))}
                </RowList>
              ) : null}
              {result.warnedRows?.length ? (
                <RowList title={t('crm.import.warnedRows')} count={result.warnedRows.length} testId="import-warnings">
                  {result.warnedRows.slice(0, SHOWN_ROWS).flatMap(({ row, warnings }) =>
                    warnings.map((warning, i) => <li key={`${row}-${i}`}>{t('crm.import.rowWarning', { row: format.number(row), warning })}</li>),
                  )}
                </RowList>
              ) : null}
              {result.verification ? <VerificationCounts verification={result.verification} /> : null}
              <div className="flex justify-end gap-2">
                {result.rejectedFileId ? (
                  <Button variant="secondary" onClick={() => void download(result.rejectedFileId ?? '')}>
                    {t('crm.import.rejectedFile')}
                  </Button>
                ) : null}
                {config.tools.cancel && (result.status === 'queued' || result.status === 'running') ? (
                  <Button variant="secondary" disabled={cancelling} onClick={() => void cancel(result.id)} data-testid="import-cancel">
                    {t('crm.import.cancel')}
                  </Button>
                ) : null}
                <Button variant="primary" onClick={onClose}>
                  {t('crm.import.done')}
                </Button>
              </div>
            </>
          ) : null}
        </div>
      </DialogContent>
    </Dialog>
  );
}

function RowList({ title, count, testId, children }: { title: string; count: number; testId: string; children: ReactNode }) {
  const { t, format } = useApp();
  return (
    <div className="flex flex-col gap-1">
      <p className="text-body-medium text-text">{title}</p>
      <ul className="max-h-48 overflow-y-auto text-small text-text-secondary" data-testid={testId}>
        {children}
        {count > SHOWN_ROWS ? <li>{t('crm.import.moreRows', { count: format.number(count - SHOWN_ROWS) })}</li> : null}
      </ul>
    </div>
  );
}

export function VerificationCounts({ verification }: { verification: ImportVerification }) {
  const { t, format } = useApp();
  return (
    <div className="flex flex-col gap-2" data-testid="import-verification">
      <p className="text-body text-text-secondary" role="status">
        {verification.status === 'finished'
          ? t('crm.import.verifyFinished', { count: format.number(verification.done) })
          : verification.status === 'waiting'
            ? t('crm.import.verifyWaiting', { reason: verification.waiting ?? '' })
            : t('crm.import.verifyRunning', { done: format.number(verification.done), total: format.number(verification.total) })}
      </p>
      <dl className="grid grid-cols-4 gap-2">
        {VERIFICATION_COUNTS.map((what) => (
          <div key={what} className="flex flex-col rounded-md border border-border p-2">
            <dt className="text-small text-text-muted">{t(`crm.emailStatus.${what}`)}</dt>
            <dd>
              <Mono className="text-title-sm">{format.number(verification[what])}</Mono>
            </dd>
          </div>
        ))}
      </dl>
    </div>
  );
}

function PastImports() {
  const { t, format } = useApp();
  const history = useToolQuery('contacts.imports.list', { limit: 5 });
  const imports = history.data?.imports ?? [];
  if (imports.length === 0) return null;
  return (
    <div className="flex flex-col gap-2" data-testid="import-history">
      <p className="text-body-medium text-text">{t('crm.import.history')}</p>
      <ul className="flex flex-col gap-2">
        {imports.map((i) => (
          <li key={i.id} className="flex flex-col gap-1 rounded-md border border-border p-2" data-testid="import-history-row">
            <span className="text-body text-text">
              {t(i.warned > 0 ? 'crm.import.historyRowWarned' : 'crm.import.historyRow', {
                file: i.fileName,
                when: format.date(new Date(i.createdAt)),
                added: format.number(i.added),
                updated: format.number(i.updated),
                rejected: format.number(i.rejected),
                warned: format.number(i.warned),
              })}
            </span>
            {i.verification ? (
              <span className="text-small text-text-secondary">
                {t('crm.import.historyVerification', {
                  deliverable: format.number(i.verification.deliverable),
                  undeliverable: format.number(i.verification.undeliverable),
                  risky: format.number(i.verification.risky),
                  unknown: format.number(i.verification.unknown),
                })}
              </span>
            ) : null}
          </li>
        ))}
      </ul>
    </div>
  );
}
